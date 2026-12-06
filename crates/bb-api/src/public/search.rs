//! `GET /bands?q=`: name search (`search.md`). Ranking never looks at the
//! tier (ADR W-08).

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use bb_core::taxonomy::Tier;
use bb_core::text::{match_form, nfc, slugify, squash_whitespace};
use bb_db::repo::public as repo;
use bb_db::repo::public::SearchHit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::cache::{respond, Cached};
use super::http::{field_error, QueryParams};
use super::PublicState;
use crate::error::{ApiError, ApiResult};

const CACHE_CONTROL: &str = "public, max-age=30";
/// Results reachable through paging.
pub const MAX_RESULTS: usize = 200;
const FUZZY_THRESHOLD: f32 = 0.35;
/// Queries shorter than this (in characters) run the prefix branch only.
const FUZZY_MIN_CHARS: usize = 4;
const STATEMENT_TIMEOUT_MS: u64 = 2000;

const LEADING_ARTICLES: &[&str] = &[
    "the", "die", "der", "das", "les", "le", "la", "los", "las", "el", "il",
];

/// The matching form of a typed query: the same function that produced
/// `alias_norm`, with whitespace collapsed.
#[must_use]
pub fn normalise_query(q: &str) -> String {
    let cleaned: String = q.chars().filter(|c| !c.is_control()).collect();
    squash_whitespace(&match_form(&nfc(cleaned.trim())))
}

/// The query variants to run: the query without a leading article (when it
/// has one and enough is left), and the query as typed.
#[must_use]
pub fn query_variants(q_norm: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(2);
    if let Some((first, rest)) = q_norm.split_once(' ') {
        if LEADING_ARTICLES.contains(&first) && rest.chars().count() >= 2 {
            out.push(rest.to_owned());
        }
    }
    out.push(q_norm.to_owned());
    out
}

/// Merges the hit lists of the variants: best score per entity, then score
/// descending, name, ID (stable paging).
#[must_use]
pub fn merge_hits(lists: Vec<Vec<SearchHit>>) -> Vec<SearchHit> {
    let mut best: HashMap<Uuid, SearchHit> = HashMap::new();
    for hit in lists.into_iter().flatten() {
        match best.get(&hit.id) {
            Some(existing) if existing.score >= hit.score => {}
            _ => {
                best.insert(hit.id, hit);
            }
        }
    }
    let mut out: Vec<SearchHit> = best.into_values().collect();
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.canonical_name.cmp(&b.canonical_name))
            .then_with(|| a.id.cmp(&b.id))
    });
    out.truncate(MAX_RESULTS);
    out
}

#[derive(Debug, Serialize, Deserialize)]
struct SearchCursor {
    q: String,
    c: Option<String>,
    o: usize,
}

async fn load_hits(
    s: &PublicState,
    q_norm: &str,
    country: Option<&str>,
) -> ApiResult<Arc<Vec<SearchHit>>> {
    let key = format!("{q_norm}\u{1f}{}", country.unwrap_or_default());
    if let Some(hit) = s.search_hits.get(&key).await {
        return Ok(hit);
    }
    let mut tx = bb_db::begin(&s.app.public_pool).await?;
    repo::set_local_statement_timeout(&mut tx, STATEMENT_TIMEOUT_MS).await?;
    let mut lists = Vec::new();
    for variant in query_variants(q_norm) {
        let fuzzy = variant.chars().count() >= FUZZY_MIN_CHARS;
        let limit = i64::try_from(MAX_RESULTS).unwrap_or(200);
        lists.push(
            repo::search_bands(&mut tx, &variant, fuzzy, FUZZY_THRESHOLD, country, limit).await?,
        );
    }
    bb_db::commit(tx).await?;
    let hits = Arc::new(merge_hits(lists));
    s.search_hits.insert(key, hits.clone()).await;
    Ok(hits)
}

/// `GET /api/v1/bands?q=`
pub async fn search(
    State(s): State<PublicState>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let params = QueryParams::parse(raw.as_deref(), &["q", "limit", "cursor", "country"])?;
    let q = params
        .one("q")?
        .ok_or_else(|| field_error("q", "required", "Enter a band name to search for."))?;
    let q_norm = normalise_query(q);
    let len = q_norm.chars().count();
    if len < 2 {
        return Err(field_error(
            "q",
            "too_short",
            "Enter at least 2 characters.",
        ));
    }
    if len > 100 || q.chars().count() > 200 {
        return Err(field_error(
            "q",
            "too_long",
            "Search for at most 100 characters.",
        ));
    }
    let limit = params.limit(20, 50)?;
    let country = match params.one("country")? {
        None => None,
        Some(c) if c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()) => {
            Some(c.to_ascii_uppercase())
        }
        Some(_) => {
            return Err(field_error(
                "country",
                "invalid",
                "country must be an ISO 3166-1 alpha-2 code.",
            ))
        }
    };
    let now = s.app.clock.now();
    let offset = match params.one("cursor")? {
        None => 0,
        Some(c) => {
            let cur: SearchCursor = s.cursors.decode("search", c, now)?;
            if cur.q != q_norm || cur.c != country {
                return Err(ApiError::bad_request(
                    "The cursor does not belong to this search.",
                ));
            }
            cur.o.min(MAX_RESULTS)
        }
    };

    let page_key = format!(
        "{q_norm}\u{1f}{}\u{1f}{limit}\u{1f}{offset}",
        country.as_deref().unwrap_or_default()
    );
    if let Some(hit) = s.cache.get_search(&page_key).await {
        return Ok(respond(&headers, &hit, CACHE_CONTROL));
    }

    let hits = load_hits(&s, &q_norm, country.as_deref()).await?;
    let end = (offset + limit).min(hits.len());
    let page: &[SearchHit] = hits.get(offset..end).unwrap_or(&[]);

    let ids: Vec<Uuid> = page.iter().map(|h| h.id).collect();
    let mut names: Vec<String> = page.iter().map(|h| h.name_norm.clone()).collect();
    names.sort();
    names.dedup();
    let mut conn = bb_db::acquire(&s.app.public_pool).await?;
    let states: HashMap<Uuid, repo::EntityState> = repo::entity_states(&mut conn, &ids)
        .await?
        .into_iter()
        .map(|st| (st.id, st))
        .collect();
    let same: HashMap<String, i64> = repo::same_name_counts(&mut conn, &names)
        .await?
        .into_iter()
        .collect();
    drop(conn);

    let wording = &s.app.wording;
    let mut items = Vec::with_capacity(page.len());
    for h in page {
        let st = states.get(&h.id);
        let published_tier = st
            .filter(|st| st.state == "published")
            .and_then(|st| st.tier);
        let (state, tier, tier_label, reviewed) = if let Some(t) = published_tier {
            let label = wording.for_tier(Tier::new(t)?)?.label.clone();
            (
                "published",
                json!(t),
                json!(label),
                st.and_then(|st| st.reviewed).unwrap_or(false),
            )
        } else {
            let pending = st.is_some_and(|st| st.state != "none");
            (
                if pending { "pending" } else { "none" },
                Value::Null,
                Value::Null,
                false,
            )
        };
        let state_label = match state {
            "pending" => json!(wording.states.pending_label),
            "none" => json!(wording.states.none_label),
            _ => Value::Null,
        };
        let matched_alias = if h.primary_name || h.matched_alias == h.canonical_name {
            Value::Null
        } else {
            json!(h.matched_alias)
        };
        items.push(json!({
            "id": h.id,
            "name": h.canonical_name,
            "slug": slugify(&h.canonical_name),
            "matched_alias": matched_alias,
            "disambiguation": h.disambiguation,
            "country": h.country,
            "begin_year": h.begin_year,
            "end_year": h.end_year,
            "analysis_state": state,
            "state_label": state_label,
            "tier": tier,
            "tier_label": tier_label,
            "reviewed": reviewed,
            "same_name_count": same.get(&h.name_norm).copied().unwrap_or(1),
        }));
    }
    let next_cursor = if end < hits.len() {
        let c = SearchCursor {
            q: q_norm.clone(),
            c: country.clone(),
            o: end,
        };
        Value::String(s.cursors.encode("search", &c, now)?)
    } else {
        Value::Null
    };
    let cached = Cached::json(&json!({"items": items, "next_cursor": next_cursor}));
    s.cache.put_search(page_key, cached.clone()).await;
    Ok(respond(&headers, &cached, CACHE_CONTROL))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(id: Uuid, name: &str, score: f64) -> SearchHit {
        SearchHit {
            id,
            canonical_name: name.to_owned(),
            name_norm: match_form(name),
            disambiguation: None,
            country: None,
            begin_year: None,
            end_year: None,
            matched_alias: name.to_owned(),
            primary_name: true,
            score,
        }
    }

    #[test]
    fn queries_are_normalised_like_aliases() {
        assert_eq!(normalise_query("  Motörhead  "), "motorhead");
        assert_eq!(normalise_query("MOTORHEAD"), normalise_query("Motörhead"));
        assert_eq!(normalise_query("Dark\u{0}  Throne"), "dark throne");
        assert_eq!(normalise_query("a"), "a");
    }

    #[test]
    fn leading_articles_give_a_second_variant() {
        assert_eq!(
            query_variants("the ruins of beverast"),
            vec!["ruins of beverast", "the ruins of beverast"]
        );
        assert_eq!(query_variants("die"), vec!["die"]);
        assert_eq!(query_variants("the x"), vec!["the x"]);
        assert_eq!(query_variants("burzum"), vec!["burzum"]);
    }

    #[test]
    fn merge_keeps_the_best_score_and_orders_stably() {
        let (a, b, c) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let merged = merge_hits(vec![
            vec![hit(a, "Example", 0.5), hit(b, "Example", 0.9)],
            vec![hit(a, "Example", 0.9), hit(c, "Another", 0.9)],
        ]);
        let order: Vec<Uuid> = merged.iter().map(|h| h.id).collect();
        // Same score: by name, then by ID.
        assert_eq!(order, vec![c, a, b]);
        assert!((merged[1].score - 0.9).abs() < f64::EPSILON);
    }
}
