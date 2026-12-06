//! `eval parity` (gate P4) and `eval churn` (gate P5).
//!
//! * `parity` loads one stage version twice, INT8 on the CPU and FP32 on the
//!   GPU, and counts the items on which both decide the same. Items are the
//!   validation reference examples and the teacher `gate` rows of the
//!   connected database, plus the validation claim items of `--ref`.
//! * `churn` projects the tier of the published bands with a scorer candidate
//!   and writes nothing. For a chain-stage candidate it fails: the chain has
//!   no extraction path that leaves the database untouched.

use std::path::Path;

use anyhow::Context as _;
use bb_analysis::features::{self, ScoreContext};
use bb_analysis::learning::gate::{self, PairItem, Pred, StageSet, TagItem};
use bb_analysis::lifecycle::ScoreDeps;
use bb_analysis::teacher::inputs;
use bb_analysis::{graph, rules, scorer};
use bb_core::enums::{Provider, StageRole};
use bb_core::ids::EntityId;
use bb_core::inference::load::load_chain;
use bb_db::repo::card::load_card;
use bb_db::repo::eval as eval_repo;
use bb_db::repo::{assessment, entity, learning};
use bb_db::Env;
use serde_json::{json, Value};
use time::OffsetDateTime;

use super::emit;
use super::reference::{self, Snapshot};
use super::setup::{self, ModelSet, Plan};
use crate::cmd::Ctx;

/// Reference examples read for parity (as the promotion gate).
const MAX_REF_ROWS: i64 = 5000;
/// Teacher `gate` rows read for parity (as the promotion gate).
const MAX_TEACHER_ROWS: i64 = 4000;
/// Other published bands in the churn sample (as the promotion gate).
const CHURN_RANDOM: i64 = 2000;

fn to_u32(n: i64) -> u32 {
    u32::try_from(n.max(0)).unwrap_or(u32::MAX)
}

/// Adds the validation claim items of a snapshot as items of `role`. Returns
/// `(added, skipped)`; an item is skipped when its band or chunk is not in
/// this database or its offsets do not fit the stored chunk.
async fn add_snapshot_items(
    env: &Env,
    snapshot: &Snapshot,
    role: StageRole,
    set: &mut StageSet,
) -> anyhow::Result<(usize, usize)> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let (mut added, mut skipped) = (0usize, 0usize);
    for band in snapshot
        .bands
        .iter()
        .filter(|b| b.live && b.split.as_deref() == Some("val"))
    {
        let items: Vec<_> = snapshot.claims_of(&band.ref_id).collect();
        if items.is_empty() {
            continue;
        }
        let Some(entity_id) = reference::resolve_band(&mut conn, band)
            .await?
            .first()
            .copied()
        else {
            skipped += items.len();
            continue;
        };
        let card = load_card(&mut conn, entity_id).await?;
        for item in items {
            let Some((hash, seq)) = reference::split_chunk_key(&item.chunk_key) else {
                skipped += 1;
                continue;
            };
            let Some(chunk) = eval_repo::chunk_by_key(&mut conn, hash, seq).await? else {
                skipped += 1;
                continue;
            };
            let (start, end) = (item.quote_start, item.quote_end);
            if chunk.text.get(start..end).is_none() {
                skipped += 1;
                continue;
            }
            let pair = |p: (String, String), gold: &str| PairItem {
                a: p.0,
                b: p.1,
                gold: gold.to_owned(),
                gold2: None,
                click: true,
            };
            let before = set.len();
            match role {
                StageRole::S1 => set
                    .pairs
                    .push(pair(inputs::s1(&card.text, &chunk.text), "relevant")),
                StageRole::S2 => set.tags.push(TagItem {
                    text: chunk.text.clone(),
                    gold: vec![(start, end)],
                    complete: false,
                }),
                StageRole::S3 => {
                    if let Some(claim_type) = &item.claim_type {
                        let mut it =
                            pair(inputs::s3(&card.text, &chunk.text, start, end), claim_type);
                        it.gold2.clone_from(&item.polarity);
                        set.pairs.push(it);
                    }
                }
                StageRole::S4 => {
                    if let Some(subject) = &item.subject {
                        set.pairs.push(pair(
                            inputs::s4(
                                &card.text,
                                chunk.prev_text.as_deref(),
                                &chunk.text,
                                start,
                                end,
                            ),
                            subject,
                        ));
                    }
                }
                StageRole::S5 => {
                    if let (Some(claim_type), Some(polarity), Some(verdict)) =
                        (&item.claim_type, &item.polarity, &item.verdict)
                    {
                        let polarity = inputs::normalise_polarity(claim_type, polarity);
                        set.pairs.push(pair(
                            inputs::s5(&chunk.text, start, end, claim_type, polarity, &card.name),
                            verdict,
                        ));
                    }
                }
                StageRole::S6 | StageRole::Scorer => {}
            }
            if set.len() > before {
                added += 1;
            } else {
                skipped += 1;
            }
        }
    }
    Ok((added, skipped))
}

/// `eval parity`.
pub async fn parity(
    stage: &str,
    version: &str,
    reference: Option<&Path>,
    limit: usize,
    ctx: &Ctx,
) -> anyhow::Result<()> {
    anyhow::ensure!(limit > 0, "--limit must be at least 1");
    let env = ctx.env().await?;
    anyhow::ensure!(
        !env.cfg.chain.fake,
        "[chain] fake = true: the fake stage models have no INT8 and FP32 graphs to compare; set BB_CHAIN__FAKE=false"
    );
    let mv = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        setup::find_version(&mut conn, version, Some(stage)).await?
    };
    let role = mv.role;
    anyhow::ensure!(
        role.as_str() == stage,
        "{} is a {} model, not {stage}",
        mv.version,
        role.as_str()
    );
    anyhow::ensure!(
        matches!(
            role,
            StageRole::S1 | StageRole::S2 | StageRole::S3 | StageRole::S4 | StageRole::S5
        ),
        "parity (P4) applies to s1 … s5; {stage} has no INT8 / FP32 pair of classifier graphs"
    );

    // --- Items ------------------------------------------------------------------
    let mut set = StageSet::default();
    let (n_ref, n_teacher) = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        for item in learning::ref_examples(&mut conn, &["val"], MAX_REF_ROWS).await? {
            gate::add_ref_example(
                &mut set,
                role,
                &item.text,
                &item.example.labels,
                &item.example.inputs,
            );
        }
        let n_ref = set.len();
        for row in learning::teacher_eval_rows(&mut conn, "gate", MAX_TEACHER_ROWS).await? {
            gate::add_teacher_row(&mut set, role, &row.text, &row.located);
        }
        (n_ref, set.len() - n_ref)
    };
    let (n_snapshot, n_snapshot_skipped) = match reference {
        Some(path) => add_snapshot_items(&env, &Snapshot::load(path)?, role, &mut set).await?,
        None => (0, 0),
    };
    set.pairs.truncate(limit);
    set.tags.truncate(limit);
    anyhow::ensure!(
        !set.is_empty(),
        "no {stage} items to compare: this database has no validation reference examples and no teacher gate rows for \
         the stage{}",
        if reference.is_some() { ", and the snapshot's validation claims gave none" } else { " (pass --ref to add snapshot items)" }
    );

    // --- Both graphs ------------------------------------------------------------
    let store = env.buckets.models.as_ref();
    let artefacts = [mv.artefact()];
    let int8 = load_chain(store, &artefacts, Provider::Cpu, &env.cfg.chain).await;
    anyhow::ensure!(
        gate::has_stage(&int8, role),
        "the INT8 graph of {} did not load on the CPU (see the log above)",
        mv.version
    );
    let int8_preds: Vec<Pred> = gate::predict(&int8, role, &set, &env.cfg.chain.thresholds)
        .await
        .context("INT8 predictions")?;
    drop(int8);

    let lock = setup::take_gpu(&env).await?;
    let fp32 = load_chain(store, &artefacts, Provider::Cuda, &env.cfg.chain).await;
    let fp32_preds = if gate::has_stage(&fp32, role) {
        gate::predict(&fp32, role, &set, &env.cfg.chain.thresholds)
            .await
            .context("FP32 predictions")
    } else {
        Err(anyhow::anyhow!(
            "the FP32 graph of {} did not load on the GPU (see the log above)",
            mv.version
        ))
    };
    drop(fp32);
    lock.release().await?;
    let fp32_preds: Vec<Pred> = fp32_preds?;

    anyhow::ensure!(
        int8_preds.len() == fp32_preds.len() && !int8_preds.is_empty(),
        "INT8 gave {} predictions and FP32 {} for {} items",
        int8_preds.len(),
        fp32_preds.len(),
        set.len()
    );
    let n = int8_preds.len();
    let agree = int8_preds
        .iter()
        .zip(fp32_preds.iter())
        .filter(|(a, b)| a.label == b.label && a.label2 == b.label2 && a.spans == b.spans)
        .count();
    // For S2 an item is a chunk and agrees when both span sets are identical.
    let (spans_n, spans_identical) = if role == StageRole::S2 {
        (json!(n), json!(agree))
    } else {
        (Value::Null, Value::Null)
    };
    emit(&json!({
        "stage": stage,
        "version": mv.version,
        "n": n,
        "agree": agree,
        "spans_n": spans_n,
        "spans_identical": spans_identical,
        "items": {
            "ref_examples_val": n_ref,
            "teacher_gate": n_teacher,
            "snapshot_val": n_snapshot,
            "snapshot_skipped": n_snapshot_skipped,
            "limit": limit,
        },
    }))
}

/// The tier scoring would give the entity now, with the scorer installed in
/// `env`. The read path of `assessment.score`, without any write.
async fn projected_tier(
    env: &Env,
    deps: &ScoreDeps,
    entity_id: EntityId,
    now: OffsetDateTime,
) -> anyhow::Result<(i16, bool)> {
    let rs = &deps.ruleset;
    let as_of = now.date();
    let since = now - time::Duration::days(730);

    let mut conn = bb_db::acquire(&env.pool).await?;
    let entity_id = entity::resolve(&mut conn, entity_id).await?;
    let ent = entity::require(&mut conn, entity_id).await?;
    let claims = assessment::usable_claims(&mut conn, entity_id).await?;
    let sc = assessment::scoring_context(&mut conn, entity_id, since).await?;
    let published = assessment::published_for(&mut conn, entity_id).await?;
    let graph_input = graph::load(&mut conn, entity_id, &rs.graph).await?;
    drop(conn);

    let assoc = graph::compute(&graph_input, &rs.graph, as_of, env.cfg.analysis.graph.cap);
    let documents_total: i64 = sc.sources.iter().map(|s| s.documents).sum();
    let overridden = published
        .as_ref()
        .is_some_and(|p| p.override_tier.is_some());
    let ctx = ScoreContext {
        as_of,
        entity_kind: ent.kind,
        begin_year: ent.begin_year.map(i32::from),
        end_year: ent.end_year.map(i32::from),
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
        prior_override: overridden,
        lastfm_tag_weight: sc.lastfm_tag_weight,
    };
    let feats = features::build(&claims, &assoc, &ctx, &rs.qualifying);
    // `propose` falls back to rules-only when the scorer fails; a churn
    // number from a silent fallback would say nothing about the candidate.
    let model = scorer::propose(env, &deps.scorer_assets, &feats, &rs.model)
        .await
        .with_context(|| {
            format!(
                "the candidate scorer gave no output for entity {entity_id} (see the log above)"
            )
        })?;
    let outcome = rules::evaluate(&claims, &assoc, &ctx, Some(&model), rs);
    Ok((outcome.tier.value(), overridden))
}

/// `eval churn`.
pub async fn churn(candidate: &str, ctx: &Ctx) -> anyhow::Result<()> {
    let mv = {
        let env = ctx.env().await?;
        let mut conn = bb_db::acquire(&env.pool).await?;
        setup::find_version(&mut conn, candidate, None).await?
    };
    if mv.role != StageRole::Scorer {
        anyhow::bail!(
            "not implemented: eval churn for a {} candidate ({}): projecting tiers with a swapped chain stage needs an \
             extraction dry run that writes no analysis_run / claim rows; bb-analysis has none (run_once persists), and \
             no learning::gate::TierProjector is registered. Scorer candidates are supported.",
            mv.role.as_str(),
            mv.version
        );
    }

    let now = OffsetDateTime::now_utc();
    let pinned = setup::build(
        ctx,
        &Plan {
            models: ModelSet::Active,
            provider: "cpu-int8",
            candidate: Some(&mv.version),
            clock: now,
            chain: false,
            scorer: true,
        },
    )
    .await?;
    anyhow::ensure!(
        pinned.scorer_version == mv.version,
        "the scorer loaded is {}, not the candidate {}",
        pinned.scorer_version,
        mv.version
    );

    let sample = {
        let mut conn = bb_db::acquire(&pinned.env.pool).await?;
        learning::churn_sample(&mut conn, CHURN_RANDOM, &mv.version).await?
    };
    anyhow::ensure!(
        !sample.is_empty(),
        "this database has no published assessment; there is nothing to project"
    );

    let mut changes: Vec<Value> = Vec::new();
    let mut touching = 0usize;
    for (i, band) in sample.iter().enumerate() {
        let (to, overridden) = projected_tier(&pinned.env, &pinned.deps, band.entity_id, now)
            .await
            .with_context(|| format!("projecting entity {}", band.entity_id))?;
        if to != band.tier {
            if matches!(band.tier, 1 | 3 | 4) || matches!(to, 1 | 3 | 4) {
                touching += 1;
            }
            changes.push(json!({
                "entity_id": band.entity_id.0,
                "from": band.tier,
                "to": to,
                "reviewed": band.reviewed,
                "override": overridden,
            }));
        }
        if (i + 1) % 200 == 0 {
            eprintln!(
                "eval churn: {}/{} bands projected, {} changed",
                i + 1,
                sample.len(),
                changes.len()
            );
        }
    }
    pinned.release().await?;
    emit(&json!({
        "candidate": mv.version,
        "sampled": sample.len(),
        "changed": changes.len(),
        "touching_134": touching,
        "changes": changes,
        "note": "from = published effective tier; to = tier of a dry-run score on the current claims with the candidate \
                 (claims that changed since publication also show up as changes)",
    }))
}
