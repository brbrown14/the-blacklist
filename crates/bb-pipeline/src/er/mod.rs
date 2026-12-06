//! Entity resolution (`docs/03-processing-rag-prep/entity-resolution.md`):
//! the `er.resolve` handler logic and the merge / undo / split entry points
//! used by the admin routes and `bb-cli`.
//!
//! Stage 1 acts on ID assertions that `doc.parse` could not apply (pending
//! `merge_candidate` rows with `features.reason = "id_assertion"`). Stage 2
//! finds candidates of the same kind by name. Stage 3 scores each pair and
//! merges, queues or drops it. Every merge runs in its own transaction and
//! locks both entity rows in ID order (`repo::er::merge_entities_with`).

pub mod score;

use std::collections::HashSet;

use bb_core::enums::{EntityKind, EntityStatus, MergeStatus};
use bb_core::ids::EntityId;
use bb_core::jobs::{kind, priority, queue as queues, ErBatch, ErResolve};
use bb_core::text::match_form;
use bb_core::version::ER_RULESET_VERSION;
use bb_core::{Error, Result};
use bb_db::queue::{self, JobCtx, NewJob};
use bb_db::repo::alias::{self, NewAlias};
use bb_db::repo::er::{
    self as repo, Candidate, ErProfile, MergeOpts, SplitAssignment, SplitResult, UndoReport,
    SYSTEM_ACTOR,
};
use bb_db::{channels, Env};
use serde_json::json;
use uuid::Uuid;

use self::score::{Decision, NameMatch, Side, SideAlias};
use crate::{state, translit};

/// Entities resolved by one batch job before it hands over to a
/// continuation job.
const BATCH_ENTITIES_PER_JOB: usize = 2000;

/// Entities read per page of a batch walk.
const BATCH_PAGE: i64 = 200;

/// What `er.resolve` did for one entity.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct ResolveReport {
    /// The entity resolved.
    pub entity_id: Option<EntityId>,
    /// Transliteration aliases added.
    pub translit_aliases: usize,
    /// Merges by ID assertion.
    pub merged_by_id: usize,
    /// ID assertions that failed a guard (left for review).
    pub id_conflicts: usize,
    /// Candidates scored.
    pub scored: usize,
    /// Automatic merges by score.
    pub merged_by_score: usize,
    /// Pairs put in the review queue.
    pub queued: usize,
    /// The entity itself was merged into another one.
    pub merged_away: bool,
}

/// The scorer's view of an entity profile.
#[must_use]
pub fn side_of(p: &ErProfile) -> Side {
    Side {
        id: p.entity.id.0,
        kind: Some(p.entity.kind),
        country: p.entity.country.clone(),
        begin_year: p.entity.begin_year,
        end_year: p.entity.end_year,
        aliases: p
            .aliases
            .iter()
            .map(|a| SideAlias {
                norm: a.alias_norm.clone(),
                ambiguous: a.ambiguous,
                translit: a.kind == "transliteration",
            })
            .collect(),
        members: p.members.clone(),
        labels: p.labels.clone(),
        releases: p.releases.clone(),
        external_ids: p
            .external_ids
            .iter()
            .map(|x| (x.source.clone(), x.external_id.clone()))
            .collect(),
        protected: p.published_serious || p.approved_claim,
    }
}

/// Adds Latin transliteration aliases for names in other scripts or with
/// diacritics that the matching form does not already cover.
async fn add_translit_aliases(env: &Env, profile: &ErProfile) -> Result<usize> {
    let existing: HashSet<&str> = profile
        .aliases
        .iter()
        .map(|a| a.alias_norm.as_str())
        .collect();
    let mut wanted: Vec<String> = Vec::new();
    for a in profile
        .aliases
        .iter()
        .filter(|a| a.kind != "transliteration")
    {
        if let Some(t) = translit::transliteration(&a.alias) {
            let norm = match_form(&t);
            if !norm.is_empty()
                && !existing.contains(norm.as_str())
                && !wanted.iter().any(|w| match_form(w) == norm)
            {
                wanted.push(t);
            }
        }
    }
    if wanted.is_empty() {
        return Ok(0);
    }
    let mut tx = bb_db::begin(&env.pool).await?;
    for t in &wanted {
        alias::upsert(
            &mut tx,
            &NewAlias {
                entity_id: profile.entity.id,
                alias: t.clone(),
                lang: None,
                kind: "transliteration".to_owned(),
                source: "pipeline".to_owned(),
            },
        )
        .await?;
    }
    bb_db::notify(&mut tx, channels::ALIASES, &profile.entity.id.to_string()).await?;
    bb_db::commit(tx).await?;
    Ok(wanted.len())
}

/// Merges a pair in its own transaction. Returns the survivor, or `None`
/// when the pair could no longer be merged (one side changed meanwhile).
async fn merge_pair(
    env: &Env,
    a: EntityId,
    b: EntityId,
    opts: &MergeOpts,
) -> Result<Option<EntityId>> {
    let mut tx = bb_db::begin(&env.pool).await?;
    let (survivor, merged) = repo::choose_survivor(&mut tx, a, b).await?;
    match repo::merge_entities_with(&mut tx, survivor, merged, SYSTEM_ACTOR, opts).await {
        Ok(_) => {
            bb_db::commit(tx).await?;
            Ok(Some(survivor))
        }
        Err(Error::Conflict(reason) | Error::Invalid(reason) | Error::NotFound(reason)) => {
            bb_db::rollback(tx).await?;
            tracing::debug!(%a, %b, reason, "pair not merged");
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn other_of(c: &Candidate, me: EntityId) -> EntityId {
    if c.a_id == me {
        c.b_id
    } else {
        c.a_id
    }
}

/// Runs entity resolution for one entity.
#[allow(clippy::too_many_lines)]
pub async fn resolve_entity(env: &Env, entity_id: EntityId) -> Result<ResolveReport> {
    let cfg = &env.cfg.pipeline.er;
    let mut report = ResolveReport {
        entity_id: Some(entity_id),
        ..ResolveReport::default()
    };
    let mut conn = bb_db::acquire(&env.pool).await?;
    let Some(mut profile) = repo::load_profile(&mut conn, entity_id).await? else {
        return Ok(report);
    };
    if profile.entity.status != EntityStatus::Active {
        report.merged_away = profile.entity.status == EntityStatus::Merged;
        return Ok(report);
    }

    report.translit_aliases = add_translit_aliases(env, &profile).await?;
    if report.translit_aliases > 0 {
        if let Some(p) = repo::load_profile(&mut conn, entity_id).await? {
            profile = p;
        }
    }
    let me = side_of(&profile);

    // Stage 1: ID assertions waiting for a decision.
    for cand in repo::pending_id_assertions(&mut conn, entity_id).await? {
        let other = other_of(&cand, entity_id);
        let Some(other_profile) = repo::load_profile(&mut conn, other).await? else {
            continue;
        };
        if other_profile.entity.status != EntityStatus::Active {
            continue;
        }
        let them = side_of(&other_profile);
        let asserted_by = cand.features.get("asserted_by").and_then(|v| v.as_str());
        let failed = score::failed_guards(&me, &them, asserted_by);
        if failed.is_empty() {
            let opts = MergeOpts {
                reason: "auto:id".to_owned(),
                score: Some(1.0),
                features: Some(
                    json!({ "reason": "id_assertion", "er_ruleset_version": ER_RULESET_VERSION }),
                ),
            };
            if let Some(survivor) = merge_pair(env, entity_id, other, &opts).await? {
                report.merged_by_id += 1;
                metrics::counter!("bb_er_candidates_total", "outcome" => "auto").increment(1);
                if survivor != entity_id {
                    // The survivor is resolved by the job the merge enqueued.
                    report.merged_away = true;
                    return Ok(report);
                }
                continue;
            }
        }
        report.id_conflicts += 1;
        repo::patch_candidate(
            &mut conn,
            cand.id,
            None,
            &json!({ "id_conflict": true, "failed_guards": failed, "er_checked_version": ER_RULESET_VERSION }),
        )
        .await?;
        metrics::counter!("bb_er_candidates_total", "outcome" => "queue").increment(1);
    }
    if report.merged_by_id > 0 {
        // The entity's rows changed: read them again.
        match repo::load_profile(&mut conn, entity_id).await? {
            Some(p) if p.entity.status == EntityStatus::Active => profile = p,
            _ => {
                report.merged_away = true;
                return Ok(report);
            }
        }
    }
    let me = side_of(&profile);

    // Stage 2: blocking.
    let limit = i64::try_from(cfg.max_candidates.max(1)).unwrap_or(50);
    let blocked: Vec<EntityId> = match profile.entity.kind {
        EntityKind::Person => repo::block_persons_of_same_band(&mut conn, entity_id, 500).await?,
        EntityKind::Release => {
            repo::block_releases_of_same_band(&mut conn, entity_id, 2000).await?
        }
        _ => {
            let mut fuzzy: Vec<String> = Vec::new();
            let mut exact: Vec<String> = Vec::new();
            for a in &me.aliases {
                if a.norm.chars().count() < 3 {
                    exact.push(a.norm.clone());
                } else if !a.translit {
                    fuzzy.push(a.norm.clone());
                }
                let key = translit::fold(&a.norm);
                if !key.is_empty() {
                    exact.push(key);
                }
            }
            fuzzy.sort();
            fuzzy.dedup();
            exact.sort();
            exact.dedup();
            // `SET LOCAL` needs a transaction.
            let mut tx = bb_db::begin(&env.pool).await?;
            let ids = repo::block_candidates(
                &mut tx,
                entity_id,
                profile.entity.kind,
                &fuzzy,
                &exact,
                cfg.trgm_threshold,
                limit,
            )
            .await?;
            bb_db::commit(tx).await?;
            ids
        }
    };
    if blocked.is_empty() {
        return Ok(report);
    }
    let raw_ids: Vec<Uuid> = blocked.iter().map(|e| e.0).collect();
    let decided: HashSet<EntityId> = repo::candidates_with(&mut conn, entity_id, &raw_ids)
        .await?
        .into_iter()
        .filter(|c| match c.status {
            MergeStatus::Merged | MergeStatus::Deferred => true,
            MergeStatus::Distinct => {
                c.features
                    .get("er_ruleset_version")
                    .and_then(serde_json::Value::as_i64)
                    == Some(i64::from(ER_RULESET_VERSION))
            }
            MergeStatus::Pending => {
                c.features
                    .get("id_conflict")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
            }
        })
        .map(|c| other_of(&c, entity_id))
        .collect();

    // Stage 3: score.
    for other in blocked {
        if decided.contains(&other) || other == entity_id {
            continue;
        }
        let Some(other_profile) = repo::load_profile(&mut conn, other).await? else {
            continue;
        };
        if other_profile.entity.status != EntityStatus::Active
            || other_profile.entity.kind != profile.entity.kind
        {
            continue;
        }
        let them = side_of(&other_profile);
        let name = score::name_match(&me, &them);
        let Some(norm) = name.norm() else { continue };
        let rarity = repo::alias_rarity(&mut conn, profile.entity.kind, norm).await?;
        let cross = repo::cross_link(&mut conn, entity_id, other).await?;
        let scored = score::score(&me, &them, &name, Some(rarity), cross);
        report.scored += 1;
        match score::decide(&scored, &me, &them, cfg) {
            Decision::AutoMerge => {
                let opts = MergeOpts {
                    reason: "auto:fuzzy".to_owned(),
                    score: Some(scored.p as f32),
                    features: Some(scored.to_json()),
                };
                if let Some(survivor) = merge_pair(env, entity_id, other, &opts).await? {
                    report.merged_by_score += 1;
                    metrics::counter!("bb_er_candidates_total", "outcome" => "auto").increment(1);
                    // Either way the merged entity's neighbours get their own job; stop here.
                    report.merged_away = survivor != entity_id;
                    return Ok(report);
                }
            }
            Decision::Queue => {
                let mut features = scored.to_json();
                if let (Some(m), NameMatch::Translit { .. }) = (features.as_object_mut(), &name) {
                    m.insert(
                        "note".to_owned(),
                        json!("names match through transliteration only"),
                    );
                }
                if repo::upsert_candidate(&mut conn, entity_id, other, scored.p as f32, &features)
                    .await?
                {
                    report.queued += 1;
                    metrics::counter!("bb_er_candidates_total", "outcome" => "queue").increment(1);
                }
            }
            Decision::Distinct => {
                metrics::counter!("bb_er_candidates_total", "outcome" => "distinct").increment(1);
            }
        }
    }
    Ok(report)
}

/// What a batch `er.resolve` job did.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct BatchReport {
    /// Entities resolved by this job.
    pub entities: usize,
    /// Merges made.
    pub merges: usize,
    /// Pairs queued.
    pub queued: usize,
    /// A continuation job was enqueued.
    pub continued: bool,
}

/// Runs a bulk-import batch: walks the connector's entities in ID order
/// from the checkpoint and hands over to a continuation job after
/// [`BATCH_ENTITIES_PER_JOB`] entities or when the worker shuts down.
pub async fn resolve_batch(env: &Env, ctx: &JobCtx, batch: &ErBatch) -> Result<BatchReport> {
    let mut report = BatchReport::default();
    let mut after: Option<EntityId> = batch
        .checkpoint
        .as_ref()
        .and_then(|c| c.get("after"))
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
        .map(EntityId);
    let mut exhausted = false;
    'walk: while report.entities < BATCH_ENTITIES_PER_JOB {
        let page = {
            let mut conn = bb_db::acquire(&env.pool).await?;
            repo::batch_entities(&mut conn, &batch.connector, after, BATCH_PAGE).await?
        };
        if page.is_empty() {
            exhausted = true;
            break;
        }
        for id in page {
            if ctx.shutting_down() {
                break 'walk;
            }
            let r = resolve_entity(env, id).await?;
            report.entities += 1;
            report.merges += r.merged_by_id + r.merged_by_score;
            report.queued += r.queued + r.id_conflicts;
            after = Some(id);
            if report.entities % 20 == 0 {
                state::heartbeat(env, ctx).await;
            }
        }
    }
    if !exhausted {
        if let Some(a) = after {
            let next = ErResolve {
                v: 1,
                entity_id: None,
                batch: Some(ErBatch {
                    connector: batch.connector.clone(),
                    import_id: batch.import_id.clone(),
                    checkpoint: Some(json!({ "after": a })),
                }),
            };
            let mut conn = bb_db::acquire(&env.pool).await?;
            // The running job holds the batch's own dedup key, so the continuation carries the checkpoint in its key.
            queue::enqueue_raw(
                &mut conn,
                NewJob {
                    queue: queues::CPU.to_owned(),
                    kind: kind::ER_RESOLVE.to_owned(),
                    payload: serde_json::to_value(&next)
                        .map_err(|e| Error::internal(format!("er.resolve payload: {e}")))?,
                    priority: ctx.priority.min(priority::BACKFILL_MAX),
                    run_at: None,
                    dedup_key: Some(format!(
                        "{}:batch:{}:{}:{a}",
                        kind::ER_RESOLVE,
                        batch.connector,
                        batch.import_id
                    )),
                    max_attempts: ctx.max_attempts,
                    trace_parent: ctx.trace_parent.clone(),
                },
            )
            .await?;
            report.continued = true;
        }
    }
    Ok(report)
}

/// Merges `merged` into `survivor` in one transaction (admin routes, CLI).
/// Returns the `entity_merge_log` id.
pub async fn merge(env: &Env, survivor: EntityId, merged: EntityId, actor: &str) -> Result<Uuid> {
    let mut tx = bb_db::begin(&env.pool).await?;
    let id = repo::merge_entities(&mut tx, survivor, merged, actor).await?;
    bb_db::commit(tx).await?;
    Ok(id)
}

/// Reverses a merge in one transaction.
pub async fn undo_merge(env: &Env, merge_log_id: Uuid, actor: &str) -> Result<UndoReport> {
    let mut tx = bb_db::begin(&env.pool).await?;
    let report = repo::undo_merge_report(&mut tx, merge_log_id, actor).await?;
    bb_db::commit(tx).await?;
    Ok(report)
}

/// Splits an entity in one transaction.
pub async fn split(
    env: &Env,
    entity_id: EntityId,
    assignment: &SplitAssignment,
    actor: &str,
) -> Result<SplitResult> {
    let mut tx = bb_db::begin(&env.pool).await?;
    let result = repo::split_entity(&mut tx, entity_id, assignment, actor).await?;
    bb_db::commit(tx).await?;
    Ok(result)
}
