//! `eval import-reference`, `eval er` and `eval export-schema`.
//!
//! * `import-reference` checks a snapshot against the connected database and
//!   reports; it writes nothing (the `ref_band` / `ref_example` rows are
//!   written by the review tools, and no repo function imports a snapshot).
//! * `er` scores the reference pairs with the resolver's own scoring
//!   functions. It merges nothing and stores no candidate. Pairs are scored
//!   directly: blocking and the ID-assertion pass of `er.resolve` do not run,
//!   so a pair the blocker would never propose still gets a decision here.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use bb_analysis::features;
use bb_db::repo::er as er_repo;
use bb_db::repo::eval as eval_repo;
use bb_db::Env;
use bb_pipeline::er::score::{self, Decision};
use bb_pipeline::er::side_of;
use serde_json::{json, Value};
use uuid::Uuid;

use super::reference::{self, Snapshot};
use super::{
    absolute, config_hash, emit, eval_root, git_commit, wall_now, write_json, write_jsonl,
};
use crate::cmd::Ctx;

/// Most problems listed in the `import-reference` report.
const MAX_PROBLEMS: usize = 200;

/// Rows of `er.jsonl` for the pairs of a snapshot, and the number of pairs
/// left out because an entity is not in this database.
pub async fn er_rows(env: &Env, snapshot: &Snapshot) -> anyhow::Result<(Vec<Value>, usize)> {
    let cfg = &env.cfg.pipeline.er;
    let mut conn = bb_db::acquire(&env.pool).await?;
    let mut rows = Vec::with_capacity(snapshot.pairs.len());
    let mut unresolved = 0usize;
    for pair in &snapshot.pairs {
        let a = reference::resolve_external(&mut conn, &pair.a.0, &pair.a.1).await?;
        let b = reference::resolve_external(&mut conn, &pair.b.0, &pair.b.1).await?;
        let (Some(a), Some(b)) = (a, b) else {
            unresolved += 1;
            continue;
        };
        if a == b {
            // Both external IDs already belong to one entity: the resolver
            // (or a person) merged them before this run.
            let log = er_repo::merge_log_for_entity(&mut conn, a, 200).await?;
            let merges: Vec<_> = log
                .iter()
                .filter(|l| l.op == "merge" && l.undone_at.is_none() && l.survivor_id == a.0)
                .collect();
            let actors: Vec<&str> = merges.iter().map(|l| l.actor.as_str()).collect();
            // Which of the survivor's merges joined these two IDs is not
            // recorded per external ID; `auto` is claimed only when every
            // merge into the survivor was automatic.
            let auto = !actors.is_empty() && actors.iter().all(|x| *x == er_repo::SYSTEM_ACTOR);
            rows.push(json!({
                "pair_id": pair.pair_id,
                "decision": "same",
                "score": Value::Null,
                "auto": auto,
                "already_merged": true,
                "merge_actors": actors,
                "entity_a": a.0,
                "entity_b": b.0,
            }));
            continue;
        }
        let (Some(pa), Some(pb)) = (
            er_repo::load_profile(&mut conn, a).await?,
            er_repo::load_profile(&mut conn, b).await?,
        ) else {
            unresolved += 1;
            continue;
        };
        let (sa, sb) = (side_of(&pa), side_of(&pb));
        let name = score::name_match(&sa, &sb);
        let row = match name.norm() {
            // As the resolver: a pair without any name match is not scored.
            None => json!({
                "pair_id": pair.pair_id,
                "decision": "different",
                "score": Value::Null,
                "auto": false,
                "name_match": false,
                "entity_a": a.0,
                "entity_b": b.0,
            }),
            Some(norm) => {
                let rarity = er_repo::alias_rarity(&mut conn, pa.entity.kind, norm).await?;
                let cross = er_repo::cross_link(&mut conn, a, b).await?;
                let scored = score::score(&sa, &sb, &name, Some(rarity), cross);
                let (decision, auto) = match score::decide(&scored, &sa, &sb, cfg) {
                    Decision::AutoMerge => ("same", true),
                    Decision::Queue => ("defer", false),
                    Decision::Distinct => ("different", false),
                };
                json!({
                    "pair_id": pair.pair_id,
                    "decision": decision,
                    "score": scored.p,
                    "auto": auto,
                    "name_match": true,
                    "features": scored.to_json(),
                    "entity_a": a.0,
                    "entity_b": b.0,
                })
            }
        };
        rows.push(row);
    }
    Ok((rows, unresolved))
}

/// `eval er`: a run directory with `run.json` and `er.jsonl`.
pub async fn er(reference: &Path, ctx: &Ctx) -> anyhow::Result<()> {
    let snapshot = Snapshot::load(reference)?;
    anyhow::ensure!(
        !snapshot.pairs.is_empty(),
        "snapshot {} has no er_pairs.jsonl rows",
        snapshot.name
    );
    let env = ctx.env().await?;
    let started = wall_now();
    let (rows, unresolved) = er_rows(&env, &snapshot).await?;
    if unresolved > 0 {
        eprintln!("eval er: {unresolved} pair(s) have an entity that is not in this database; they are left out of er.jsonl");
    }

    let run_id = Uuid::now_v7().to_string();
    let dir = eval_root().join("runs").join(&run_id);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    write_jsonl(&dir.join("er.jsonl"), &rows)?;
    let meta = json!({
        "run_id": run_id,
        "started_at": started,
        "finished_at": wall_now(),
        "reference": snapshot.name,
        "split": "all",
        "stages": "er",
        "git_commit": git_commit(),
        "config_hash": config_hash(&env.cfg)?,
        "profile": env.cfg.profile.as_str(),
        "thresholds": {"auto_merge_p": env.cfg.pipeline.er.auto_merge_p, "queue_p": env.cfg.pipeline.er.queue_p},
        "counters": {"pairs": snapshot.pairs.len(), "scored": rows.len(), "unresolved": unresolved},
        "limits": [
            "pairs are scored directly; blocking and the external-ID assertion pass of er.resolve do not run",
            "a pair whose IDs already belong to one entity is reported as same without a score",
        ],
    });
    write_json(&dir.join("run.json"), &meta)?;
    emit(&json!({
        "run_id": run_id,
        "run_dir": absolute(&dir),
        "pairs": snapshot.pairs.len(),
        "scored": rows.len(),
        "unresolved": unresolved,
    }))
}

/// `eval import-reference`: resolves the snapshot against the database and
/// reports what does not line up. Writes nothing.
#[allow(clippy::too_many_lines)]
pub async fn import_reference(reference: &Path, check: bool, ctx: &Ctx) -> anyhow::Result<()> {
    let snapshot = Snapshot::load(reference)?;
    let env = ctx.env().await?;
    let mut conn = bb_db::acquire(&env.pool).await?;
    let mut problems: Vec<Value> = Vec::new();
    let mut n_problems = 0usize;
    let mut problem = |kind: &str, id: &str, detail: String| {
        n_problems += 1;
        if problems.len() < MAX_PROBLEMS {
            problems.push(json!({"kind": kind, "id": id, "detail": detail}));
        }
    };

    // --- Bands ----------------------------------------------------------------
    let (mut bands_resolved, mut bands_unresolved, mut bands_ambiguous) = (0usize, 0usize, 0usize);
    for band in &snapshot.bands {
        let found = reference::resolve_band(&mut conn, band).await?;
        match found.len() {
            0 => {
                bands_unresolved += 1;
                problem(
                    "band.unresolved",
                    &band.ref_id,
                    format!(
                        "none of {} external ID(s) is in entity_external_id",
                        band.ids.len()
                    ),
                );
            }
            1 => bands_resolved += 1,
            n => {
                bands_ambiguous += 1;
                problem(
                    "band.ambiguous",
                    &band.ref_id,
                    format!("its external IDs belong to {n} different entities"),
                );
            }
        }
    }

    // --- Pairs ----------------------------------------------------------------
    let (mut pairs_resolved, mut pairs_unresolved) = (0usize, 0usize);
    for pair in &snapshot.pairs {
        let a = reference::resolve_external(&mut conn, &pair.a.0, &pair.a.1).await?;
        let b = reference::resolve_external(&mut conn, &pair.b.0, &pair.b.1).await?;
        if a.is_some() && b.is_some() {
            pairs_resolved += 1;
        } else {
            pairs_unresolved += 1;
            let side = match (a.is_some(), b.is_some()) {
                (false, false) => "a and b",
                (false, true) => "a",
                _ => "b",
            };
            problem(
                "pair.unresolved",
                &pair.pair_id,
                format!("side {side} is not in entity_external_id"),
            );
        }
    }

    // --- Claim items ------------------------------------------------------------
    let (
        mut claims_ok,
        mut claims_bad_key,
        mut claims_no_chunk,
        mut claims_bad_offsets,
        mut claims_quote_differs,
    ) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut claims_checked = 0usize;
    for item in snapshot.claims.iter().filter(|c| c.live) {
        claims_checked += 1;
        let Some((hash, seq)) = reference::split_chunk_key(&item.chunk_key) else {
            claims_bad_key += 1;
            problem(
                "claim.chunk_key",
                &item.ref_claim_id,
                format!("{:?} is not <content_hash>:<seq>", item.chunk_key),
            );
            continue;
        };
        let Some(chunk) = eval_repo::chunk_by_key(&mut conn, hash, seq).await? else {
            claims_no_chunk += 1;
            problem(
                "claim.chunk_missing",
                &item.ref_claim_id,
                format!("no chunk with key {}", item.chunk_key),
            );
            continue;
        };
        let Some(slice) = chunk.text.get(item.quote_start..item.quote_end) else {
            claims_bad_offsets += 1;
            problem(
                "claim.offsets",
                &item.ref_claim_id,
                format!(
                    "{}..{} is not a slice of the stored chunk ({} bytes)",
                    item.quote_start,
                    item.quote_end,
                    chunk.text.len()
                ),
            );
            continue;
        };
        match &item.quote {
            Some(quote) if quote != slice => {
                claims_quote_differs += 1;
                problem(
                    "claim.quote",
                    &item.ref_claim_id,
                    "the quote differs from the stored chunk at its offsets".to_owned(),
                );
            }
            _ => claims_ok += 1,
        }
    }

    let ok = n_problems == 0;
    let report = json!({
        "reference": snapshot.name,
        "ok": ok,
        "imported": false,
        "bands": {
            "n": snapshot.bands.len(),
            "resolved": bands_resolved,
            "unresolved": bands_unresolved,
            "ambiguous": bands_ambiguous,
        },
        "pairs": {"n": snapshot.pairs.len(), "resolved": pairs_resolved, "unresolved": pairs_unresolved},
        "claims": {
            "n": claims_checked,
            "ok": claims_ok,
            "bad_chunk_key": claims_bad_key,
            "chunk_missing": claims_no_chunk,
            "bad_offsets": claims_bad_offsets,
            "quote_differs": claims_quote_differs,
        },
        "n_problems": n_problems,
        "problems": problems,
    });
    emit(&report)?;
    anyhow::ensure!(
        !check || ok,
        "import-reference --check: {n_problems} problem(s) in snapshot {}",
        snapshot.name
    );
    Ok(())
}

/// `eval export-schema`: the scorer's feature names, in vector order.
pub fn export_schema(out: Option<PathBuf>) -> anyhow::Result<()> {
    let path = out.unwrap_or_else(|| eval_root().join("features.schema.json"));
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let names = features::schema();
    write_json(
        &path,
        &json!({"feature_schema_version": features::FEATURE_SCHEMA_VERSION, "features": names}),
    )?;
    emit(&json!({
        "path": absolute(&path),
        "feature_schema_version": features::FEATURE_SCHEMA_VERSION,
        "n_features": names.len(),
    }))
}
