//! Scoring and the assessment lifecycle
//! (`docs/04-analysis-engine/assessment-lifecycle.md`).
//!
//! `assessment.score` computes features, runs the rules and writes a
//! `draft`; `assessment.publish_or_queue` publishes it or moves it to
//! `in_review`, by tier and review mode. Both are idempotent: an unchanged
//! fingerprint writes nothing new, and a draft that is no longer a draft is
//! left alone.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bb_core::config::Config;
use bb_core::enums::{AssessmentStatus, ChangeCause, ClaimRole, EntityKind, ReviewMode};
use bb_core::ids::{AssessmentId, ClaimId, EntityId, RunId};
use bb_core::jobs::{
    kind, priority, AnalysisRun, AnalysisTrigger, AssessmentPublishOrQueue, AssessmentScore,
    JobOutcome, MaintPayload,
};
use bb_core::time::rfc3339;
use bb_core::version::{summary_template_stamp, RULESET_VERSION, SCORER_RULES_ONLY};
use bb_core::{Result, Tier};
use bb_db::queue::{self, EnqueueOpts, HandlerRegistry, JobCtx, JobHandler, Periodic};
use bb_db::repo::assessment::{self as repo, CitedClaim, NewAssessment};
use bb_db::repo::{audit, entity as entity_repo, graph as graph_repo, settings};
use bb_db::Env;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::features::{self, ScoreContext, FEATURE_SCHEMA_VERSION};
use crate::graph;
use crate::rules::{self, Ruleset};
use crate::scorer::{self, AssetsCache};
use crate::summary::{self, SummaryInput, Templates};
use crate::temporal::{self, TemporalInput};

/// Platforms the project does not read; shown in the coverage note.
const SOURCES_NOT_CHECKED: [&str; 3] = ["x", "instagram", "facebook"];
/// Priority of the full analysis run requested when a member's organisation
/// link to a flagged entity first appears.
const MEMBER_ORG_RUN_PRIORITY: i16 = 70;
/// Days after which a T1/T3/T4 entity is re-analysed.
const REFRESH_SERIOUS_DAYS: i32 = 7;
/// Days after which any other entity is re-analysed.
const REFRESH_OTHER_DAYS: i32 = 30;

/// What the scoring handlers share.
#[derive(Debug, Clone)]
pub struct ScoreDeps {
    /// Hard-rule thresholds.
    pub ruleset: Arc<Ruleset>,
    /// Summary templates.
    pub templates: Arc<Templates>,
    /// Scorer feature spec and calibration.
    pub scorer_assets: AssetsCache,
}

impl ScoreDeps {
    /// Loads the ruleset and templates named in `[analysis]` and checks the
    /// templates against the wording contract.
    pub fn load(env: &Env) -> Result<Self> {
        let dir = Env::config_dir();
        let ruleset = Ruleset::load(&dir, &env.cfg.analysis.rules_file)?;
        let templates = Templates::load(&dir, &env.cfg.analysis.summary_templates_file)?;
        templates.check(&env.wording)?;
        Ok(Self {
            ruleset: Arc::new(ruleset),
            templates: Arc::new(templates),
            scorer_assets: AssetsCache::new(),
        })
    }
}

/// Result of one scoring pass.
#[derive(Debug, Clone, Serialize)]
pub struct ScoreSummary {
    /// The (resolved) entity.
    pub entity_id: EntityId,
    /// Tier the rules decided.
    pub tier: i16,
    /// The scorer's proposal.
    pub model_tier: i16,
    /// Confidence.
    pub confidence: f32,
    /// `rules-only` or the scorer version.
    pub scorer_version: String,
    /// Fingerprint of the result.
    pub fingerprint: String,
    /// `draft` (a new draft was written) or `unchanged`.
    pub outcome: &'static str,
    /// The draft written, or the row the result matches.
    pub assessment_id: Option<AssessmentId>,
    /// HR-99 reasons.
    pub review_reasons: Vec<String>,
}

fn to_u32(n: i64) -> u32 {
    u32::try_from(n.max(0)).unwrap_or(u32::MAX)
}

/// The fingerprint: tier, cited claims, association list, versions, and the
/// temporal flags. Coverage and counts are left out on purpose.
#[must_use]
pub fn fingerprint(
    tier: Tier,
    cited: &[(ClaimId, ClaimRole)],
    assoc: &graph::Association,
    versions: &[&str],
    dormant: bool,
    trajectory: &str,
) -> String {
    let mut claims: Vec<String> = cited
        .iter()
        .map(|(id, role)| format!("{id}:{}", role.as_str()))
        .collect();
    claims.sort();
    let mut links: Vec<String> = assoc
        .contributions
        .iter()
        .map(|c| format!("{}:{}:{:.2}", c.neighbour, c.relation, c.contribution))
        .collect();
    links.sort();
    let canonical = format!(
        "tier={}\nclaims={}\nassoc={}\nversions={}\ndormant={dormant}\ntrajectory={trajectory}",
        tier.value(),
        claims.join(","),
        links.join(","),
        versions.join("|"),
    );
    format!(
        "sha256:{}",
        hex::encode(Sha256::digest(canonical.as_bytes()))
    )
}

/// Scores one entity now, exactly as the `assessment.score` handler does.
/// For `bb-cli rescore`.
pub async fn score_once(env: &Env, entity_id: EntityId) -> Result<ScoreSummary> {
    let deps = ScoreDeps::load(env)?;
    score_entity(env, &deps, entity_id, None, Some("cli"), priority::DEFAULT).await
}

#[allow(clippy::too_many_lines)]
async fn score_entity(
    env: &Env,
    deps: &ScoreDeps,
    entity_id: EntityId,
    run_id: Option<RunId>,
    reason: Option<&str>,
    follow_up_priority: i16,
) -> Result<ScoreSummary> {
    let started = std::time::Instant::now();
    let rs = &deps.ruleset;
    let now = env.clock.now();
    let as_of = now.date();
    let since = now - time::Duration::days(730);

    let mut conn = bb_db::acquire(&env.pool).await?;
    let entity_id = entity_repo::resolve(&mut conn, entity_id).await?;
    let entity = entity_repo::require(&mut conn, entity_id).await?;
    let claims = repo::usable_claims(&mut conn, entity_id).await?;
    let sc = repo::scoring_context(&mut conn, entity_id, since).await?;
    let published = repo::published_for(&mut conn, entity_id).await?;
    let graph_input = graph::load(&mut conn, entity_id, &rs.graph).await?;
    let members = graph_repo::members_of(&mut conn, entity_id).await?;
    let releases = graph_repo::releases_since(&mut conn, entity_id, since.date()).await?;
    let dependents = graph_repo::dependent_bands(&mut conn, entity_id).await?;
    drop(conn);

    let assoc = graph::compute(&graph_input, &rs.graph, as_of, env.cfg.analysis.graph.cap);
    let documents_total: i64 = sc.sources.iter().map(|s| s.documents).sum();
    let ctx = ScoreContext {
        as_of,
        entity_kind: entity.kind,
        begin_year: entity.begin_year.map(i32::from),
        end_year: entity.end_year.map(i32::from),
        n_same_name: to_u32(sc.same_name_entities),
        n_docs_checked: to_u32(documents_total),
        n_connectors_checked: to_u32(sc.connectors_checked),
        has_profile_doc: sc.has_profile_doc,
        short_circuit: sc.latest_run.as_ref().is_some_and(|r| r.short_circuit),
        n_rejected_by_reviewer: to_u32(sc.rejected_by_reviewer),
        n_verified_total: to_u32(sc.verified_total),
        n_not_supported: to_u32(sc.not_supported),
        wrong_subject_latest_run: sc
            .latest_run
            .as_ref()
            .map_or(0, |r| to_u32(r.wrong_subject)),
        injection_suspect: sc.latest_run.as_ref().is_some_and(|r| r.injection_suspect),
        prior_override: published
            .as_ref()
            .is_some_and(|p| p.override_tier.is_some()),
        lastfm_tag_weight: sc.lastfm_tag_weight,
    };
    let feats = features::build(&claims, &assoc, &ctx, &rs.qualifying);
    let model = scorer::propose(env, &deps.scorer_assets, &feats, &rs.model).await;
    let outcome = rules::evaluate(&claims, &assoc, &ctx, model.as_ref(), rs);
    for rule in &outcome.fired {
        metrics::counter!("bb_score_rule_fired_total", "rule" => *rule).increment(1);
    }
    if model.is_some()
        && outcome
            .review_reasons
            .iter()
            .any(|r| r == "model_below_rules" || r == "model_above_rules")
    {
        metrics::counter!("bb_score_model_rule_disagreement_total").increment(1);
    }

    let decisive = outcome.cited_with(ClaimRole::Decisive);
    let temporal_block = temporal::compute(&TemporalInput {
        claims: &claims,
        decisive: &decisive,
        tier: outcome.tier,
        disavowal: outcome.disavowal,
        direct_evidence: outcome.tier != Tier::T0 && !outcome.assoc_only,
        members: &members,
        docs_last_24m: sc.docs_recent,
        releases_last_24m: releases,
        as_of,
        dormancy_years: env.cfg.rules.temporal.dormancy_years,
    });
    let mut reasons = outcome.review_reasons.clone();
    if temporal_block.dormant {
        reasons.push("dormant_ties".to_owned());
    }

    let summary_input = SummaryInput {
        entity_name: &entity.canonical_name,
        entity_kind: entity.kind,
        claims: &claims,
        outcome: &outcome,
        assoc: &assoc,
        temporal: &temporal_block,
    };
    let composed = summary::compose(&summary_input, &deps.templates, &env.wording);
    if composed.summary.is_none() {
        tracing::warn!(entity_id = %entity_id, problems = ?composed.problems, "summary rejected by the validator");
        reasons.push("summary_validator_failed".to_owned());
    }
    reasons.sort();
    reasons.dedup();
    let public_basis = summary::public_basis(&summary_input, &deps.templates);

    let scorer_version = model
        .as_ref()
        .map_or_else(|| SCORER_RULES_ONLY.to_owned(), |m| m.version.clone());
    let ruleset_version = RULESET_VERSION.to_string();
    let wording_version = env.wording.wording_version.to_string();
    let summary_version = summary_template_stamp(deps.templates.template_version);
    let fp = fingerprint(
        outcome.tier,
        &outcome.cited,
        &assoc,
        &[
            ruleset_version.as_str(),
            scorer_version.as_str(),
            wording_version.as_str(),
            summary_version.as_str(),
        ],
        temporal_block.dormant,
        temporal_block.trajectory,
    );

    let run_trigger = sc.latest_run.as_ref().map(|r| r.trigger.clone());
    let rule_trace = json!({
        "ruleset_version": RULESET_VERSION,
        "scorer_version": scorer_version,
        "feature_schema_version": FEATURE_SCHEMA_VERSION,
        "as_of": as_of.to_string(),
        "rules": outcome.trace,
        "review_reasons": reasons,
        "association": assoc.trace(),
        "temporal": temporal_block.public_json(),
        "temporal_internal": temporal_block.internal_json(),
        "public_basis": public_basis,
        "confidence_terms": outcome.confidence_terms,
        "fingerprint": fp,
        "n_dependent_bands": dependents,
        "trigger_reason": reason,
        "run_trigger": run_trigger,
        "wording_version": env.wording.wording_version,
        "template_version": deps.templates.template_version,
        "summary_problems": composed.problems,
    });
    let coverage = json!({
        "sources_checked": sc.sources.iter().map(|s| json!({
            "source": s.source,
            "documents": s.documents,
            "languages": s.languages,
            "last_fetched_at": s.last_fetched_at.map(rfc3339),
        })).collect::<Vec<_>>(),
        "sources_not_checked": SOURCES_NOT_CHECKED,
        "documents_total": documents_total,
        "analysed_at": rfc3339(now),
        "unused_leads": outcome.leads,
    });

    let follow_up = EnqueueOpts::priority(follow_up_priority);
    let mut tx = bb_db::begin(&env.pool).await?;
    repo::lock_entity(&mut tx, entity_id).await?;
    let published = repo::published_for(&mut tx, entity_id).await?;
    let open = repo::newest_open(&mut tx, entity_id).await?;
    let (result, assessment_id) = if let Some(p) = published
        .as_ref()
        .filter(|p| p.fingerprint() == Some(fp.as_str()))
    {
        repo::supersede_open(
            &mut tx,
            entity_id,
            None,
            &[AssessmentStatus::Draft, AssessmentStatus::InReview],
            now,
        )
        .await?;
        repo::refresh_coverage(&mut tx, p.id, &coverage, now).await?;
        ("unchanged", Some(p.id))
    } else if let Some(o) = open
        .as_ref()
        .filter(|o| o.fingerprint() == Some(fp.as_str()))
    {
        repo::refresh_coverage(&mut tx, o.id, &coverage, now).await?;
        if o.status == AssessmentStatus::Draft {
            queue::enqueue(
                &mut tx,
                &AssessmentPublishOrQueue {
                    v: 1,
                    assessment_id: o.id,
                },
                follow_up.clone(),
            )
            .await?;
        }
        ("unchanged", Some(o.id))
    } else {
        repo::supersede_open(&mut tx, entity_id, None, &[AssessmentStatus::Draft], now).await?;
        let id = AssessmentId::new();
        #[allow(clippy::cast_possible_truncation)]
        let score = model.as_ref().map(|m| m.p as f32);
        let draft = NewAssessment {
            id,
            entity_id,
            run_id: run_id.or_else(|| sc.latest_run.as_ref().map(|r| r.id)),
            tier: outcome.tier,
            model_tier: Some(outcome.model_tier),
            score,
            confidence: outcome.confidence,
            features: feats.to_json(),
            rule_trace,
            summary: composed.summary.clone(),
            coverage,
            ruleset_version,
            scorer_version: scorer_version.clone(),
            summary_version,
            model_versions: sc
                .latest_run
                .as_ref()
                .map_or_else(|| json!({}), |r| r.model_versions.clone()),
            cited: outcome.cited.clone(),
            created_at: now,
        };
        repo::insert_draft(&mut tx, &draft).await?;
        queue::enqueue(
            &mut tx,
            &AssessmentPublishOrQueue {
                v: 1,
                assessment_id: id,
            },
            follow_up.clone(),
        )
        .await?;
        metrics::counter!("bb_assessment_transitions_total", "from" => "none", "to" => "draft")
            .increment(1);
        ("draft", Some(id))
    };

    // A member's link to a flagged organisation is new: look for direct
    // evidence with a full run.
    let had_org_link = published
        .as_ref()
        .and_then(|p| p.features.get("c_member_in_flagged_org"))
        .and_then(Value::as_f64)
        .is_some_and(|v| v > 0.0);
    if feats.get("c_member_in_flagged_org") > 0.0 && !had_org_link && result == "draft" {
        queue::enqueue(
            &mut tx,
            &AnalysisRun::new(entity_id, AnalysisTrigger::CrossReference),
            EnqueueOpts::priority(MEMBER_ORG_RUN_PRIORITY),
        )
        .await?;
    }
    bb_db::commit(tx).await?;

    let mode = if model.is_some() {
        "model"
    } else {
        "rules-only"
    };
    metrics::histogram!("bb_score_duration_seconds", "mode" => mode)
        .record(started.elapsed().as_secs_f64());
    Ok(ScoreSummary {
        entity_id,
        tier: outcome.tier.value(),
        model_tier: outcome.model_tier.value(),
        confidence: outcome.confidence,
        scorer_version,
        fingerprint: fp,
        outcome: result,
        assessment_id,
        review_reasons: reasons,
    })
}

// ---------------------------------------------------------------------------
// publish_or_queue
// ---------------------------------------------------------------------------

/// The published row a draft would replace, as the decision sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OldRow {
    /// Its computed tier.
    pub tier: Tier,
    /// A person reviewed it.
    pub reviewed: bool,
    /// A second person approved it.
    pub second_approved: bool,
    /// It carries a reviewer override.
    pub overridden: bool,
}

/// Inputs of [`decide`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionInput {
    /// Review mode.
    pub mode: ReviewMode,
    /// `review.t4_second_approval`.
    pub t4_second_approval: bool,
    /// A newer row exists for the entity.
    pub has_newer: bool,
    /// The draft has the fingerprint of the published row.
    pub same_as_published: bool,
    /// The entity is a person (never published automatically, G-12).
    pub is_person: bool,
    /// The draft's tier.
    pub tier: Tier,
    /// Review reasons other than `tier_requires_review`.
    pub other_reasons: bool,
    /// The published row has `publish_hold`.
    pub held: bool,
    /// An open dispute exists.
    pub under_dispute: bool,
    /// The published row.
    pub old: Option<OldRow>,
    /// Every decisive claim of the draft is approved.
    pub decisive_all_approved: bool,
    /// The draft's decisive claims include all of the old row's.
    pub decisive_superset: bool,
}

/// What to do with a draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// A newer row exists: mark superseded.
    Supersede,
    /// Nothing changed: delete the draft, refresh the published coverage.
    DropUnchanged,
    /// Move to `in_review`.
    Review(&'static str),
    /// Publish without a reviewer.
    Publish,
    /// Publish, copying the earlier reviewer's approval.
    PublishCarried,
}

/// The lifecycle decision table.
#[must_use]
pub fn decide(i: &DecisionInput) -> Decision {
    if i.has_newer {
        return Decision::Supersede;
    }
    if i.same_as_published {
        return Decision::DropUnchanged;
    }
    if i.is_person {
        return if i.tier != Tier::T0 || i.other_reasons {
            Decision::Review("person_entity")
        } else {
            Decision::Supersede
        };
    }
    if i.held {
        return Decision::Review("publish_hold");
    }
    let carry = i.old.is_some_and(|o| {
        o.tier == i.tier
            && o.reviewed
            && !o.overridden
            && i.decisive_all_approved
            && i.decisive_superset
            && (i.tier != Tier::T4 || !i.t4_second_approval || o.second_approved)
    });
    match i.mode {
        ReviewMode::Before => {
            if i.other_reasons {
                Decision::Review("review_reasons")
            } else if carry {
                Decision::PublishCarried
            } else if i.tier.requires_review() {
                Decision::Review("tier_requires_review")
            } else if i.under_dispute {
                Decision::Review("under_dispute")
            } else {
                Decision::Publish
            }
        }
        ReviewMode::After => {
            if i.old
                .is_some_and(|o| o.overridden || (o.reviewed && o.tier != i.tier))
            {
                Decision::Review("reviewed_row_changed")
            } else if i.under_dispute {
                Decision::Review("under_dispute")
            } else if carry && !i.other_reasons {
                Decision::PublishCarried
            } else {
                Decision::Publish
            }
        }
    }
}

fn decisive_ids(cited: &[CitedClaim]) -> Vec<ClaimId> {
    cited
        .iter()
        .filter(|c| c.role == ClaimRole::Decisive)
        .map(|c| c.claim_id)
        .collect()
}

#[allow(clippy::too_many_lines)]
async fn publish_or_queue(env: &Env, assessment_id: AssessmentId) -> Result<()> {
    let now = env.clock.now();
    let actor = audit::actor::system("lifecycle");
    let mut tx = bb_db::begin(&env.pool).await?;
    let Some(first) = repo::get(&mut tx, assessment_id).await? else {
        return Ok(());
    };
    repo::lock_entity(&mut tx, first.entity_id).await?;
    let Some(draft) = repo::get_for_update(&mut tx, assessment_id).await? else {
        return Ok(());
    };
    if draft.status != AssessmentStatus::Draft {
        return Ok(());
    }
    let entity_id = draft.entity_id;
    let entity = entity_repo::require(&mut tx, entity_id).await?;
    let mode = settings::review_mode(&mut tx).await?;
    let old = repo::published_for(&mut tx, entity_id).await?;
    let new_cited = repo::cited_claims(&mut tx, draft.id).await?;
    let old_cited = match old.as_ref() {
        Some(o) => repo::cited_claims(&mut tx, o.id).await?,
        None => Vec::new(),
    };
    let held = repo::held(&mut tx, entity_id).await?;
    let under_dispute = repo::under_dispute(&mut tx, entity_id).await?;
    let has_newer = repo::has_newer(&mut tx, &draft).await?;

    let reasons = draft.review_reasons();
    let new_decisive = decisive_ids(&new_cited);
    let old_decisive = decisive_ids(&old_cited);
    let input = DecisionInput {
        mode,
        t4_second_approval: env.cfg.review.t4_second_approval,
        has_newer,
        same_as_published: old
            .as_ref()
            .is_some_and(|o| o.fingerprint().is_some() && o.fingerprint() == draft.fingerprint()),
        is_person: entity.kind == EntityKind::Person,
        tier: draft.tier,
        other_reasons: reasons.iter().any(|r| r != "tier_requires_review"),
        held,
        under_dispute,
        old: old.as_ref().map(|o| OldRow {
            tier: o.tier,
            reviewed: o.reviewed_by.is_some(),
            second_approved: o.second_reviewed_by.is_some(),
            overridden: o.override_tier.is_some(),
        }),
        decisive_all_approved: !new_decisive.is_empty()
            && new_cited
                .iter()
                .filter(|c| c.role == ClaimRole::Decisive)
                .all(|c| c.review_status == bb_core::enums::ReviewStatus::Approved),
        decisive_superset: old_decisive.iter().all(|id| new_decisive.contains(id)),
    };
    let (cause, note): (Option<ChangeCause>, Option<String>) = match old.as_ref() {
        Some(o) => temporal::change_cause(o, &old_cited, &draft, &new_cited),
        None => (None, None),
    };

    let decision = decide(&input);
    let to = match decision {
        Decision::Supersede => {
            repo::supersede_draft(&mut tx, draft.id, now).await?;
            "superseded"
        }
        Decision::DropUnchanged => {
            repo::delete_draft(&mut tx, draft.id).await?;
            if let Some(o) = old.as_ref() {
                repo::refresh_coverage(&mut tx, o.id, &draft.coverage, now).await?;
            }
            "deleted"
        }
        Decision::Review(why) => {
            let waiting = repo::in_review_for(&mut tx, entity_id).await?;
            let entered = waiting
                .as_ref()
                .and_then(|w| w.rule_trace.get("queue_entered_at"))
                .and_then(Value::as_str)
                .map_or_else(|| rfc3339(now), str::to_owned);
            repo::supersede_open(
                &mut tx,
                entity_id,
                Some(draft.id),
                &[AssessmentStatus::InReview],
                now,
            )
            .await?;
            let mut all_reasons = reasons.clone();
            if matches!(
                why,
                "publish_hold" | "under_dispute" | "person_entity" | "reviewed_row_changed"
            ) {
                all_reasons.push(why.to_owned());
            }
            all_reasons.sort();
            all_reasons.dedup();
            let patch = json!({
                "queue_entered_at": entered,
                "review_reasons": all_reasons,
                "suggested_change_cause": cause.map(|c| c.as_str()),
                "suggested_change_note": note,
            });
            repo::move_to_review(&mut tx, draft.id, &patch, now).await?;
            audit::append(
                &mut tx,
                &audit::AuditEntry::new(actor.as_str(), "assessment.queue_for_review")
                    .target("assessment", draft.id)
                    .payload(json!({"entity_id": entity_id.to_string(), "tier": draft.tier.value(), "why": why})),
            )
            .await?;
            "in_review"
        }
        Decision::Publish => {
            repo::publish(
                &mut tx,
                draft.id,
                &actor,
                None,
                None,
                cause,
                note.as_deref(),
                now,
            )
            .await?;
            "published"
        }
        Decision::PublishCarried => {
            if let Some((o, reviewer)) = old.as_ref().and_then(|o| o.reviewed_by.map(|r| (o, r))) {
                repo::publish_carried_forward(
                    &mut tx,
                    draft.id,
                    &actor,
                    reviewer,
                    o.second_reviewed_by,
                    o.id,
                    cause,
                    note.as_deref(),
                    now,
                )
                .await?;
                "published"
            } else {
                repo::publish(
                    &mut tx,
                    draft.id,
                    &actor,
                    None,
                    None,
                    cause,
                    note.as_deref(),
                    now,
                )
                .await?;
                "published"
            }
        }
    };
    bb_db::commit(tx).await?;
    metrics::counter!("bb_assessment_transitions_total", "from" => "draft", "to" => to)
        .increment(1);
    Ok(())
}

// ---------------------------------------------------------------------------
// Maintenance
// ---------------------------------------------------------------------------

async fn assessment_audit(env: &Env, limit: i64) -> Result<()> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let sample = repo::audit_sample(&mut conn, limit).await?;
    let mut violations: u64 = 0;
    for s in &sample {
        let mut problems: Vec<String> = match Tier::new(s.tier) {
            Ok(t) => rules::check_trace(t, &s.rule_trace),
            Err(_) => vec![format!("tier {} is out of range", s.tier)],
        };
        if s.tier >= 3 && s.decisive == 0 {
            problems.push("tier 3 or 4 without a decisive claim".to_owned());
        }
        if let Some(text) = s.summary.as_deref() {
            let cited: Vec<String> = s.cited.iter().map(ToString::to_string).collect();
            if summary::markers(text).iter().any(|m| !cited.contains(m)) {
                problems.push("summary cites a claim outside the cited set".to_owned());
            }
            if summary::contains_phrase(&summary::strip_markers(text), "clean") {
                problems.push("summary contains the word \"clean\"".to_owned());
            }
        }
        if !problems.is_empty() {
            violations += 1;
            tracing::error!(assessment_id = %s.id, entity_id = %s.entity_id, ?problems, "published assessment fails the audit");
        }
        if s.unusable > 0 {
            let mut job = AssessmentScore::new(EntityId(s.entity_id));
            job.reason = Some("evidence_removed".to_owned());
            queue::enqueue(
                &mut conn,
                &job,
                EnqueueOpts::priority(priority::NEW_EVIDENCE),
            )
            .await?;
        }
    }
    metrics::counter!("bb_assessment_audit_violations_total").increment(violations);
    let dormant = repo::count_dormant(&mut conn).await?;
    #[allow(clippy::cast_precision_loss)]
    metrics::gauge!("bb_temporal_dormant_entities").set(dormant as f64);
    tracing::info!(
        sampled = sample.len(),
        violations,
        dormant,
        "assessment audit finished"
    );
    Ok(())
}

async fn refresh_plan(env: &Env, limit: i64) -> Result<()> {
    let now = env.clock.now();
    let mut conn = bb_db::acquire(&env.pool).await?;
    let due = repo::refresh_due(
        &mut conn,
        now,
        REFRESH_SERIOUS_DAYS,
        REFRESH_OTHER_DAYS,
        limit,
    )
    .await?;
    for (entity_id, _) in &due {
        queue::enqueue(
            &mut conn,
            &AnalysisRun::new(*entity_id, AnalysisTrigger::Schedule),
            EnqueueOpts::priority(priority::SCHEDULED),
        )
        .await?;
    }
    let backfill = repo::backfill_candidates(&mut conn, limit).await?;
    for (entity_id, demand) in &backfill {
        let p = i16::try_from((*demand).clamp(0, 1000))
            .unwrap_or(0)
            .saturating_add(priority::BACKFILL_MIN);
        queue::enqueue(
            &mut conn,
            &AnalysisRun::new(*entity_id, AnalysisTrigger::Backfill),
            EnqueueOpts::priority(p.clamp(priority::BACKFILL_MIN, priority::BACKFILL_MAX)),
        )
        .await?;
    }
    tracing::info!(
        refresh = due.len(),
        backfill = backfill.len(),
        "refresh plan enqueued"
    );
    Ok(())
}

async fn entity_degree(env: &Env) -> Result<()> {
    let mut tx = bb_db::begin(&env.pool).await?;
    let rows = graph_repo::refresh_entity_degree(&mut tx).await?;
    bb_db::commit(tx).await?;
    tracing::info!(rows, "entity_degree refreshed");
    Ok(())
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

struct ScoreHandler {
    env: Env,
    deps: ScoreDeps,
}

#[async_trait]
impl JobHandler for ScoreHandler {
    type Payload = AssessmentScore;

    async fn handle(&self, ctx: &JobCtx, payload: Self::Payload) -> JobOutcome {
        queue::run_to_outcome(async {
            let s = score_entity(
                &self.env,
                &self.deps,
                payload.entity_id,
                payload.run_id,
                payload.reason.as_deref(),
                ctx.priority,
            )
            .await?;
            tracing::info!(entity_id = %s.entity_id, tier = s.tier, outcome = s.outcome, "entity scored");
            Ok(())
        })
        .await
    }
}

struct PublishOrQueueHandler {
    env: Env,
}

#[async_trait]
impl JobHandler for PublishOrQueueHandler {
    type Payload = AssessmentPublishOrQueue;

    async fn handle(&self, _ctx: &JobCtx, payload: Self::Payload) -> JobOutcome {
        queue::run_to_outcome(publish_or_queue(&self.env, payload.assessment_id)).await
    }
}

#[derive(Clone, Copy)]
enum MaintKind {
    EntityDegree,
    AssessmentAudit,
    RefreshPlan,
}

struct MaintHandler {
    env: Env,
    which: MaintKind,
}

#[async_trait]
impl JobHandler for MaintHandler {
    type Payload = MaintPayload;

    /// Arguments: `limit` (rows to sample or enqueue; default 500).
    async fn handle(&self, _ctx: &JobCtx, payload: Self::Payload) -> JobOutcome {
        let limit = payload.i64_arg("limit").unwrap_or(500).clamp(1, 10_000);
        queue::run_to_outcome(async {
            match self.which {
                MaintKind::EntityDegree => entity_degree(&self.env).await,
                MaintKind::AssessmentAudit => assessment_audit(&self.env, limit).await,
                MaintKind::RefreshPlan => refresh_plan(&self.env, limit).await,
            }
        })
        .await
    }
}

/// Registers `assessment.score`, `assessment.publish_or_queue`,
/// `maint.entity_degree`, `maint.assessment_audit` and `maint.refresh_plan`.
/// Fails when the ruleset or the summary templates do not load.
pub fn register(reg: &mut HandlerRegistry, env: &Env) -> Result<()> {
    let deps = ScoreDeps::load(env)?;
    reg.register(
        kind::ASSESSMENT_SCORE,
        ScoreHandler {
            env: env.clone(),
            deps,
        },
    );
    reg.register(
        kind::ASSESSMENT_PUBLISH_OR_QUEUE,
        PublishOrQueueHandler { env: env.clone() },
    );
    reg.register(
        kind::MAINT_ENTITY_DEGREE,
        MaintHandler {
            env: env.clone(),
            which: MaintKind::EntityDegree,
        },
    );
    reg.register(
        kind::MAINT_ASSESSMENT_AUDIT,
        MaintHandler {
            env: env.clone(),
            which: MaintKind::AssessmentAudit,
        },
    );
    reg.register(
        kind::MAINT_REFRESH_PLAN,
        MaintHandler {
            env: env.clone(),
            which: MaintKind::RefreshPlan,
        },
    );
    Ok(())
}

/// Periodic jobs of the scoring half: all three daily.
#[must_use]
pub fn periodic(_cfg: &Config) -> Vec<Periodic> {
    let day = Duration::from_hours(24);
    vec![
        Periodic::maint(kind::MAINT_ENTITY_DEGREE, day),
        Periodic::maint(kind::MAINT_ASSESSMENT_AUDIT, day),
        Periodic::maint(kind::MAINT_REFRESH_PLAN, day),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> DecisionInput {
        DecisionInput {
            mode: ReviewMode::Before,
            t4_second_approval: false,
            has_newer: false,
            same_as_published: false,
            is_person: false,
            tier: Tier::T2,
            other_reasons: false,
            held: false,
            under_dispute: false,
            old: None,
            decisive_all_approved: false,
            decisive_superset: true,
        }
    }

    fn reviewed(tier: Tier) -> OldRow {
        OldRow {
            tier,
            reviewed: true,
            second_approved: false,
            overridden: false,
        }
    }

    #[test]
    fn before_mode_table() {
        assert_eq!(decide(&base()), Decision::Publish);
        assert_eq!(
            decide(&DecisionInput {
                tier: Tier::T0,
                ..base()
            }),
            Decision::Publish
        );
        for t in [Tier::T1, Tier::T3, Tier::T4] {
            assert_eq!(
                decide(&DecisionInput { tier: t, ..base() }),
                Decision::Review("tier_requires_review")
            );
        }
        assert_eq!(
            decide(&DecisionInput {
                has_newer: true,
                ..base()
            }),
            Decision::Supersede
        );
        assert_eq!(
            decide(&DecisionInput {
                same_as_published: true,
                ..base()
            }),
            Decision::DropUnchanged
        );
        assert_eq!(
            decide(&DecisionInput {
                other_reasons: true,
                ..base()
            }),
            Decision::Review("review_reasons")
        );
        assert_eq!(
            decide(&DecisionInput {
                held: true,
                ..base()
            }),
            Decision::Review("publish_hold")
        );
        assert_eq!(
            decide(&DecisionInput {
                under_dispute: true,
                ..base()
            }),
            Decision::Review("under_dispute")
        );
    }

    #[test]
    fn carry_forward() {
        let i = DecisionInput {
            tier: Tier::T3,
            old: Some(reviewed(Tier::T3)),
            decisive_all_approved: true,
            ..base()
        };
        assert_eq!(decide(&i), Decision::PublishCarried);
        assert_eq!(
            decide(&DecisionInput {
                decisive_superset: false,
                ..i.clone()
            }),
            Decision::Review("tier_requires_review")
        );
        assert_eq!(
            decide(&DecisionInput {
                decisive_all_approved: false,
                ..i.clone()
            }),
            Decision::Review("tier_requires_review")
        );
        assert_eq!(
            decide(&DecisionInput {
                old: Some(reviewed(Tier::T2)),
                ..i.clone()
            }),
            Decision::Review("tier_requires_review")
        );
        let t4 = DecisionInput {
            tier: Tier::T4,
            old: Some(reviewed(Tier::T4)),
            t4_second_approval: true,
            ..i
        };
        assert_eq!(decide(&t4), Decision::Review("tier_requires_review"));
        let mut second = reviewed(Tier::T4);
        second.second_approved = true;
        assert_eq!(
            decide(&DecisionInput {
                old: Some(second),
                ..t4
            }),
            Decision::PublishCarried
        );
    }

    #[test]
    fn persons_are_never_published_automatically() {
        let p = DecisionInput {
            is_person: true,
            ..base()
        };
        assert_eq!(decide(&p), Decision::Review("person_entity"));
        assert_eq!(
            decide(&DecisionInput {
                tier: Tier::T0,
                ..p
            }),
            Decision::Supersede
        );
    }

    #[test]
    fn after_mode() {
        let a = DecisionInput {
            mode: ReviewMode::After,
            tier: Tier::T3,
            ..base()
        };
        assert_eq!(decide(&a), Decision::Publish);
        assert_eq!(
            decide(&DecisionInput {
                old: Some(reviewed(Tier::T2)),
                ..a.clone()
            }),
            Decision::Review("reviewed_row_changed")
        );
        let mut overridden = reviewed(Tier::T3);
        overridden.overridden = true;
        assert_eq!(
            decide(&DecisionInput {
                old: Some(overridden),
                ..a.clone()
            }),
            Decision::Review("reviewed_row_changed")
        );
        assert_eq!(
            decide(&DecisionInput { held: true, ..a }),
            Decision::Review("publish_hold")
        );
    }

    #[test]
    fn fingerprint_is_stable_and_order_free() {
        let a = ClaimId(uuid::Uuid::from_u128(1));
        let b = ClaimId(uuid::Uuid::from_u128(2));
        let assoc = graph::Association::default();
        let v = ["1", "rules-only", "1", "template@1"];
        let one = fingerprint(
            Tier::T3,
            &[(a, ClaimRole::Decisive), (b, ClaimRole::Context)],
            &assoc,
            &v,
            false,
            "active",
        );
        let two = fingerprint(
            Tier::T3,
            &[(b, ClaimRole::Context), (a, ClaimRole::Decisive)],
            &assoc,
            &v,
            false,
            "active",
        );
        assert_eq!(one, two);
        assert!(one.starts_with("sha256:"));
        assert_ne!(
            one,
            fingerprint(
                Tier::T3,
                &[(a, ClaimRole::Decisive)],
                &assoc,
                &v,
                true,
                "dormant"
            )
        );
    }
}
