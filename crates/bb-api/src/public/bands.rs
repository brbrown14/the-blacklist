//! `GET /bands/{id}`, `/bands/{id}/evidence`, `/bands/{id}/history`
//! (`api-spec.md`).

use std::collections::HashMap;

use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::Extension;
use bb_core::enums::{ClaimPolarity, ClaimType, EntityKind, EntityStatus};
use bb_core::ids::EntityId;
use bb_core::taxonomy::{confidence_band, Tier};
use bb_core::text::slugify;
use bb_db::repo::entity::{self, Entity};
use bb_db::repo::public as repo;
use bb_db::Conn;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::cache::{respond, Cached};
use super::http::{
    date_opt, field_error, parse_id, permanent_redirect, ts, ts_opt, with_query, QueryParams,
};
use super::identity::ClientInfo;
use super::PublicState;
use crate::error::{ApiError, ApiResult};

/// `Cache-Control` of band, evidence and shell responses.
pub const BAND_CACHE_CONTROL: &str = "public, max-age=60, stale-while-revalidate=300";
const HISTORY_CACHE_CONTROL: &str = "public, max-age=300";

/// What a band ID resolves to.
#[derive(Debug)]
pub enum BandLookup {
    /// An active band.
    Found(Box<Entity>),
    /// Merged into this survivor (answer 308).
    Moved(Uuid),
}

fn not_found() -> ApiError {
    ApiError::not_found("No such band.")
}

/// Resolves a band ID: 404 for unknown, hidden and non-band entities, the
/// survivor for a merged one.
pub async fn lookup_band(conn: &mut Conn, id: Uuid) -> ApiResult<BandLookup> {
    let Some(e) = entity::get(conn, EntityId(id)).await? else {
        return Err(not_found());
    };
    if e.kind != EntityKind::Band {
        return Err(not_found());
    }
    match e.status {
        EntityStatus::Hidden => Err(not_found()),
        EntityStatus::Active => Ok(BandLookup::Found(Box::new(e))),
        EntityStatus::Merged => {
            let survivor = entity::resolve(conn, EntityId(id)).await?;
            match entity::get(conn, survivor).await? {
                Some(s)
                    if s.status == EntityStatus::Active
                        && s.kind == EntityKind::Band
                        && s.id.0 != id =>
                {
                    Ok(BandLookup::Moved(s.id.0))
                }
                _ => Err(not_found()),
            }
        }
    }
}

/// A band response, or where the band moved to.
#[derive(Debug)]
pub enum BandOutcome {
    /// The `/bands/{id}` body.
    Body(Cached),
    /// Merged into this survivor.
    Moved(Uuid),
}

fn external_url(link: &repo::ExternalLink) -> Option<String> {
    if let Some(u) = link
        .url
        .as_deref()
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
    {
        return Some(u.to_owned());
    }
    let id = &link.external_id;
    let safe = !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !safe {
        return None;
    }
    match link.source.as_str() {
        "mb" => Some(format!("https://musicbrainz.org/artist/{id}")),
        "wikidata" => Some(format!("https://www.wikidata.org/wiki/{id}")),
        "discogs" => Some(format!("https://www.discogs.com/artist/{id}")),
        _ => None,
    }
}

fn round3(x: f32) -> f64 {
    (f64::from(x) * 1000.0).round() / 1000.0
}

fn default_temporal() -> Value {
    json!({"latest_support_year": null, "latest_refute_year": null, "dormant": false, "members_departed": false})
}

async fn assessment_json(
    s: &PublicState,
    conn: &mut Conn,
    a: &repo::PublicAssessment,
) -> ApiResult<Value> {
    let tier = Tier::new(a.tier)?;
    let wording = s.app.wording.for_tier(tier)?;
    let mut counts = Map::new();
    for (claim_type, n) in repo::claim_counts(conn, a.id).await? {
        counts.insert(claim_type, json!(n));
    }
    let cited = repo::cited_documents(conn, a.id).await?;
    let basis = match &a.basis {
        Some(Value::Array(items)) => Value::Array(items.clone()),
        _ => json!([]),
    };
    let temporal = match &a.temporal {
        Some(Value::Object(o)) => Value::Object(o.clone()),
        _ => default_temporal(),
    };
    let ruleset = a.ruleset_version.as_deref().map_or(Value::Null, |v| {
        v.parse::<i64>().map_or_else(|_| json!(v), |n| json!(n))
    });
    Ok(json!({
        "id": a.id,
        "tier": a.tier,
        "tier_label": wording.label,
        "tier_meaning": wording.meaning,
        "confidence": round3(a.confidence),
        "confidence_band": confidence_band(a.confidence),
        "reviewed": a.reviewed,
        "published_at": ts_opt(a.published_at),
        "under_dispute": a.under_dispute,
        "summary": a.summary,
        "claim_counts": counts,
        "cited_documents": cited,
        "basis": basis,
        "coverage": a.coverage,
        "temporal": temporal,
        "versions": {
            "ruleset": ruleset,
            "scorer": a.scorer_version,
            "models": a.model_versions,
            "summary": a.summary_version,
            "methodology_url": "/methodology",
        },
    }))
}

async fn band_json(s: &PublicState, conn: &mut Conn, e: &Entity) -> ApiResult<Value> {
    let aliases: Vec<Value> = repo::aliases(conn, e.id, &e.canonical_name)
        .await?
        .into_iter()
        .map(|a| json!({"alias": a.alias, "script": a.script, "kind": a.kind}))
        .collect();
    let same_name: Vec<Value> = repo::same_name(conn, e.id, &e.name_norm)
        .await?
        .into_iter()
        .map(|o| {
            json!({
                "id": o.id,
                "name": o.canonical_name,
                "slug": slugify(&o.canonical_name),
                "disambiguation": o.disambiguation,
                "country": o.country,
            })
        })
        .collect();
    let links: Vec<Value> = repo::external_links(conn, e.id)
        .await?
        .iter()
        .filter_map(|l| external_url(l).map(|url| json!({"source": l.source, "url": url})))
        .collect();
    let assessment = repo::assessment(conn, e.id).await?;
    let states = &s.app.wording.states;
    let (state, state_label, state_meaning, assessment_value) = if let Some(a) = &assessment {
        (
            "published",
            Value::Null,
            Value::Null,
            assessment_json(s, conn, a).await?,
        )
    } else {
        // "published" without a row can only be a race with a withdrawal.
        let st = repo::analysis_state(conn, e.id).await?;
        if st == "none" {
            (
                "none",
                json!(states.none_label),
                json!(states.none_meaning),
                Value::Null,
            )
        } else {
            (
                "pending",
                json!(states.pending_label),
                json!(states.pending_meaning),
                Value::Null,
            )
        }
    };
    Ok(json!({
        "id": e.id,
        "name": e.canonical_name,
        "slug": slugify(&e.canonical_name),
        "aliases": aliases,
        "disambiguation": e.disambiguation,
        "country": e.country,
        "begin_year": e.begin_year,
        "end_year": e.end_year,
        "same_name": same_name,
        "external_links": links,
        "analysis_state": state,
        "state_label": state_label,
        "state_meaning": state_meaning,
        "assessment": assessment_value,
    }))
}

/// The `/bands/{id}` body from the cache or the database.
pub async fn band_cached(s: &PublicState, id: Uuid) -> ApiResult<BandOutcome> {
    let key = s.cache.entity_key("band", id, "");
    if let Some(hit) = s.cache.get(&key).await {
        return Ok(BandOutcome::Body(hit));
    }
    let mut conn = bb_db::acquire(&s.app.public_pool).await?;
    match lookup_band(&mut conn, id).await? {
        BandLookup::Moved(to) => Ok(BandOutcome::Moved(to)),
        BandLookup::Found(e) => {
            let cached = Cached::json(&band_json(s, &mut conn, &e).await?);
            s.cache.put(key, cached.clone()).await;
            Ok(BandOutcome::Body(cached))
        }
    }
}

/// `GET /api/v1/bands/{id}`
pub async fn band(
    State(s): State<PublicState>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    Extension(client): Extension<ClientInfo>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    QueryParams::parse(raw.as_deref(), &[])?;
    let id = parse_id(&id)?;
    match band_cached(&s, id).await? {
        BandOutcome::Moved(to) => Ok(permanent_redirect(&format!("/api/v1/bands/{to}"))),
        BandOutcome::Body(cached) => {
            s.demand.page_view(id, &client);
            Ok(respond(&headers, &cached, BAND_CACHE_CONTROL))
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct EvidenceCursor {
    /// Assessment the page belongs to.
    a: Uuid,
    /// Filter fingerprint.
    f: String,
    r: i32,
    d: i32,
    i: Uuid,
}

fn translation_kind(row: &repo::EvidenceRow) -> Value {
    if row.translation.is_none() {
        Value::Null
    } else if row.human_authored == Some(true) {
        json!("human")
    } else {
        json!("machine")
    }
}

fn evidence_item(row: &repo::EvidenceRow, related: &HashMap<Uuid, Value>) -> Value {
    json!({
        "claim_id": row.id,
        "claim_type": row.claim_type,
        "polarity": row.polarity,
        "role": row.role,
        "quote": row.quote,
        "quote_lang": row.quote_lang,
        "translation": row.translation,
        "translation_kind": translation_kind(row),
        "translation_model": if row.translation.is_some() { json!(row.translation_model) } else { Value::Null },
        "event_date": date_opt(row.event_date),
        "event_precision": row.event_precision,
        "effective_date": date_opt(row.effective_date),
        "effective_precision": row.effective_precision,
        "effective_source": row.effective_source,
        "attributed_to": row.attributed_to,
        "related_entity": row.related_entity_id.and_then(|id| related.get(&id).cloned()),
        "human_reviewed": row.human_reviewed,
        "source": {
            "doc_id": row.doc_id,
            "url": row.source_url,
            "domain": row.source_domain,
            "title": row.source_title,
            "reputation": row.source_reputation,
            "published_at": ts_opt(row.source_published_at),
            "fetched_at": ts(row.source_fetched_at),
            "source_record": format!("/api/v1/sources/{}", row.doc_id),
        },
    })
}

/// `GET /api/v1/bands/{id}/evidence`
pub async fn evidence(
    State(s): State<PublicState>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let q = QueryParams::parse(raw.as_deref(), &["limit", "cursor", "type", "polarity"])?;
    let id = parse_id(&id)?;
    let limit = q.limit(25, 50)?;
    let mut types: Vec<String> = Vec::new();
    for t in q.all("type") {
        let parsed: ClaimType = t
            .parse()
            .map_err(|_| field_error("type", "unknown_value", "Unknown claim type."))?;
        types.push(parsed.as_str().to_owned());
    }
    types.sort();
    types.dedup();
    let polarity = match q.one("polarity")? {
        Some(p) => Some(
            p.parse::<ClaimPolarity>()
                .map_err(|_| field_error("polarity", "unknown_value", "Unknown polarity."))?
                .as_str(),
        ),
        None => None,
    };
    let cursor_text = q.one("cursor")?;
    let filter = format!("{}|{}", types.join(","), polarity.unwrap_or_default());
    let now = s.app.clock.now();
    let cursor: Option<EvidenceCursor> = match cursor_text {
        Some(c) => Some(s.cursors.decode("evidence", c, now)?),
        None => None,
    };
    if cursor.as_ref().is_some_and(|c| c.f != filter) {
        return Err(ApiError::bad_request(
            "The cursor does not belong to these filters.",
        ));
    }
    let position = cursor
        .as_ref()
        .map(|c| format!("{}.{}.{}", c.r, c.d, c.i))
        .unwrap_or_default();
    let key = s
        .cache
        .entity_key("evidence", id, &format!("{limit}:{filter}:{position}"));
    if let Some(hit) = s.cache.get(&key).await {
        return Ok(respond(&headers, &hit, BAND_CACHE_CONTROL));
    }

    let mut conn = bb_db::acquire(&s.app.public_pool).await?;
    let band = match lookup_band(&mut conn, id).await? {
        BandLookup::Moved(to) => {
            return Ok(permanent_redirect(&with_query(
                &format!("/api/v1/bands/{to}/evidence"),
                raw.as_deref(),
            )));
        }
        BandLookup::Found(e) => e,
    };
    let Some(assessment) = repo::assessment(&mut conn, band.id).await? else {
        let empty = Cached::json(&json!({"assessment_id": null, "items": [], "next_cursor": null}));
        s.cache.put(key, empty.clone()).await;
        return Ok(respond(&headers, &empty, BAND_CACHE_CONTROL));
    };
    if cursor.as_ref().is_some_and(|c| c.a != assessment.id) {
        return Err(ApiError::bad_request(
            "The rating changed since this cursor was issued. Start again from the first page.",
        ));
    }
    let after = cursor.as_ref().map(|c| repo::EvidenceKey {
        role_rank: c.r,
        date_rank: c.d,
        claim_id: c.i,
    });
    let type_filter = if types.is_empty() {
        None
    } else {
        Some(types.as_slice())
    };
    let fetch = i64::try_from(limit).unwrap_or(50) + 1;
    let mut rows = repo::evidence_page(
        &mut conn,
        assessment.id,
        type_filter,
        polarity,
        after,
        fetch,
    )
    .await?;
    let has_more = rows.len() > limit;
    rows.truncate(limit);

    let mut related_ids: Vec<Uuid> = rows.iter().filter_map(|r| r.related_entity_id).collect();
    related_ids.sort_unstable();
    related_ids.dedup();
    let related: HashMap<Uuid, Value> = repo::entity_names(&mut conn, &related_ids)
        .await?
        .into_iter()
        .map(|n| {
            (
                n.id,
                json!({"id": n.id, "kind": n.kind, "name": n.canonical_name}),
            )
        })
        .collect();

    let next_cursor = match rows.last() {
        Some(last) if has_more => {
            let c = EvidenceCursor {
                a: assessment.id,
                f: filter.clone(),
                r: last.role_rank,
                d: last.date_rank,
                i: last.id,
            };
            Value::String(s.cursors.encode("evidence", &c, now)?)
        }
        _ => Value::Null,
    };
    let items: Vec<Value> = rows.iter().map(|r| evidence_item(r, &related)).collect();
    let cached = Cached::json(
        &json!({"assessment_id": assessment.id, "items": items, "next_cursor": next_cursor}),
    );
    s.cache.put(key, cached.clone()).await;
    Ok(respond(&headers, &cached, BAND_CACHE_CONTROL))
}

/// Builds the history items: periods in order, the cause of each change
/// (none on the first), a note only for method changes.
#[must_use]
pub fn history_items(rows: &[repo::HistoryRow]) -> Vec<Value> {
    rows.iter()
        .filter(|r| r.published_at.is_some())
        .enumerate()
        .map(|(i, r)| {
            let cause = if i == 0 { None } else { r.change_cause.clone() };
            let note = if cause.as_deref() == Some("method_change") { r.change_note.clone() } else { None };
            let to = if r.status == "published" { None } else { r.superseded_at };
            json!({"from": ts_opt(r.published_at), "to": ts_opt(to), "tier": r.tier, "change_cause": cause, "note": note})
        })
        .collect()
}

/// `GET /api/v1/bands/{id}/history`
pub async fn history(
    State(s): State<PublicState>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    QueryParams::parse(raw.as_deref(), &[])?;
    let id = parse_id(&id)?;
    let key = s.cache.entity_key("history", id, "");
    if let Some(hit) = s.cache.get(&key).await {
        return Ok(respond(&headers, &hit, HISTORY_CACHE_CONTROL));
    }
    let mut conn = bb_db::acquire(&s.app.public_pool).await?;
    let band = match lookup_band(&mut conn, id).await? {
        BandLookup::Moved(to) => {
            return Ok(permanent_redirect(&format!("/api/v1/bands/{to}/history")))
        }
        BandLookup::Found(e) => e,
    };
    let rows = repo::history(&mut conn, band.id).await?;
    let cached = Cached::json(&json!({"items": history_items(&rows)}));
    s.cache.put(key, cached.clone()).await;
    Ok(respond(&headers, &cached, HISTORY_CACHE_CONTROL))
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn row(
        tier: i16,
        cause: Option<&str>,
        note: Option<&str>,
        status: &str,
        to: bool,
    ) -> repo::HistoryRow {
        repo::HistoryRow {
            tier,
            change_cause: cause.map(str::to_owned),
            change_note: note.map(str::to_owned),
            status: status.to_owned(),
            published_at: Some(datetime!(2027-01-10 08:00 UTC)),
            superseded_at: to.then_some(datetime!(2027-03-02 10:15 UTC)),
        }
    }

    #[test]
    fn history_shapes() {
        let items = history_items(&[
            row(
                2,
                Some("new_evidence"),
                Some("internal"),
                "superseded",
                true,
            ),
            row(
                3,
                Some("new_evidence"),
                Some("not shown"),
                "superseded",
                true,
            ),
            row(
                3,
                Some("method_change"),
                Some("Claim classifier updated"),
                "published",
                false,
            ),
        ]);
        assert_eq!(items[0]["change_cause"], Value::Null);
        assert_eq!(items[0]["to"], "2027-03-02T10:15:00Z");
        assert_eq!(items[1]["change_cause"], "new_evidence");
        assert_eq!(items[1]["note"], Value::Null);
        assert_eq!(items[2]["note"], "Claim classifier updated");
        assert_eq!(items[2]["to"], Value::Null);
    }

    #[test]
    fn external_urls() {
        let link = |source: &str, id: &str, url: Option<&str>| repo::ExternalLink {
            source: source.into(),
            external_id: id.into(),
            url: url.map(str::to_owned),
        };
        assert_eq!(
            external_url(&link(
                "ma",
                "1",
                Some("https://www.metal-archives.com/bands/x/1")
            ))
            .unwrap(),
            "https://www.metal-archives.com/bands/x/1"
        );
        assert_eq!(
            external_url(&link("mb", "abc-123", None)).unwrap(),
            "https://musicbrainz.org/artist/abc-123"
        );
        assert!(external_url(&link("ma", "1", None)).is_none());
        assert!(external_url(&link("mb", "a/../b", None)).is_none());
        assert!(external_url(&link("mb", "x", Some("javascript:alert(1)")))
            .is_some_and(|u| u.starts_with("https://musicbrainz")));
    }
}
