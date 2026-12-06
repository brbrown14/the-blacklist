//! The reference set: review clicks turned into labels.
//!
//! `refresh` reads reviewer decisions (`claim.review_status` with the latest
//! `review_action`, reviewed assessments, spot-check answers), writes
//! `ref_example` and `ref_band`, assigns every new entity to a `ref_group`
//! with a frozen 60/20/20 split, and marks teacher rows that a click
//! contradicts as `superseded_by_review`.

use std::collections::HashMap;

use bb_core::ids::EntityId;
use bb_core::Result;
use bb_db::repo::learning::{self as repo, RefExample, ReviewedClaim};
use bb_db::repo::{card, settings};
use bb_db::{Conn, Env};
use serde::Serialize;
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::teacher::{inputs, locate};

const KEY_CLAIMS: &str = "learning.refset.claims";
const KEY_BANDS: &str = "learning.refset.bands";
const KEY_SPOT: &str = "learning.refset.spot_checks";
const KEY_SUPERSEDE: &str = "learning.refset.supersede";
/// `kv_state` key of the running teacher-precision tally
/// (`{"<stage>": {"agree": n, "total": n}}`).
pub const KEY_TEACHER_PRECISION: &str = "learning.teacher_precision";

/// Rows read per page.
const PAGE: i64 = 200;
/// Label rosters up to this size link their bands into one group.
const MAX_ROSTER: i64 = 50;
/// Serious bands needed before the split choice corrects the serious share.
const MIN_SERIOUS_FOR_BALANCE: i64 = 5;

/// What one refresh did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RefreshReport {
    /// Claim-level examples written.
    pub examples: u32,
    /// Band labels written.
    pub bands: u32,
    /// Groups created.
    pub groups: u32,
    /// Teacher rows superseded by a click.
    pub superseded: u32,
}

/// Reads a timestamp stored under `key` (`{"t": "<rfc3339>"}`).
pub async fn get_time(conn: &mut Conn, key: &str) -> Result<Option<OffsetDateTime>> {
    let v = settings::get_state(conn, key).await?;
    Ok(v.as_ref()
        .and_then(|v| v.get("t"))
        .and_then(Value::as_str)
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok()))
}

/// Stores a timestamp under `key`.
pub async fn set_time(conn: &mut Conn, key: &str, t: OffsetDateTime) -> Result<()> {
    settings::set_state(conn, key, &json!({"t": bb_core::time::rfc3339(t)})).await
}

/// Split counts used when a new group is placed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeriousCounts {
    /// Serious (T3/T4) bands in `train`.
    pub train: i64,
    /// Serious bands in `val`.
    pub val: i64,
    /// Serious bands in `test`.
    pub test: i64,
}

/// Chooses the split of a new group. The base choice is a seeded hash of the
/// group ID (60/20/20). For a serious band, once a few exist, the split whose
/// serious share is furthest below its target is chosen instead, so that the
/// rare class does not end up missing from `val` or `test`.
#[must_use]
pub fn choose_split(
    group_id: &str,
    seed: u64,
    serious: bool,
    counts: SeriousCounts,
) -> &'static str {
    let total = counts.train + counts.val + counts.test;
    if serious && total >= MIN_SERIOUS_FOR_BALANCE {
        #[allow(clippy::cast_precision_loss)]
        let deficit = |have: i64, target: f64| target - (have as f64) / (total as f64);
        let options = [
            ("train", deficit(counts.train, 0.6)),
            ("val", deficit(counts.val, 0.2)),
            ("test", deficit(counts.test, 0.2)),
        ];
        let mut best = options[0];
        for o in options {
            if o.1 > best.1 + 1e-9 {
                best = o;
            }
        }
        if best.1 > 0.05 {
            return best.0;
        }
    }
    let mut bytes = seed.to_be_bytes().to_vec();
    bytes.extend_from_slice(group_id.as_bytes());
    let hex = bb_core::version::sha256_hex(&bytes);
    let bucket = u64::from_str_radix(hex.get(..8).unwrap_or("0"), 16).unwrap_or(0) % 100;
    if bucket < 60 {
        "train"
    } else if bucket < 80 {
        "val"
    } else {
        "test"
    }
}

/// Makes sure `entity_id` belongs to a reference group; returns `true` when a
/// new group was created. An entity linked to an existing group (shared
/// member, split, namesake, small label roster) joins it, so that related
/// bands never sit on both sides of a split. A split never changes afterwards.
pub async fn ensure_group(
    conn: &mut Conn,
    env: &Env,
    entity_id: EntityId,
    serious: bool,
    now: OffsetDateTime,
) -> Result<bool> {
    if repo::ref_group_of(conn, entity_id).await?.is_some() {
        return Ok(false);
    }
    let linked = repo::linked_ref_groups(conn, entity_id, MAX_ROSTER).await?;
    if let Some((group_id, split)) = linked.first() {
        if linked.iter().any(|(_, s)| s != split) {
            // Splits are frozen, so a link across splits can only be reported.
            tracing::warn!(entity = %entity_id, groups = linked.len(), "entity links reference groups in different splits");
            metrics::counter!("bb_ref_group_cross_split_links_total").increment(1);
        }
        repo::add_ref_group_member(conn, group_id, entity_id).await?;
        return Ok(false);
    }
    let mut counts = SeriousCounts::default();
    for (split, is_serious, n) in repo::ref_band_split_counts(conn).await? {
        if is_serious {
            match split.as_str() {
                "train" => counts.train = n,
                "val" => counts.val = n,
                _ => counts.test = n,
            }
        }
    }
    let group_id = format!("g-{}", entity_id.0);
    let seed = env.cfg.train.seed;
    let split = choose_split(&group_id, seed, serious, counts);
    repo::insert_ref_group(
        conn,
        &group_id,
        split,
        i64::from_ne_bytes(seed.to_ne_bytes()),
        now,
    )
    .await?;
    repo::add_ref_group_member(conn, &group_id, entity_id).await?;
    Ok(true)
}

/// Maps a reviewer decision on a claim to per-stage labels:
/// `(decision, reason_code, labels)`. `None` means the click carries no
/// chain label (still pending, or a reject reason that judges the source,
/// repetition or time: `source_unreliable`, `duplicate`, `stale`, `other`).
#[must_use]
pub fn claim_labels(rc: &ReviewedClaim) -> Option<(&'static str, Option<String>, Value)> {
    let reason = rc
        .action_after
        .as_ref()
        .and_then(|a| a.get("reason_code"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let polarity = inputs::normalise_polarity(&rc.claim_type, &rc.polarity);
    let start = usize::try_from(rc.quote_start).unwrap_or(0);
    let end = usize::try_from(rc.quote_end).unwrap_or(0);
    if end <= start || end > rc.text.len() {
        return None;
    }
    let span = json!({
        "start": start,
        "end": end,
        "start_char": locate::char_offset(&rc.text, start),
        "end_char": locate::char_offset(&rc.text, end),
    });
    let corrected_from = rc
        .action_before
        .as_ref()
        .and_then(|b| b.get("claim_type"))
        .and_then(Value::as_str)
        .filter(|t| *t != rc.claim_type);
    // (s2 span is evidence, s3 type, s3 use, s4 label, s5 label)
    let positive = (
        true,
        rc.claim_type.as_str(),
        true,
        Some("yes"),
        Some("entailment"),
    );
    let (decision, (s2, s3_type, s3_use, s4, s5)): (&'static str, _) =
        if rc.manual && rc.review_status != "rejected" {
            ("manual", positive)
        } else {
            match rc.review_status.as_str() {
                "approved" => ("approved", positive),
                "rejected" => match reason.as_deref() {
                    Some("wrong_subject") => (
                        "rejected",
                        (true, rc.claim_type.as_str(), true, Some("no"), None),
                    ),
                    Some("not_supported" | "quote_out_of_context") => (
                        "rejected",
                        (false, rc.claim_type.as_str(), false, None, Some("neutral")),
                    ),
                    Some("satire_or_fiction") => (
                        "rejected",
                        (false, bb_core::inference::labels::S3_NONE, true, None, None),
                    ),
                    _ => return None,
                },
                _ => return None,
            }
        };
    let labels = json!({
        "s1": {"label": if s4 == Some("yes") { "relevant" } else { "not_relevant" }, "use": s4 == Some("yes")},
        "s2": {"span": span, "label": "EVIDENCE", "use": s2},
        "s3": {"claim_type": s3_type, "polarity": if s3_type == bb_core::inference::labels::S3_NONE { "neutral" } else { polarity }, "use": s3_use},
        "s4": {"label": s4, "use": s4.is_some()},
        "s5": {"label": s5, "use": s5.is_some()},
        "corrected_from": corrected_from,
    });
    Some((decision, reason, labels))
}

fn overlaps(a: (u64, u64), b: (u64, u64)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

fn span_of(v: &Value) -> Option<(u64, u64)> {
    Some((v.get("start")?.as_u64()?, v.get("end")?.as_u64()?))
}

/// Compares a click's labels with a teacher row's `located` document for the
/// same chunk and entity. Returns `(stage, agrees)` for every stage both
/// sides label. Pure.
#[must_use]
pub fn teacher_agreement(labels: &Value, located: &Value) -> Vec<(&'static str, bool)> {
    let mut out = Vec::new();
    let Some(span) = labels.pointer("/s2/span").and_then(span_of) else {
        return out;
    };
    let claims = located
        .get("claims")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let hit = claims.iter().find(|c| {
        c.get("quote")
            .and_then(span_of)
            .is_some_and(|q| overlaps(q, span))
    });
    let click_uses = |stage: &str| {
        labels
            .pointer(&format!("/{stage}/use"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    match hit {
        None => {
            // The teacher saw the chunk and did not mark this span.
            let complete = located
                .pointer("/s2/complete")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if click_uses("s2") && complete {
                out.push(("s2", false));
            }
        }
        Some(c) => {
            let teacher_uses = |stage: &str| {
                c.pointer(&format!("/use/{stage}"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            };
            if teacher_uses("s2") || click_uses("s2") {
                out.push(("s2", teacher_uses("s2") == click_uses("s2")));
            }
            if teacher_uses("s3") && click_uses("s3") {
                out.push((
                    "s3",
                    c.pointer("/s3/claim_type") == labels.pointer("/s3/claim_type"),
                ));
            }
            if teacher_uses("s4") && click_uses("s4") {
                out.push(("s4", c.pointer("/s4/label") == labels.pointer("/s4/label")));
            }
            if teacher_uses("s5") && click_uses("s5") {
                out.push(("s5", c.pointer("/s5/label") == labels.pointer("/s5/label")));
            }
        }
    }
    out
}

fn example_from(
    rc: &ReviewedClaim,
    card_text: &str,
    name: &str,
    decision: &str,
    reason: Option<String>,
    labels: Value,
) -> RefExample {
    let start = usize::try_from(rc.quote_start).unwrap_or(0);
    let end = usize::try_from(rc.quote_end).unwrap_or(0);
    let polarity = inputs::normalise_polarity(&rc.claim_type, &rc.polarity);
    let s3 = inputs::s3(card_text, &rc.text, start, end);
    let s4 = inputs::s4(card_text, rc.prev_text.as_deref(), &rc.text, start, end);
    let s5 = inputs::s5(&rc.text, start, end, &rc.claim_type, polarity, name);
    RefExample {
        claim_id: rc.claim_id,
        entity_id: rc.entity_id,
        chunk_id: rc.chunk_id,
        lang: rc.lang.clone(),
        decision: decision.to_owned(),
        reason_code: reason,
        labels,
        inputs: json!({
            "input_format": inputs::INPUT_FORMAT,
            "card": card_text,
            "target_name": name,
            "s3": {"a": s3.0, "b": s3.1},
            "s4": {"a": s4.0, "b": s4.1},
            "s5": {"a": s5.0, "b": s5.1},
        }),
        review_action_id: rc.action_id,
        as_of: rc.as_of,
    }
}

/// Brings `ref_example`, `ref_band`, the groups and the supersession marks up
/// to date. Idempotent; every step keeps its own watermark in `kv_state`.
pub async fn refresh(env: &Env, now: OffsetDateTime) -> Result<RefreshReport> {
    let mut report = RefreshReport::default();
    let mut conn = bb_db::acquire(&env.pool).await?;
    let conn: &mut Conn = &mut conn;

    // 1. Claim-level examples.
    let state = settings::get_state(conn, KEY_CLAIMS).await?;
    let mut after_time = state
        .as_ref()
        .and_then(|v| v.get("t"))
        .and_then(Value::as_str)
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let mut after_id = state
        .as_ref()
        .and_then(|v| v.get("id"))
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .unwrap_or_else(Uuid::nil);
    let mut cards: HashMap<EntityId, (String, String)> = HashMap::new();
    loop {
        let page = repo::reviewed_claims_after(conn, after_time, after_id, PAGE).await?;
        let Some(last) = page.last() else { break };
        let (last_time, last_id) = (last.as_of, last.claim_id.0);
        for rc in &page {
            let Some((decision, reason, labels)) = claim_labels(rc) else {
                continue;
            };
            if let std::collections::hash_map::Entry::Vacant(e) = cards.entry(rc.entity_id) {
                let c = card::load_card(conn, rc.entity_id).await?;
                e.insert((c.text, c.name));
            }
            let Some((card_text, name)) = cards.get(&rc.entity_id) else {
                continue;
            };
            if ensure_group(conn, env, rc.entity_id, false, now).await? {
                report.groups += 1;
            }
            repo::upsert_ref_example(
                conn,
                &example_from(rc, card_text, name, decision, reason, labels),
            )
            .await?;
            report.examples += 1;
        }
        after_time = last_time;
        after_id = last_id;
        settings::set_state(
            conn,
            KEY_CLAIMS,
            &json!({"t": bb_core::time::rfc3339(after_time), "id": after_id.to_string()}),
        )
        .await?;
        if i64::try_from(page.len()).unwrap_or(0) < PAGE {
            break;
        }
    }

    // 2. Band-level labels: reviewed assessments, then confirming spot checks.
    for (key, from_spot_checks) in [(KEY_BANDS, false), (KEY_SPOT, true)] {
        loop {
            let since = get_time(conn, key)
                .await?
                .unwrap_or(OffsetDateTime::UNIX_EPOCH);
            let bands = if from_spot_checks {
                repo::spot_check_bands_since(conn, since, PAGE).await?
            } else {
                repo::reviewed_bands_since(conn, since, PAGE).await?
            };
            let Some(last) = bands.last() else { break };
            let newest = last.as_of;
            for b in &bands {
                if ensure_group(conn, env, b.entity_id, matches!(b.tier, 3 | 4), now).await? {
                    report.groups += 1;
                }
                repo::upsert_ref_band(conn, b).await?;
                report.bands += 1;
            }
            // Rows that share the last timestamp of a full page are read again
            // next time (the upsert makes that harmless); a page of identical
            // timestamps must still advance.
            let next = if newest > since {
                newest
            } else {
                newest + time::Duration::microseconds(1)
            };
            set_time(conn, key, next).await?;
            if i64::try_from(bands.len()).unwrap_or(0) < PAGE {
                break;
            }
        }
    }

    // 3. Supersession and the teacher-precision tally.
    let since = get_time(conn, KEY_SUPERSEDE)
        .await?
        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let changed = repo::ref_examples_changed_since(conn, since, 5000).await?;
    let mut tally: HashMap<&'static str, (u64, u64)> = HashMap::new();
    for e in &changed {
        for (id, located) in repo::teacher_rows_for(conn, e.chunk_id, e.entity_id).await? {
            let verdicts = teacher_agreement(&e.labels, &located);
            for (stage, agrees) in &verdicts {
                let t = tally.entry(*stage).or_insert((0, 0));
                t.1 += 1;
                if *agrees {
                    t.0 += 1;
                }
            }
            if verdicts.iter().any(|(_, agrees)| !agrees)
                && repo::supersede(conn, id, e.review_action_id).await?
            {
                report.superseded += 1;
            }
        }
    }
    if !changed.is_empty() {
        let mut stored = settings::get_state(conn, KEY_TEACHER_PRECISION)
            .await?
            .unwrap_or_else(|| json!({}));
        for (stage, (agree, total)) in tally {
            let prev_agree = stored
                .pointer(&format!("/{stage}/agree"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let prev_total = stored
                .pointer(&format!("/{stage}/total"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            stored[stage] = json!({"agree": prev_agree + agree, "total": prev_total + total});
        }
        settings::set_state(conn, KEY_TEACHER_PRECISION, &stored).await?;
        set_time(conn, KEY_SUPERSEDE, now).await?;
    }
    metrics::counter!("bb_teacher_superseded_total").increment(u64::from(report.superseded));
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bb_core::ids::{ChunkId, ClaimId};

    fn reviewed(status: &str, reason: Option<&str>, manual: bool) -> ReviewedClaim {
        ReviewedClaim {
            claim_id: ClaimId(Uuid::from_u128(1)),
            entity_id: EntityId(Uuid::from_u128(2)),
            chunk_id: ChunkId(Uuid::from_u128(3)),
            claim_type: "festival".into(),
            polarity: "supports".into(),
            quote_start: 4,
            quote_end: 20,
            review_status: status.into(),
            manual,
            as_of: OffsetDateTime::UNIX_EPOCH,
            text: "The band played the festival in 2004 and left.".into(),
            lang: "en".into(),
            prev_text: None,
            action_id: None,
            action: None,
            action_before: Some(json!({"claim_type": "statement"})),
            action_after: reason.map(|r| json!({"reason_code": r})),
        }
    }

    #[test]
    fn click_mapping() {
        let (d, _, l) = claim_labels(&reviewed("approved", None, false)).unwrap();
        assert_eq!(d, "approved");
        assert_eq!(l["s4"]["label"], "yes");
        assert_eq!(l["s5"]["label"], "entailment");
        assert_eq!(l["corrected_from"], "statement");

        let (_, r, l) = claim_labels(&reviewed("rejected", Some("wrong_subject"), false)).unwrap();
        assert_eq!(r.as_deref(), Some("wrong_subject"));
        assert_eq!(l["s4"]["label"], "no");
        assert_eq!(l["s5"]["use"], false);

        let (_, _, l) = claim_labels(&reviewed("rejected", Some("not_supported"), false)).unwrap();
        assert_eq!(l["s5"]["label"], "neutral");
        assert_eq!(l["s4"]["use"], false);

        let (_, _, l) =
            claim_labels(&reviewed("rejected", Some("satire_or_fiction"), false)).unwrap();
        assert_eq!(l["s3"]["claim_type"], "none");

        assert!(claim_labels(&reviewed("rejected", Some("duplicate"), false)).is_none());
        assert!(claim_labels(&reviewed("pending", None, false)).is_none());
        assert_eq!(
            claim_labels(&reviewed("pending", None, true)).unwrap().0,
            "manual"
        );
    }

    #[test]
    fn split_choice_is_stable_and_balances_serious() {
        let none = SeriousCounts::default();
        let a = choose_split("g-1", 7, false, none);
        assert_eq!(a, choose_split("g-1", 7, false, none));
        let mut seen = std::collections::HashSet::new();
        for i in 0..200 {
            seen.insert(choose_split(&format!("g-{i}"), 7, false, none));
        }
        assert_eq!(seen.len(), 3);
        // Ten serious bands, none in test: the next serious band goes to test.
        let counts = SeriousCounts {
            train: 8,
            val: 2,
            test: 0,
        };
        assert_eq!(choose_split("g-1", 7, true, counts), "test");
    }

    #[test]
    fn agreement_with_teacher() {
        let (_, _, labels) =
            claim_labels(&reviewed("rejected", Some("wrong_subject"), false)).unwrap();
        let located = json!({
            "s2": {"complete": true},
            "claims": [{
                "quote": {"start": 0, "end": 30},
                "use": {"s2": true, "s3": true, "s4": true, "s5": true},
                "s3": {"claim_type": "festival"},
                "s4": {"label": "yes"},
                "s5": {"label": "entailment"},
            }],
        });
        let got = teacher_agreement(&labels, &located);
        assert!(got.contains(&("s3", true)));
        assert!(got.contains(&("s4", false)));
        assert!(!got.iter().any(|(s, _)| *s == "s5"));
        // The teacher marked nothing in a chunk it read completely.
        let missed = teacher_agreement(&labels, &json!({"s2": {"complete": true}, "claims": []}));
        assert_eq!(missed, vec![("s2", false)]);
    }
}
