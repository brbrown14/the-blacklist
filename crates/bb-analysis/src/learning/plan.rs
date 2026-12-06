//! The planners: `maint.retrain_plan`, `maint.reextract_plan` and
//! `maint.spot_check_plan`.

use bb_core::enums::StageRole;
use bb_core::ids::{EntityId, SpotCheckId};
use bb_core::jobs::{
    priority, AnalysisRun, AnalysisTrigger, AssessmentScore, MaintPayload, ModelTrain,
};
use bb_core::{Error, Result};
use bb_db::queue::{self, EnqueueOpts, JobCtx};
use bb_db::repo::{audit, learning as repo, models, settings};
use bb_db::Env;
use serde::Serialize;
use serde_json::{json, Value};
use time::{Duration, OffsetDateTime, UtcOffset};

use super::refset;

/// Stages the weekly plan considers, in order.
pub const TRAINED_STAGES: [StageRole; 6] = [
    StageRole::S1,
    StageRole::S2,
    StageRole::S3,
    StageRole::S4,
    StageRole::S5,
    StageRole::Scorer,
];

/// New reviewed bands the scorer needs before it is retrained.
const SCORER_MIN_NEW_BANDS: i64 = 30;
/// Serious bands the train split must hold before a scorer is trained.
const SCORER_MIN_TRAIN_SERIOUS: i64 = 40;
/// Other bands the train split must hold before a scorer is trained.
const SCORER_MIN_TRAIN_OTHER: i64 = 120;
/// Entities enqueued per transaction by the re-extraction plan.
const REEXTRACT_PAGE: i64 = 500;
/// A band is not spot-checked again within this many days.
const SPOT_CHECK_REPEAT_DAYS: i64 = 90;

const KEY_RETRAIN_WEEK: &str = "learning.retrain.last_week";

/// What the weekly retrain plan decided for one stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StagePlan {
    /// The stage.
    pub stage: String,
    /// Teacher labels finished since the last successful training.
    pub new_labels: i64,
    /// Review clicks (or reviewed bands, for the scorer) since then.
    pub new_clicks: i64,
    /// Whether `model.train` was enqueued.
    pub train: bool,
}

/// Result of `maint.retrain_plan`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RetrainReport {
    /// What the reference-set refresh wrote.
    pub refresh: refset::RefreshReport,
    /// Why no planning happened, when it did not.
    pub skipped: Option<String>,
    /// Per-stage decisions.
    pub stages: Vec<StagePlan>,
}

/// Whether a stage has enough new data to retrain. Pure.
#[must_use]
pub fn should_train(new_labels: i64, new_clicks: i64, min_labels: u32, min_clicks: u32) -> bool {
    new_labels >= i64::from(min_labels) || new_clicks >= i64::from(min_clicks)
}

/// ISO week key (`2026-W49`) and weekday (0 = Sunday) of a local time.
#[must_use]
pub fn week_key(local: OffsetDateTime) -> (String, u8) {
    let (year, week, _) = local.date().to_iso_week_date();
    (
        format!("{year}-W{week:02}"),
        local.weekday().number_days_from_sunday(),
    )
}

fn local(now: OffsetDateTime, minutes: i32) -> OffsetDateTime {
    UtcOffset::from_whole_seconds(minutes.saturating_mul(60)).map_or(now, |o| now.to_offset(o))
}

/// Runs `maint.retrain_plan`. Every run refreshes the reference set; the
/// training decision is taken once a week on `[train] weekday`, outside the
/// teacher window. Arguments: `force` (any value) plans now; `stage` limits
/// the plan to one stage and enqueues it whatever the counts say.
pub async fn retrain_plan(
    env: &Env,
    ctx: &JobCtx,
    payload: &MaintPayload,
) -> Result<RetrainReport> {
    let now = ctx.clock.now();
    let cfg = &env.cfg;
    let mut report = RetrainReport {
        refresh: refset::refresh(env, now).await?,
        ..RetrainReport::default()
    };

    let only_stage: Option<StageRole> = match payload.str_arg("stage") {
        Some(s) => Some(s.parse()?),
        None => None,
    };
    let forced = only_stage.is_some() || payload.args.contains_key("force");
    let local_now = local(now, cfg.gpu.schedule.utc_offset_minutes);
    let (week, weekday) = week_key(local_now);
    let mut conn = bb_db::acquire(&env.pool).await?;
    if !forced {
        if weekday != cfg.train.weekday {
            report.skipped = Some("not the training weekday".into());
            return Ok(report);
        }
        let window = bb_core::time::parse_window(&cfg.gpu.schedule.teacher_window)?;
        if bb_core::time::in_window(window, local_now) {
            report.skipped = Some("inside the teacher window".into());
            return Ok(report);
        }
        let last = settings::get_state(&mut conn, KEY_RETRAIN_WEEK).await?;
        if last
            .as_ref()
            .and_then(|v| v.get("week"))
            .and_then(Value::as_str)
            == Some(week.as_str())
        {
            report.skipped = Some("already planned this week".into());
            return Ok(report);
        }
    }

    let mut split_serious = 0i64;
    let mut split_other = 0i64;
    for (split, serious, n) in repo::ref_band_split_counts(&mut conn).await? {
        if split == "train" {
            if serious {
                split_serious = n;
            } else {
                split_other = n;
            }
        }
    }
    for stage in TRAINED_STAGES {
        if only_stage.is_some_and(|s| s != stage) {
            continue;
        }
        let since = repo::last_train_run(&mut conn, stage, "succeeded")
            .await?
            .map(|r| r.requested_at);
        let (new_labels, new_clicks, train) = if stage == StageRole::Scorer {
            let bands = repo::count_ref_bands_since(&mut conn, since).await?;
            let enough =
                split_serious >= SCORER_MIN_TRAIN_SERIOUS && split_other >= SCORER_MIN_TRAIN_OTHER;
            (0, bands, enough && bands >= SCORER_MIN_NEW_BANDS)
        } else {
            // S1 and S2 also learn from chunks in which the teacher found nothing.
            let statuses: &[&str] = if matches!(stage, StageRole::S1 | StageRole::S2) {
                &["kept", "negative"]
            } else {
                &["kept"]
            };
            let labels = repo::count_labels_since(&mut conn, since, statuses).await?;
            let clicks = repo::count_ref_examples_since(&mut conn, since).await?;
            (
                labels,
                clicks,
                should_train(
                    labels,
                    clicks,
                    cfg.train.min_new_teacher_labels,
                    cfg.train.min_new_clicks,
                ),
            )
        };
        report.stages.push(StagePlan {
            stage: stage.as_str().to_owned(),
            new_labels,
            new_clicks,
            train: train || only_stage == Some(stage),
        });
    }
    drop(conn);

    let mut tx = bb_db::begin(&env.pool).await?;
    for plan in report.stages.iter().filter(|p| p.train) {
        let stage: StageRole = plan.stage.parse()?;
        queue::enqueue(&mut tx, &ModelTrain { v: 1, stage }, EnqueueOpts::default()).await?;
    }
    if !forced {
        settings::set_state(
            &mut tx,
            KEY_RETRAIN_WEEK,
            &json!({"week": week, "stages": report.stages}),
        )
        .await?;
    }
    bb_db::commit(tx).await?;
    tracing::info!(week = %week, planned = report.stages.iter().filter(|p| p.train).count(), "retrain plan");
    Ok(report)
}

/// Result of `maint.reextract_plan`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ReextractReport {
    /// `(stage, version, entities enqueued)` for every stage that had work.
    pub planned: Vec<(String, String, u64)>,
}

fn state_key(stage: StageRole) -> String {
    format!("learning.reextract.{stage}")
}

/// Runs `maint.reextract_plan`: for every stage whose active version has not
/// been planned yet, enqueues `analysis.run` (trigger `version_change`,
/// priority 15) for every entity with an S1-positive chunk or a claim; for a
/// new scorer, `assessment.score` for every entity with a live assessment.
/// Progress is stored per stage, so an interrupted plan resumes where it
/// stopped and a finished one is not repeated.
pub async fn reextract_plan(
    env: &Env,
    ctx: &JobCtx,
    _payload: &MaintPayload,
) -> Result<ReextractReport> {
    let mut report = ReextractReport::default();
    let theta1 = crate::teacher::sample::theta1(env);
    for stage in StageRole::ALL.iter().copied() {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let Some(active) = models::active_for(&mut conn, stage).await? else {
            continue;
        };
        let key = state_key(stage);
        let state = settings::get_state(&mut conn, &key)
            .await?
            .unwrap_or_else(|| json!({}));
        let same_version =
            state.get("version").and_then(Value::as_str) == Some(active.version.as_str());
        if same_version && state.get("done").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if state.get("version").is_none() && active.promoted_at.is_none() {
            // A model activated by hand before this plan ever ran (bootstrap):
            // nothing was extracted with an older version of this stage.
            settings::set_state(
                &mut conn,
                &key,
                &json!({"version": active.version, "done": true}),
            )
            .await?;
            continue;
        }
        let mut cursor: Option<EntityId> = if same_version {
            state
                .get("after")
                .and_then(Value::as_str)
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
                .map(EntityId)
        } else {
            None
        };
        drop(conn);
        let mut enqueued = 0u64;
        loop {
            if ctx.shutting_down() {
                return Err(Error::upstream(
                    "worker",
                    "shutting down during re-extraction planning",
                ));
            }
            let mut tx = bb_db::begin(&env.pool).await?;
            let page = if stage == StageRole::Scorer {
                repo::entities_for_rescore(&mut tx, cursor, REEXTRACT_PAGE).await?
            } else {
                repo::entities_for_reextract(&mut tx, cursor, theta1, REEXTRACT_PAGE).await?
            };
            for entity_id in &page {
                if stage == StageRole::Scorer {
                    let mut job = AssessmentScore::new(*entity_id);
                    job.reason = Some("version_change".into());
                    queue::enqueue(
                        &mut tx,
                        &job,
                        EnqueueOpts::priority(priority::VERSION_CHANGE),
                    )
                    .await?;
                } else {
                    let job = AnalysisRun::new(*entity_id, AnalysisTrigger::VersionChange);
                    queue::enqueue(
                        &mut tx,
                        &job,
                        EnqueueOpts::priority(priority::VERSION_CHANGE),
                    )
                    .await?;
                }
            }
            enqueued += u64::try_from(page.len()).unwrap_or(0);
            let done = i64::try_from(page.len()).unwrap_or(0) < REEXTRACT_PAGE;
            if let Some(last) = page.last() {
                cursor = Some(*last);
            }
            settings::set_state(
                &mut tx,
                &key,
                &json!({"version": active.version, "after": cursor.map(|c| c.0.to_string()), "done": done}),
            )
            .await?;
            bb_db::commit(tx).await?;
            if done {
                break;
            }
        }
        metrics::counter!("bb_reextract_planned_total", "stage" => stage.as_str())
            .increment(enqueued);
        tracing::info!(stage = %stage, version = %active.version, enqueued, "re-extraction planned");
        report
            .planned
            .push((stage.as_str().to_owned(), active.version, enqueued));
    }
    Ok(report)
}

/// Result of `maint.spot_check_plan`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SpotCheckReport {
    /// Unanswered items expired.
    pub expired: usize,
    /// Items issued per stream.
    pub issued: Vec<(String, usize)>,
}

/// Items still to issue for a stream this week. Pure.
#[must_use]
pub fn remaining(quota: u32, issued_this_week: i64) -> i64 {
    (i64::from(quota) - issued_this_week).max(0)
}

/// Runs `maint.spot_check_plan`: expires unanswered items older than
/// `[review.spot_checks] expire_days`, then issues each stream's weekly quota
/// minus what was issued in the last seven days.
pub async fn spot_check_plan(
    env: &Env,
    ctx: &JobCtx,
    _payload: &MaintPayload,
) -> Result<SpotCheckReport> {
    let now = ctx.clock.now();
    let cfg = &env.cfg.review.spot_checks;
    let mut report = SpotCheckReport::default();
    let seed = format!("{}:{}", env.cfg.train.seed, now.date());
    let not_since = now - Duration::days(SPOT_CHECK_REPEAT_DAYS);

    let mut tx = bb_db::begin(&env.pool).await?;
    let expired =
        repo::expire_spot_checks(&mut tx, now - Duration::days(i64::from(cfg.expire_days))).await?;
    if !expired.is_empty() {
        let ids: Vec<String> = expired.iter().map(ToString::to_string).collect();
        let entry =
            audit::AuditEntry::new(audit::actor::system("spot_check_plan"), "spot_check.expire")
                .payload(json!({"count": ids.len(), "ids": ids}));
        audit::append(&mut tx, &entry).await?;
    }
    report.expired = expired.len();

    let issued: std::collections::HashMap<String, i64> =
        repo::spot_checks_issued_since(&mut tx, now - Duration::days(7))
            .await?
            .into_iter()
            .collect();
    let have = |stream: &str| issued.get(stream).copied().unwrap_or(0);

    for (stream, tier, quota) in [("random_t0", 0i16, cfg.t0), ("random_t2", 2i16, cfg.t2)] {
        let want = remaining(quota, have(stream));
        let picked = if want > 0 {
            repo::pick_spot_check_tier(&mut tx, tier, &seed, not_since, want).await?
        } else {
            Vec::new()
        };
        for e in &picked {
            repo::insert_spot_check(&mut tx, SpotCheckId::new(), stream, Some(*e), None, now)
                .await?;
        }
        report.issued.push((stream.to_owned(), picked.len()));
    }
    let want = remaining(cfg.hard_negative, have("hard_negative"));
    let picked = if want > 0 {
        repo::pick_spot_check_hard_negative(&mut tx, &seed, not_since, want).await?
    } else {
        Vec::new()
    };
    for e in &picked {
        repo::insert_spot_check(
            &mut tx,
            SpotCheckId::new(),
            "hard_negative",
            Some(*e),
            None,
            now,
        )
        .await?;
    }
    report
        .issued
        .push(("hard_negative".to_owned(), picked.len()));

    // Teacher-vs-student disagreements found by the drift report.
    let want = remaining(cfg.disagreement, have("teacher_disagreement"));
    let candidates = super::drift::stored_disagreements(&mut tx).await?;
    let picked = if want > 0 {
        repo::teacher_rows_without_spot_check(&mut tx, &candidates, want).await?
    } else {
        Vec::new()
    };
    for t in &picked {
        repo::insert_spot_check(
            &mut tx,
            SpotCheckId::new(),
            "teacher_disagreement",
            None,
            Some(*t),
            now,
        )
        .await?;
    }
    report
        .issued
        .push(("teacher_disagreement".to_owned(), picked.len()));
    // DEVIATION: the `consistency_recheck` stream (default off in
    // gold-set-spec.md) has no config switch, so it is never issued.
    bb_db::commit(tx).await?;

    for (stream, n) in &report.issued {
        metrics::counter!("bb_spot_checks_issued_total", "stream" => stream.clone())
            .increment(u64::try_from(*n).unwrap_or(0));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds() {
        assert!(should_train(500, 0, 500, 30));
        assert!(should_train(0, 30, 500, 30));
        assert!(!should_train(499, 29, 500, 30));
        assert_eq!(remaining(5, 2), 3);
        assert_eq!(remaining(5, 9), 0);
    }

    #[test]
    fn week_and_weekday() {
        // 2026-12-06 is a Sunday in ISO week 49.
        let t = time::Date::from_calendar_date(2026, time::Month::December, 6)
            .unwrap()
            .midnight()
            .assume_utc();
        assert_eq!(week_key(t), ("2026-W49".to_owned(), 0));
        assert_eq!(state_key(StageRole::S4), "learning.reextract.s4");
    }
}
