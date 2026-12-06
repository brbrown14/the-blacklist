//! `GET /sources/{doc_id}`: the public "snapshot view" (ADR W-06). The
//! record of an archived source and the excerpts cited from it; never the
//! archived page itself. Only documents cited by a published assessment are
//! reachable.

use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use bb_core::text::slugify;
use bb_db::repo::public as repo;
use serde_json::{json, Value};

use super::cache::{respond, Cached};
use super::http::{parse_id, ts, ts_opt, QueryParams};
use super::PublicState;
use crate::error::{ApiError, ApiResult};

const CACHE_CONTROL: &str = "public, max-age=3600";
/// Characters of context either side of a quote.
const CONTEXT_CHARS: i32 = 300;

/// `GET /api/v1/sources/{doc_id}`
pub async fn source(
    State(s): State<PublicState>,
    Path(doc_id): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    QueryParams::parse(raw.as_deref(), &[])?;
    let doc_id = parse_id(&doc_id)?;
    // Not tied to one entity: the global epoch and the TTL bound staleness.
    let key = s.cache.entity_key("source", doc_id, "");
    if let Some(hit) = s.cache.get(&key).await {
        return Ok(respond(&headers, &hit, CACHE_CONTROL));
    }
    let mut conn = bb_db::acquire(&s.app.public_pool).await?;
    let Some(doc) = repo::source(&mut conn, doc_id).await? else {
        return Err(ApiError::not_found("No such source record."));
    };
    let excerpts: Vec<Value> = repo::source_excerpts(&mut conn, doc_id, CONTEXT_CHARS)
        .await?
        .into_iter()
        .filter(|x| x.claim_id.is_some() && x.quote.is_some())
        .map(|x| {
            json!({
                "claim_id": x.claim_id,
                "before": x.before.unwrap_or_default(),
                "quote": x.quote.unwrap_or_default(),
                "after": x.after.unwrap_or_default(),
                "heading_path": x.heading_path,
            })
        })
        .collect();
    let cited_by: Vec<Value> = repo::source_cited_by(&mut conn, doc_id)
        .await?
        .into_iter()
        .map(|b| json!({"id": b.id, "name": b.canonical_name, "slug": slugify(&b.canonical_name)}))
        .collect();
    drop(conn);
    let cached = Cached::json(&json!({
        "doc_id": doc.id,
        "url": doc.url,
        "domain": doc.domain,
        "title": doc.title,
        "language": doc.language,
        "reputation": doc.reputation,
        "published_at": ts_opt(doc.published_at),
        "archived_at": ts(doc.fetched_at),
        "content_sha256": doc.content_hash,
        "still_latest": doc.is_latest,
        "excerpts": excerpts,
        "cited_by": cited_by,
    }));
    s.cache.put(key, cached.clone()).await;
    Ok(respond(&headers, &cached, CACHE_CONTROL))
}
