//! `teacher.sample`: picks the chunks the teacher labels tonight.
//!
//! Five streams share the nightly quota (`[teacher.sampling]`): uncertainty,
//! disagreement, coverage, fresh and random. A stream that cannot fill its
//! share passes the remainder on; no entity gets more than `per_entity_cap`
//! chunks a night; `(chunk, card_hash, teacher_version)` is never sampled
//! twice (unique key). Rows are written `queued` and the `teacher.label`
//! jobs for them are enqueued in the same transaction.

use std::collections::{HashMap, HashSet};

use bb_core::config::TeacherSamplingConfig;
use bb_core::ids::{ChunkId, EntityId, TrainLabelId};
use bb_core::inference::labels;
use bb_core::jobs::{MaintPayload, TeacherLabel};
use bb_core::{Error, Result};
use bb_db::queue::{self, EnqueueOpts, JobCtx};
use bb_db::repo::learning::{self as repo, Candidate, NewTrainLabel};
use bb_db::repo::{card, settings};
use bb_db::Env;
use serde::Serialize;
use serde_json::json;
use time::{Duration, OffsetDateTime, UtcOffset};

/// Stream names in fill order (also the `train_label.stream` values).
pub const STREAMS: [&str; 5] = ["uncertainty", "disagreement", "coverage", "fresh", "random"];

/// S1 threshold used when neither the model nor the config names one.
pub const DEFAULT_THETA1: f32 = 0.5;
/// Half-width of the "near the S1 threshold" band of the uncertainty stream.
const S1_BAND: f32 = 0.15;
/// How far back the uncertainty stream looks.
const UNCERTAINTY_DAYS: i64 = 14;
/// Age limit of the fresh stream.
const FRESH_DAYS: i64 = 7;
/// Finished labels a language should have before coverage stops favouring it.
const COVERAGE_LANG_TARGET: i64 = 300;
/// Sampling may start this long before the teacher window opens.
const LEAD_MINUTES: i64 = 120;
/// `kv_state` key of the last night sampled.
const STATE_KEY: &str = "teacher.sample.last_night";

/// What one sampling run did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SampleReport {
    /// The night sampled for (`YYYY-MM-DD`), empty when the run was skipped.
    pub night: String,
    /// Why nothing was sampled, when nothing was.
    pub skipped: Option<String>,
    /// Rows written per stream, in [`STREAMS`] order.
    pub per_stream: [u32; 5],
    /// `teacher.label` jobs enqueued.
    pub jobs: u32,
}

/// The S1 decision threshold in force: the active model's calibration,
/// overridden by `[chain.thresholds]`.
#[must_use]
pub fn theta1(env: &Env) -> f32 {
    let chain = env.chain.current();
    match &chain.s1 {
        Some(m) => m.info().calibration.threshold(
            labels::theta::S1,
            &env.cfg.chain.thresholds,
            DEFAULT_THETA1,
        ),
        None => env
            .cfg
            .chain
            .thresholds
            .get(labels::theta::S1)
            .copied()
            .unwrap_or(DEFAULT_THETA1),
    }
}

/// Splits `quota` over the five streams in proportion to the configured
/// shares (largest remainder; the shares need not sum to 100).
#[must_use]
pub fn allocate(quota: u32, cfg: &TeacherSamplingConfig) -> [u32; 5] {
    let shares = [
        cfg.uncertainty,
        cfg.disagreement,
        cfg.coverage,
        cfg.fresh,
        cfg.random,
    ];
    let total: u64 = shares.iter().map(|s| u64::from(*s)).sum();
    if total == 0 || quota == 0 {
        return [0, 0, 0, 0, quota];
    }
    let mut out = [0u32; 5];
    let mut rema: Vec<(u64, usize)> = Vec::with_capacity(5);
    let mut given: u32 = 0;
    for (i, s) in shares.iter().enumerate() {
        let exact = u64::from(quota) * u64::from(*s);
        let whole = u32::try_from(exact / total).unwrap_or(u32::MAX);
        out[i] = whole;
        given = given.saturating_add(whole);
        rema.push((exact % total, i));
    }
    rema.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut left = quota.saturating_sub(given);
    for (_, i) in rema {
        if left == 0 {
            break;
        }
        out[i] += 1;
        left -= 1;
    }
    out
}

/// Takes up to `want` candidates in order, skipping pairs already taken and
/// entities that reached `per_entity_cap`. Updates `seen` and `per_entity`.
pub fn take_capped(
    candidates: Vec<Candidate>,
    want: usize,
    per_entity_cap: u32,
    seen: &mut HashSet<(ChunkId, EntityId)>,
    per_entity: &mut HashMap<EntityId, u32>,
) -> Vec<Candidate> {
    let mut out = Vec::with_capacity(want.min(candidates.len()));
    for c in candidates {
        if out.len() >= want {
            break;
        }
        let n = per_entity.get(&c.entity_id).copied().unwrap_or(0);
        if n >= per_entity_cap || seen.contains(&(c.chunk_id, c.entity_id)) {
            continue;
        }
        seen.insert((c.chunk_id, c.entity_id));
        per_entity.insert(c.entity_id, n + 1);
        out.push(c);
    }
    out
}

/// Local time of the teacher schedule.
fn local_time(now: OffsetDateTime, utc_offset_minutes: i32) -> OffsetDateTime {
    match UtcOffset::from_whole_seconds(utc_offset_minutes.saturating_mul(60)) {
        Ok(off) => now.to_offset(off),
        Err(_) => now,
    }
}

/// The night a local time belongs to, and whether sampling may run now:
/// inside the teacher window or up to [`LEAD_MINUTES`] before it opens.
#[must_use]
pub fn night_for(local: OffsetDateTime, window: (u16, u16)) -> (String, bool) {
    let lead = local + Duration::minutes(LEAD_MINUTES);
    let inside = bb_core::time::in_window(window, local);
    let due = inside || bb_core::time::in_window(window, lead);
    // The night is named after the date on which its window opens. Before the
    // window opens, look ahead to the opening; a window that wraps midnight
    // was opened on the previous date.
    let reference = if inside { local } else { lead };
    let minute = u16::from(reference.hour()) * 60 + u16::from(reference.minute());
    let (start, end) = window;
    let opened_yesterday = start > end && minute < end;
    let date = if opened_yesterday {
        reference
            .date()
            .previous_day()
            .unwrap_or_else(|| reference.date())
    } else {
        reference.date()
    };
    (date.to_string(), due)
}

async fn fetch_stream(
    conn: &mut bb_db::Conn,
    env: &Env,
    stream: &str,
    teacher_version: &str,
    night: &str,
    now: OffsetDateTime,
    limit: i64,
) -> Result<Vec<Candidate>> {
    match stream {
        "uncertainty" => {
            let since = now - Duration::days(UNCERTAINTY_DAYS);
            let mut v =
                repo::stream_uncertainty_margin(conn, teacher_version, since, limit).await?;
            let more = repo::stream_uncertainty_s1(
                conn,
                teacher_version,
                since,
                theta1(env),
                S1_BAND,
                limit,
            )
            .await?;
            // Interleave so that both kinds of uncertainty are represented.
            let mut merged = Vec::with_capacity(v.len() + more.len());
            let mut b = more.into_iter();
            for a in v.drain(..) {
                merged.push(a);
                if let Some(x) = b.next() {
                    merged.push(x);
                }
            }
            merged.extend(b);
            Ok(merged)
        }
        "disagreement" => {
            repo::stream_disagreement(conn, teacher_version, now - Duration::days(30), limit).await
        }
        "coverage" => {
            let half = (limit / 2).max(1);
            let mut v =
                repo::stream_coverage_hard_negative(conn, teacher_version, night, half).await?;
            let counts: HashMap<String, i64> = repo::label_counts_by_lang(conn)
                .await?
                .into_iter()
                .collect();
            let mut langs: Vec<(String, i64)> =
                repo::recent_chunk_langs(conn, now - Duration::days(90))
                    .await?
                    .into_iter()
                    .map(|(lang, _)| {
                        let have = counts.get(&lang).copied().unwrap_or(0);
                        (lang, have)
                    })
                    .filter(|(_, have)| *have < COVERAGE_LANG_TARGET)
                    .collect();
            langs.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
            if !langs.is_empty() {
                let per_lang = (half / i64::try_from(langs.len()).unwrap_or(1)).max(8);
                for (lang, _) in langs {
                    v.extend(
                        repo::stream_coverage_lang(conn, teacher_version, &lang, per_lang).await?,
                    );
                }
            }
            Ok(v)
        }
        "fresh" => {
            repo::stream_fresh(
                conn,
                teacher_version,
                now - Duration::days(FRESH_DAYS),
                limit,
            )
            .await
        }
        "random" => {
            let est = repo::mention_estimate(conn).await?;
            #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
            let percent = if est < 1.0 {
                100.0
            } else {
                ((limit as f64) * 20.0 / est * 100.0).clamp(0.01, 100.0) as f32
            };
            repo::stream_random(conn, teacher_version, percent, night, limit).await
        }
        other => Err(Error::Internal(format!("unknown sampling stream {other}"))),
    }
}

/// Runs `teacher.sample`. Arguments read from the payload: `night`
/// (`YYYY-MM-DD`, forces a run for that night) and `quota` (overrides the
/// configured nightly quota).
pub async fn run(env: &Env, ctx: &JobCtx, payload: &MaintPayload) -> Result<SampleReport> {
    let cfg = &env.cfg;
    let now = ctx.clock.now();
    let window = bb_core::time::parse_window(&cfg.gpu.schedule.teacher_window)?;
    let (auto_night, due) = night_for(local_time(now, cfg.gpu.schedule.utc_offset_minutes), window);
    let forced = payload.str_arg("night").map(str::to_owned);
    let night = forced.clone().unwrap_or(auto_night);
    let mut report = SampleReport {
        night: night.clone(),
        ..SampleReport::default()
    };

    let mut conn = bb_db::acquire(&env.pool).await?;
    if forced.is_none() {
        if !due {
            report.skipped = Some("outside the teacher window".into());
            return Ok(report);
        }
        let last = settings::get_state(&mut conn, STATE_KEY).await?;
        if last
            .as_ref()
            .and_then(|v| v.get("night"))
            .and_then(|v| v.as_str())
            == Some(night.as_str())
        {
            report.skipped = Some("already sampled for this night".into());
            return Ok(report);
        }
    }

    let configured = payload
        .i64_arg("quota")
        .unwrap_or_else(|| i64::from(cfg.gpu.schedule.teacher_quota_chunks));
    let queued = repo::count_queued(&mut conn).await?;
    let quota = u32::try_from((configured - queued).max(0)).unwrap_or(0);
    if quota == 0 {
        report.skipped = Some(format!("{queued} rows are still queued"));
        settings::set_state(&mut conn, STATE_KEY, &json!({"night": night, "sampled": 0})).await?;
        return Ok(report);
    }

    let teacher_version = super::teacher_version(cfg);
    let cap = cfg.teacher.sampling.per_entity_cap.max(1);
    let alloc = allocate(quota, &cfg.teacher.sampling);
    let mut seen: HashSet<(ChunkId, EntityId)> = HashSet::new();
    let mut per_entity: HashMap<EntityId, u32> = HashMap::new();
    let mut picked: Vec<(usize, Candidate)> = Vec::new();
    let mut carry: u32 = 0;
    for (i, stream) in STREAMS.iter().enumerate() {
        let want = alloc[i].saturating_add(carry);
        if want == 0 {
            continue;
        }
        // Over-fetch: the entity cap and pairs taken by earlier streams remove some.
        let limit = i64::from(want).saturating_mul(3).saturating_add(50);
        let candidates =
            fetch_stream(&mut conn, env, stream, &teacher_version, &night, now, limit).await?;
        let got = take_capped(candidates, want as usize, cap, &mut seen, &mut per_entity);
        carry = want.saturating_sub(u32::try_from(got.len()).unwrap_or(u32::MAX));
        picked.extend(got.into_iter().map(|c| (i, c)));
    }
    drop(conn);

    // Card hashes, one per entity.
    let mut hashes: HashMap<EntityId, [u8; 32]> = HashMap::new();
    let batch = cfg.teacher.job_batch.max(1);
    for group in picked.chunks(batch) {
        if ctx.shutting_down() {
            return Err(Error::upstream(
                "worker",
                "shutting down during teacher sampling",
            ));
        }
        let mut tx = bb_db::begin(&env.pool).await?;
        let mut ids: Vec<TrainLabelId> = Vec::with_capacity(group.len());
        for (stream_idx, c) in group {
            let hash = if let Some(h) = hashes.get(&c.entity_id) {
                *h
            } else {
                let h = card::load_card(&mut tx, c.entity_id).await?.hash;
                hashes.insert(c.entity_id, h);
                h
            };
            let row = NewTrainLabel {
                id: TrainLabelId::new(),
                chunk_id: c.chunk_id,
                entity_id: c.entity_id,
                card_hash: hash,
                teacher_version: teacher_version.clone(),
                stream: STREAMS[*stream_idx],
                lang: c.lang.clone(),
                sampled_at: now,
            };
            if repo::insert_queued(&mut tx, &row).await? {
                ids.push(row.id);
                report.per_stream[*stream_idx] += 1;
            }
        }
        if !ids.is_empty() {
            queue::enqueue(
                &mut tx,
                &TeacherLabel {
                    v: 1,
                    train_label_ids: ids,
                },
                EnqueueOpts::default(),
            )
            .await?;
            report.jobs += 1;
        }
        bb_db::commit(tx).await?;
    }

    let mut conn = bb_db::acquire(&env.pool).await?;
    let total: u32 = report.per_stream.iter().sum();
    settings::set_state(
        &mut conn,
        STATE_KEY,
        &json!({"night": night, "sampled": total, "per_stream": report.per_stream}),
    )
    .await?;
    for (i, stream) in STREAMS.iter().enumerate() {
        metrics::counter!("bb_teacher_sampled_total", "stream" => *stream)
            .increment(u64::from(report.per_stream[i]));
    }
    tracing::info!(night = %report.night, total, jobs = report.jobs, "teacher sample written");
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn cfg() -> TeacherSamplingConfig {
        TeacherSamplingConfig {
            uncertainty: 35,
            disagreement: 20,
            coverage: 15,
            fresh: 10,
            random: 20,
            per_entity_cap: 2,
        }
    }

    #[test]
    fn allocation_sums_to_the_quota() {
        assert_eq!(allocate(4000, &cfg()), [1400, 800, 600, 400, 800]);
        let a = allocate(7, &cfg());
        assert_eq!(a.iter().sum::<u32>(), 7);
        assert_eq!(allocate(0, &cfg()), [0; 5]);
        let zero = TeacherSamplingConfig {
            uncertainty: 0,
            disagreement: 0,
            coverage: 0,
            fresh: 0,
            random: 0,
            per_entity_cap: 1,
        };
        assert_eq!(allocate(9, &zero), [0, 0, 0, 0, 9]);
    }

    #[test]
    fn cap_and_dedup() {
        let e1 = EntityId(Uuid::from_u128(1));
        let e2 = EntityId(Uuid::from_u128(2));
        let c = |n: u128, e: EntityId| Candidate {
            chunk_id: ChunkId(Uuid::from_u128(n)),
            entity_id: e,
            lang: "en".into(),
        };
        let mut seen = HashSet::new();
        let mut per = HashMap::new();
        let got = take_capped(
            vec![c(1, e1), c(2, e1), c(3, e1), c(1, e1), c(4, e2)],
            10,
            2,
            &mut seen,
            &mut per,
        );
        assert_eq!(got.len(), 3);
        assert_eq!(per[&e1], 2);
        // A later stream cannot take the same pair or exceed the cap.
        let again = take_capped(
            vec![c(4, e2), c(5, e1), c(6, e2)],
            10,
            2,
            &mut seen,
            &mut per,
        );
        assert_eq!(again.len(), 1);
    }

    #[test]
    fn night_and_due() {
        let window = (60, 420); // 01:00-07:00
        let t = |d: u8, h: u8, m: u8| {
            time::Date::from_calendar_date(2026, time::Month::December, d)
                .unwrap()
                .with_hms(h, m, 0)
                .unwrap()
                .assume_utc()
        };
        assert_eq!(
            night_for(t(4, 23, 30), window),
            ("2026-12-05".to_owned(), true)
        );
        assert_eq!(
            night_for(t(5, 3, 0), window),
            ("2026-12-05".to_owned(), true)
        );
        assert_eq!(
            night_for(t(5, 6, 30), window),
            ("2026-12-05".to_owned(), true)
        );
        assert!(!night_for(t(5, 12, 0), window).1);
        let wrap = (1380, 300); // 23:00-05:00
        assert_eq!(
            night_for(t(3, 21, 30), wrap),
            ("2026-12-03".to_owned(), true)
        );
        assert_eq!(night_for(t(4, 2, 0), wrap), ("2026-12-03".to_owned(), true));
        assert_eq!(night_for(t(4, 4, 0), wrap), ("2026-12-03".to_owned(), true));
    }
}
