//! `GET /challenge`, `GET /meta` and `GET /openapi.json` (`api-spec.md`).

use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Extension;
use bb_core::enums::{ChangeCause, ClaimType};
use bb_core::taxonomy::Wording;
use bb_db::repo::public as repo;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::cache::{respond, Cached};
use super::challenge::{Purpose, ALGORITHM};
use super::forms::is_flooded;
use super::http::{field_error, no_store_json, parse_id, ts, QueryParams};
use super::identity::ClientInfo;
use super::validate::EXCLUDED_SOURCES;
use super::PublicState;
use crate::error::ApiResult;

const META_CACHE_CONTROL: &str = "public, max-age=300";

/// `GET /api/v1/challenge?for=&entity_id=`: a proof-of-work challenge at the
/// difficulty the named form currently requires.
pub async fn challenge(
    State(s): State<PublicState>,
    RawQuery(raw): RawQuery,
    Extension(client): Extension<ClientInfo>,
) -> ApiResult<Response> {
    let params = QueryParams::parse(raw.as_deref(), &["for", "entity_id"])?;
    let purpose = match params.one("for")? {
        None => None,
        Some(p) => Some(Purpose::parse(p).ok_or_else(|| {
            field_error(
                "for",
                "unknown_value",
                "for must be request-analysis, tips or disputes.",
            )
        })?),
    };
    let entity_id = match params.one("entity_id")? {
        None => None,
        Some(id) => Some(
            parse_id(id).map_err(|_| field_error("entity_id", "invalid", "Must be a band ID."))?,
        ),
    };
    let now = s.app.clock.now();
    // A flooded entity's forms need a harder proof; the challenge must be
    // issued at that difficulty or the form could never be submitted.
    let flooded = match (purpose, entity_id) {
        (Some(Purpose::Tips | Purpose::Disputes), Some(id)) if s.challenge.enforced() => {
            let mut conn = bb_db::acquire(&s.app.public_pool).await?;
            let day = now.replace_time(time::Time::MIDNIGHT);
            let counts = repo::submission_counts(
                &mut conn,
                &client.hash,
                Some(id),
                day,
                now - time::Duration::hours(24),
            )
            .await?;
            is_flooded(&counts)
        }
        _ => false,
    };
    let bits = s.challenge.required_bits(purpose, flooded, now);
    let issued = s.challenge.issue(bits, now);
    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "challenge": issued.challenge,
            "algorithm": ALGORITHM,
            "difficulty": issued.difficulty,
            "expires_at": ts(issued.expires_at),
            "required": s.challenge.enforced(),
        }),
    ))
}

/// The `tiers` array of `/meta`, highest tier first.
#[must_use]
pub fn tiers_json(wording: &Wording) -> Vec<Value> {
    let mut tiers: Vec<&bb_core::taxonomy::TierWording> = wording.tier.iter().collect();
    tiers.sort_by_key(|t| std::cmp::Reverse(t.tier));
    tiers
        .into_iter()
        .map(|t| {
            json!({
                "tier": t.tier,
                "label": t.label,
                "short": t.meaning,
                "requires_review": t.requires_review,
            })
        })
        .collect()
}

/// The `change_causes` array: the wording file's label when it has one, the
/// built-in label otherwise.
#[must_use]
pub fn change_causes_json(wording: &Wording) -> Vec<Value> {
    ChangeCause::ALL
        .iter()
        .map(|c| {
            let label = wording
                .change_causes
                .get(c.as_str())
                .map_or(c.label(), String::as_str);
            json!({"cause": c.as_str(), "label": label})
        })
        .collect()
}

fn string_map(map: &std::collections::BTreeMap<String, String>) -> Value {
    Value::Object(
        map.iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect::<Map<String, Value>>(),
    )
}

/// `GET /api/v1/meta`
pub async fn meta(
    State(s): State<PublicState>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    QueryParams::parse(raw.as_deref(), &[])?;
    let key = s.cache.entity_key("meta", Uuid::nil(), "");
    if let Some(hit) = s.cache.get(&key).await {
        return Ok(respond(&headers, &hit, META_CACHE_CONTROL));
    }
    let cfg = &s.app.cfg;
    let wording = &s.app.wording;
    let mut conn = bb_db::acquire(&s.app.public_pool).await?;
    let stats = repo::site_stats(&mut conn).await?;
    let method_status = repo::method_status(
        &mut conn,
        i32::try_from(cfg.train.min_reference_serious).unwrap_or(i32::MAX),
        i32::try_from(cfg.train.min_reference_other).unwrap_or(i32::MAX),
    )
    .await?;
    drop(conn);
    let stats = match stats {
        Some(st) => json!({
            "bands_in_scope": st.bands_in_scope,
            "bands_analysed": st.bands_assessed,
            "by_tier": st.per_tier,
            "updated_at": ts(st.updated_at),
        }),
        // Before the first `maint.site_stats` run.
        None => Value::Null,
    };
    let claim_types: Vec<Value> = ClaimType::ALL
        .iter()
        .map(|c| json!({"type": c.as_str(), "label": c.label()}))
        .collect();
    let cached = Cached::json(&json!({
        "tiers": tiers_json(wording),
        "states": {
            "none": {"label": wording.states.none_label, "meaning": wording.states.none_meaning},
            "pending": {"label": wording.states.pending_label, "meaning": wording.states.pending_meaning},
        },
        "claim_types": claim_types,
        "wording_version": wording.wording_version,
        "change_causes": change_causes_json(wording),
        "method_status": method_status,
        "stats": stats,
        "methodology_version": cfg.api.methodology_version,
        "excluded_sources": EXCLUDED_SOURCES,
        "texts": string_map(&wording.fixed),
        "effective_date": string_map(&wording.effective_date),
        "association": string_map(&wording.association),
        "forms": {
            "requests_enabled": cfg.api.forms.requests_enabled,
            "disputes_enabled": cfg.api.forms.disputes_enabled,
            "tips_enabled": cfg.api.forms.tips_enabled,
            "dispute_sla_days": cfg.api.dispute_sla_days,
        },
    }));
    s.cache.put(key, cached.clone()).await;
    Ok(respond(&headers, &cached, META_CACHE_CONTROL))
}

/// `GET /api/v1/openapi.json`
pub async fn openapi(
    State(s): State<PublicState>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    QueryParams::parse(raw.as_deref(), &[])?;
    let cached = Cached::json(&crate::openapi::document(&s.origin()));
    Ok(respond(&headers, &cached, META_CACHE_CONTROL))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_change_cause_has_a_label() {
        let wording = Wording::from_toml(include_str!("../../../../config/wording.toml")).unwrap();
        let causes = change_causes_json(&wording);
        assert_eq!(causes.len(), ChangeCause::ALL.len());
        assert!(causes
            .iter()
            .all(|c| c["label"].as_str().is_some_and(|l| !l.is_empty())));
        let tiers = tiers_json(&wording);
        assert_eq!(tiers.len(), 5);
        assert_eq!(tiers[0]["tier"], 4);
        assert_eq!(tiers[4]["tier"], 0);
    }
}
