//! `GET /bands/{id}/graph`: the association neighbourhood (`api-spec.md`).
//!
//! Persons are never nodes: links through a common member arrive from
//! `public_edge` already collapsed to a `shared_members` count (G-12, W-07).
//! Releases are not nodes either; a release shows as `via` text on an edge.

use std::collections::{HashMap, HashSet};

use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::Extension;
use bb_db::repo::public as repo;
use bb_db::Conn;
use serde_json::{json, Value};
use time::Date;
use uuid::Uuid;

use super::bands::{lookup_band, BandLookup};
use super::cache::{respond, Cached};
use super::http::{field_error, parse_id, permanent_redirect, with_query, QueryParams};
use super::identity::ClientInfo;
use super::PublicState;
use crate::error::ApiResult;

const CACHE_CONTROL: &str = "public, max-age=300";
/// Edge kinds a client may ask for.
pub const EDGE_KINDS: &[&str] = &[
    "released_on",
    "split_with",
    "played_at",
    "collab",
    "sublabel_of",
    "shared_members",
];
/// Rows read per query before giving up on completeness.
const FETCH_LIMIT: i64 = 3000;

/// Node and edge caps by depth.
#[must_use]
pub const fn caps(depth: u8) -> (usize, usize) {
    if depth >= 2 {
        (150, 400)
    } else {
        (60, 150)
    }
}

/// An edge as it is returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    src: Uuid,
    dst: Uuid,
    kind: String,
    start_year: Option<i32>,
    end_year: Option<i32>,
    via: Option<String>,
    source: Option<String>,
    count: Option<i64>,
}

impl Edge {
    fn other(&self, id: Uuid) -> Uuid {
        if self.src == id {
            self.dst
        } else {
            self.src
        }
    }

    fn dedup_key(&self) -> (Uuid, Uuid, String, Option<String>) {
        // Shared members and splits are symmetric: one edge per pair.
        let (a, b) = if self.kind == "shared_members" || self.kind == "split_with" {
            (self.src.min(self.dst), self.src.max(self.dst))
        } else {
            (self.src, self.dst)
        };
        (a, b, self.kind.clone(), self.via.clone())
    }

    fn to_json(&self) -> Value {
        let mut v =
            json!({"src": self.src, "dst": self.dst, "kind": self.kind, "source": self.source});
        if let Some(obj) = v.as_object_mut() {
            if let Some(n) = self.count {
                obj.insert("count".into(), json!(n));
            } else {
                obj.insert("start_year".into(), json!(self.start_year));
                obj.insert("end_year".into(), json!(self.end_year));
                obj.insert("via".into(), json!(self.via));
            }
        }
        v
    }
}

fn via_text(name: Option<&str>, year: Option<i32>) -> Option<String> {
    let name = name.map(str::trim).filter(|n| !n.is_empty())?;
    Some(match year {
        Some(y) => format!("{name} ({y})"),
        None => name.to_owned(),
    })
}

fn direct_edge(r: &repo::GraphEdgeRow) -> Edge {
    let start_year = r.start_date.map(Date::year);
    Edge {
        src: r.src_id,
        dst: r.dst_id,
        kind: r.kind.clone(),
        start_year,
        end_year: r.end_date.map(Date::year),
        via: via_text(
            r.via_name.as_deref(),
            r.via_year.map(i32::from).or(start_year),
        ),
        source: Some(r.source.clone()),
        count: None,
    }
}

fn shared_edge(r: &repo::SharedMembersRow) -> Edge {
    Edge {
        src: r.src_id,
        dst: r.dst_id,
        kind: "shared_members".to_owned(),
        start_year: None,
        end_year: None,
        via: None,
        source: None,
        count: Some(r.shared_members.unwrap_or(0)),
    }
}

/// A neighbour that may be kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    id: Uuid,
    kind: String,
    name: String,
    tier: Option<i16>,
    links: usize,
}

/// Orders candidates for the cap: published tier ≥ 2 first, then the number
/// of edges that tie them in, then name (and ID, to be deterministic).
pub fn rank(cands: &mut [Candidate]) {
    cands.sort_by(|a, b| {
        let (ra, rb) = (
            a.tier.is_some_and(|t| t >= 2),
            b.tier.is_some_and(|t| t >= 2),
        );
        rb.cmp(&ra)
            .then_with(|| b.links.cmp(&a.links))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Removes duplicate edges, keeping the first of each.
#[must_use]
pub fn dedup_edges(edges: Vec<Edge>) -> Vec<Edge> {
    let mut seen = HashSet::new();
    edges
        .into_iter()
        .filter(|e| seen.insert(e.dedup_key()))
        .collect()
}

async fn edges_of(conn: &mut Conn, ids: &[Uuid], kinds: &[String]) -> ApiResult<(Vec<Edge>, bool)> {
    let want = |k: &str| kinds.is_empty() || kinds.iter().any(|x| x == k);
    let mut out = Vec::new();
    let mut hit_limit = false;
    let direct = repo::graph_edges(conn, ids, FETCH_LIMIT).await?;
    hit_limit |= i64::try_from(direct.len()).unwrap_or(i64::MAX) >= FETCH_LIMIT;
    out.extend(direct.iter().map(direct_edge).filter(|e| want(&e.kind)));
    if want("shared_members") {
        let shared = repo::shared_member_edges(conn, ids, FETCH_LIMIT).await?;
        hit_limit |= i64::try_from(shared.len()).unwrap_or(i64::MAX) >= FETCH_LIMIT;
        out.extend(shared.iter().map(shared_edge));
    }
    Ok((dedup_edges(out), hit_limit))
}

/// Picks the neighbours to keep among the far ends of `edges` as seen from
/// `anchors`, skipping `known`. Returns the kept candidates and whether any
/// were dropped.
async fn pick(
    conn: &mut Conn,
    edges: &[Edge],
    anchors: &HashSet<Uuid>,
    known: &HashSet<Uuid>,
    room: usize,
) -> ApiResult<(Vec<Candidate>, bool)> {
    let mut links: HashMap<Uuid, usize> = HashMap::new();
    for e in edges {
        for (near, far) in [(e.src, e.dst), (e.dst, e.src)] {
            if anchors.contains(&near) && !known.contains(&far) {
                *links.entry(far).or_insert(0) += 1;
            }
        }
    }
    let ids: Vec<Uuid> = links.keys().copied().collect();
    let mut cands: Vec<Candidate> = repo::graph_nodes(conn, &ids)
        .await?
        .into_iter()
        .map(|n| Candidate {
            links: links.get(&n.id).copied().unwrap_or(0),
            id: n.id,
            kind: n.kind,
            name: n.canonical_name,
            tier: n.tier,
        })
        .collect();
    rank(&mut cands);
    let dropped = cands.len() > room;
    cands.truncate(room);
    Ok((cands, dropped))
}

/// `GET /api/v1/bands/{id}/graph`
pub async fn graph(
    State(s): State<PublicState>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    Extension(client): Extension<ClientInfo>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let q = QueryParams::parse(raw.as_deref(), &["depth", "kinds"])?;
    let id = parse_id(&id)?;
    let depth: u8 = match q.one("depth")? {
        None | Some("1") => 1,
        Some("2") => 2,
        Some(_) => return Err(field_error("depth", "invalid", "depth must be 1 or 2.")),
    };
    let mut kinds: Vec<String> = Vec::new();
    for k in q.all("kinds").iter().flat_map(|v| v.split(',')) {
        if !EDGE_KINDS.contains(&k) {
            return Err(field_error("kinds", "unknown_value", "Unknown edge kind."));
        }
        kinds.push(k.to_owned());
    }
    kinds.sort();
    kinds.dedup();
    if depth == 2 {
        s.limits.check_graph_deep(&client.key)?;
    }
    let key = s
        .cache
        .entity_key("graph", id, &format!("{depth}:{}", kinds.join(",")));
    if let Some(hit) = s.cache.get(&key).await {
        return Ok(respond(&headers, &hit, CACHE_CONTROL));
    }

    let mut conn = bb_db::acquire(&s.app.public_pool).await?;
    let band = match lookup_band(&mut conn, id).await? {
        BandLookup::Moved(to) => {
            return Ok(permanent_redirect(&with_query(
                &format!("/api/v1/bands/{to}/graph"),
                raw.as_deref(),
            )));
        }
        BandLookup::Found(e) => e,
    };
    let (max_nodes, max_edges) = caps(depth);
    let center = band.id.0;
    let mut truncated = false;

    // Hop 1.
    let centre_set: HashSet<Uuid> = HashSet::from([center]);
    let (mut edges, limited) = edges_of(&mut conn, &[center], &kinds).await?;
    truncated |= limited;
    let (hop1, dropped) = pick(
        &mut conn,
        &edges,
        &centre_set,
        &centre_set,
        max_nodes.saturating_sub(1),
    )
    .await?;
    truncated |= dropped;
    let mut kept: Vec<(Candidate, u8)> = hop1.into_iter().map(|c| (c, 1)).collect();
    let mut kept_ids: HashSet<Uuid> = kept.iter().map(|(c, _)| c.id).collect();
    kept_ids.insert(center);

    // Hop 2: only through neighbours with a published tier of 2 or more.
    if depth == 2 {
        let expandable: Vec<Uuid> = kept
            .iter()
            .filter(|(c, _)| c.tier.is_some_and(|t| t >= 2))
            .map(|(c, _)| c.id)
            .collect();
        if !expandable.is_empty() {
            let (more, limited) = edges_of(&mut conn, &expandable, &kinds).await?;
            truncated |= limited;
            let anchors: HashSet<Uuid> = expandable.iter().copied().collect();
            let room = max_nodes.saturating_sub(kept_ids.len());
            let (hop2, dropped) = pick(&mut conn, &more, &anchors, &kept_ids, room).await?;
            truncated |= dropped;
            for c in hop2 {
                kept_ids.insert(c.id);
                kept.push((c, 2));
            }
            edges.extend(more);
        }
    }

    let mut edges: Vec<Edge> = dedup_edges(edges)
        .into_iter()
        .filter(|e| kept_ids.contains(&e.src) && kept_ids.contains(&e.dst))
        .collect();
    // Edges of the centre first, so a cut never removes them before others.
    edges.sort_by_key(|e| !(e.src == center || e.dst == center));
    if edges.len() > max_edges {
        edges.truncate(max_edges);
        truncated = true;
    }
    debug_assert!(edges.iter().all(|e| e.other(e.src) == e.dst));

    // Analysis states: `published` is known from the tier; the rest is asked.
    let mut all_ids: Vec<Uuid> = kept.iter().map(|(c, _)| c.id).collect();
    all_ids.push(center);
    let states: HashMap<Uuid, repo::EntityState> = repo::entity_states(&mut conn, &all_ids)
        .await?
        .into_iter()
        .map(|st| (st.id, st))
        .collect();
    drop(conn);
    let node_state = |id: Uuid| -> (&'static str, Value) {
        match states.get(&id) {
            Some(st) if st.state == "published" && st.tier.is_some() => {
                ("published", json!(st.tier))
            }
            Some(st) if st.state != "none" => ("pending", Value::Null),
            _ => ("none", Value::Null),
        }
    };

    let (centre_state, centre_tier) = node_state(center);
    let mut nodes = vec![json!({
        "id": center, "kind": "band", "name": band.canonical_name,
        "tier": centre_tier, "analysis_state": centre_state, "hop": 0,
    })];
    for (c, hop) in &kept {
        let (state, tier) = node_state(c.id);
        nodes.push(json!({
            "id": c.id, "kind": c.kind, "name": c.name, "tier": tier, "analysis_state": state, "hop": hop,
        }));
    }
    let body = json!({
        "center": center,
        "nodes": nodes,
        "edges": edges.iter().map(Edge::to_json).collect::<Vec<Value>>(),
        "truncated": truncated,
        "limits": {"max_nodes": max_nodes, "max_edges": max_edges},
    });
    let cached = Cached::json(&body);
    s.cache.put(key, cached.clone()).await;
    Ok(respond(&headers, &cached, CACHE_CONTROL))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(n: u128, name: &str, tier: Option<i16>, links: usize) -> Candidate {
        Candidate {
            id: Uuid::from_u128(n),
            kind: "band".into(),
            name: name.into(),
            tier,
            links,
        }
    }

    #[test]
    fn rated_neighbours_first_then_links_then_name() {
        let mut c = vec![
            cand(1, "Zeta", None, 9),
            cand(2, "Beta", Some(2), 1),
            cand(3, "Alpha", Some(4), 1),
            cand(4, "Gamma", Some(0), 3),
            cand(5, "Delta", Some(3), 5),
        ];
        rank(&mut c);
        let names: Vec<&str> = c.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, vec!["Delta", "Alpha", "Beta", "Zeta", "Gamma"]);
    }

    #[test]
    fn caps_by_depth() {
        assert_eq!(caps(1), (60, 150));
        assert_eq!(caps(2), (150, 400));
    }

    #[test]
    fn shared_member_pairs_collapse_to_one_edge() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let e = |src, dst| {
            shared_edge(&repo::SharedMembersRow {
                src_id: src,
                dst_id: dst,
                shared_members: Some(2),
            })
        };
        let out = dedup_edges(vec![e(a, b), e(b, a)]);
        assert_eq!(out.len(), 1);
        let v = out[0].to_json();
        assert_eq!(v["kind"], "shared_members");
        assert_eq!(v["count"], 2);
        assert!(v.get("via").is_none());
    }

    #[test]
    fn via_text_names_the_release() {
        assert_eq!(
            via_text(Some("Album Title"), Some(2001)).as_deref(),
            Some("Album Title (2001)")
        );
        assert_eq!(
            via_text(Some("Album Title"), None).as_deref(),
            Some("Album Title")
        );
        assert_eq!(via_text(None, Some(2001)), None);
    }
}
