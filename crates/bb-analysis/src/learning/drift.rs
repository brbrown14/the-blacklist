//! `maint.drift_report`: how well the student chain still agrees with the
//! teacher on the random sampling stream, per stage and language, compared
//! with the median of the previous four weeks. Also reports the S1 positive
//! rate on recent chunks, the time since the last promotion and the
//! teacher's precision against review clicks, and remembers disagreeing
//! teacher rows for the `teacher_disagreement` spot-check stream.

use std::collections::BTreeMap;

use bb_core::ids::TrainLabelId;
use bb_core::jobs::MaintPayload;
use bb_core::Result;
use bb_db::queue::JobCtx;
use bb_db::repo::{learning as repo, settings};
use bb_db::{Conn, Env};
use serde::Serialize;
use serde_json::{json, Value};
use time::Duration;

use super::refset::KEY_TEACHER_PRECISION;

const KEY_HISTORY: &str = "learning.drift.history";
const KEY_DISAGREEMENTS: &str = "learning.drift.disagreements";
/// Days of teacher rows compared per report.
const WINDOW_DAYS: i64 = 7;
/// Rows read per report.
const MAX_ROWS: i64 = 5000;
/// History entries kept (one per day).
const HISTORY_DAYS: usize = 35;
/// Entries that form the comparison median (four weeks).
const MEDIAN_DAYS: usize = 28;
/// A stage alerts when agreement falls this far below its median.
const STAGE_DROP: f64 = 0.05;
/// A language alerts when it is this far below the stage's overall rate.
const LANG_DROP: f64 = 0.10;
/// Samples a language needs before it can alert.
const LANG_MIN_SAMPLES: u64 = 50;
/// Disagreeing rows remembered for spot checks.
const MAX_DISAGREEMENTS: usize = 200;

/// Agreement counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Tally {
    /// Comparisons where student and teacher agree.
    pub agree: u64,
    /// All comparisons.
    pub total: u64,
}

impl Tally {
    /// Agreement rate, `None` without samples.
    #[must_use]
    pub fn rate(&self) -> Option<f64> {
        #[allow(clippy::cast_precision_loss)]
        (self.total > 0).then(|| self.agree as f64 / self.total as f64)
    }
}

/// The drift report (also written to the `exports` bucket).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DriftReport {
    /// Report date.
    pub date: String,
    /// Agreement per stage.
    pub stages: BTreeMap<String, Tally>,
    /// Agreement per stage and language.
    pub by_lang: BTreeMap<String, BTreeMap<String, Tally>>,
    /// Four-week median agreement per stage.
    pub median: BTreeMap<String, f64>,
    /// Alerts raised.
    pub alerts: Vec<String>,
    /// Share of recently scored chunks that pass S1.
    pub s1_positive_rate: Option<f64>,
    /// Weeks since any stage was promoted.
    pub weeks_since_promotion: Option<f64>,
    /// Teacher precision against review clicks per stage.
    pub teacher_precision: BTreeMap<String, f64>,
}

fn span_of(v: &Value) -> Option<(u64, u64)> {
    Some((v.get("start")?.as_u64()?, v.get("end")?.as_u64()?))
}

fn argmax_key<'a>(obj: &Value, keys: &[(&'a str, &'a str)]) -> Option<&'a str> {
    let mut best: Option<(&'a str, f64)> = None;
    for (key, label) in keys {
        let p = obj.get(*key).and_then(Value::as_f64)?;
        if best.is_none_or(|(_, bp)| p > bp) {
            best = Some((*label, p));
        }
    }
    best.map(|(l, _)| l)
}

/// Compares one teacher row with the student's stored outputs for the same
/// chunk. Returns `(stage, agrees)` for every stage that can be compared.
/// Pure. `stage_outputs` has the shape the chain writes to
/// `run_chunk.stage_outputs` (`spans[].{start,end,dropped,s3,s4,s5}`).
#[must_use]
pub fn student_agreement(
    located: &Value,
    p_relevant: Option<f32>,
    stage_outputs: Option<&Value>,
    theta1: f32,
) -> Vec<(&'static str, bool)> {
    let mut out = Vec::new();
    if let (Some(p), Some(true)) = (
        p_relevant,
        located.pointer("/s1/use").and_then(Value::as_bool),
    ) {
        let teacher_relevant =
            located.pointer("/s1/label").and_then(Value::as_str) == Some("relevant");
        out.push(("s1", teacher_relevant == (p >= theta1)));
    }
    let Some(outputs) = stage_outputs else {
        return out;
    };
    let empty = Vec::new();
    let student: Vec<&Value> = outputs
        .get("spans")
        .and_then(Value::as_array)
        .unwrap_or(&empty)
        .iter()
        .filter(|s| {
            s.get("label")
                .and_then(Value::as_str)
                .is_none_or(|l| l == "EVIDENCE")
        })
        .collect();
    let claims = located
        .get("claims")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let complete = located
        .pointer("/s2/complete")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let teacher_evidence = claims
        .iter()
        .filter(|c| c.pointer("/use/s2").and_then(Value::as_bool) == Some(true))
        .count();
    if complete && teacher_evidence == 0 {
        // The teacher found no evidence in the chunk: the student agrees when
        // it tagged nothing either.
        out.push(("s2", student.is_empty()));
    }
    for c in claims {
        let Some(q) = c.get("quote").and_then(span_of) else {
            continue;
        };
        let uses = |stage: &str| {
            c.pointer(&format!("/use/{stage}")).and_then(Value::as_bool) == Some(true)
        };
        let hit = student
            .iter()
            .find(|s| span_of(s).is_some_and(|x| x.0 < q.1 && q.0 < x.1));
        if uses("s2") {
            out.push(("s2", hit.is_some()));
        }
        let Some(hit) = hit else { continue };
        if uses("s3") {
            if let Some(t) = hit.pointer("/s3/type").and_then(Value::as_str) {
                out.push((
                    "s3",
                    Some(t) == c.pointer("/s3/claim_type").and_then(Value::as_str),
                ));
            }
        }
        if uses("s4") {
            if let Some(l) = hit.get("s4").and_then(|v| {
                argmax_key(
                    v,
                    &[("yes", "yes"), ("no", "no"), ("cannot_tell", "cannot_tell")],
                )
            }) {
                out.push((
                    "s4",
                    Some(l) == c.pointer("/s4/label").and_then(Value::as_str),
                ));
            }
        }
        if uses("s5") {
            let keys = [
                ("entail", "entailment"),
                ("neutral", "neutral"),
                ("contra", "contradiction"),
            ];
            if let Some(l) = hit.get("s5").and_then(|v| argmax_key(v, &keys)) {
                out.push((
                    "s5",
                    Some(l) == c.pointer("/s5/label").and_then(Value::as_str),
                ));
            }
        }
    }
    out
}

/// Median of a list (`None` when empty).
#[must_use]
pub fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = v.len() / 2;
    Some(if v.len() % 2 == 1 {
        v[mid]
    } else {
        f64::midpoint(v[mid - 1], v[mid])
    })
}

/// Teacher rows the last drift report found disagreeing with the student.
pub async fn stored_disagreements(conn: &mut Conn) -> Result<Vec<TrainLabelId>> {
    let v = settings::get_state(conn, KEY_DISAGREEMENTS).await?;
    Ok(v.as_ref()
        .and_then(|v| v.get("ids"))
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| uuid::Uuid::parse_str(s).ok())
                .map(TrainLabelId)
                .collect()
        })
        .unwrap_or_default())
}

/// Runs `maint.drift_report`.
pub async fn drift_report(env: &Env, ctx: &JobCtx, _payload: &MaintPayload) -> Result<DriftReport> {
    let now = ctx.clock.now();
    let theta1 = crate::teacher::sample::theta1(env);
    let mut conn = bb_db::acquire(&env.pool).await?;
    let rows = repo::drift_rows(&mut conn, now - Duration::days(WINDOW_DAYS), MAX_ROWS).await?;
    let mut report = DriftReport {
        date: now.date().to_string(),
        ..DriftReport::default()
    };
    let mut disagreeing: Vec<String> = Vec::new();
    for row in &rows {
        let verdicts = student_agreement(
            &row.located,
            row.p_relevant,
            row.stage_outputs.as_ref(),
            theta1,
        );
        if verdicts.iter().any(|(_, ok)| !ok) && disagreeing.len() < MAX_DISAGREEMENTS {
            disagreeing.push(row.id.to_string());
        }
        for (stage, ok) in verdicts {
            let t = report.stages.entry(stage.to_owned()).or_default();
            t.total += 1;
            t.agree += u64::from(ok);
            let l = report
                .by_lang
                .entry(stage.to_owned())
                .or_default()
                .entry(row.lang.clone())
                .or_default();
            l.total += 1;
            l.agree += u64::from(ok);
        }
    }

    // History and medians.
    let mut history: Vec<Value> = settings::get_state(&mut conn, KEY_HISTORY)
        .await?
        .and_then(|v| v.get("days").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    history.retain(|d| d.get("date").and_then(Value::as_str) != Some(report.date.as_str()));
    for (stage, tally) in &report.stages {
        let past: Vec<f64> = history
            .iter()
            .rev()
            .take(MEDIAN_DAYS)
            .filter_map(|d| {
                d.pointer(&format!("/rates/{stage}"))
                    .and_then(Value::as_f64)
            })
            .collect();
        let Some(rate) = tally.rate() else { continue };
        metrics::gauge!("bb_drift_agreement", "stage" => stage.clone()).set(rate);
        if let Some(m) = median(&past) {
            report.median.insert(stage.clone(), m);
            if rate < m - STAGE_DROP {
                report.alerts.push(format!("{stage}: agreement {rate:.3} is more than 5 points below the 4-week median {m:.3}"));
            }
        }
        if let Some(langs) = report.by_lang.get(stage) {
            for (lang, lt) in langs {
                if let Some(lr) = lt.rate() {
                    if lt.total >= LANG_MIN_SAMPLES && lr < rate - LANG_DROP {
                        report.alerts.push(format!("{stage}/{lang}: agreement {lr:.3} is more than 10 points below {rate:.3}"));
                    }
                }
            }
        }
    }
    let rates: BTreeMap<&String, f64> = report
        .stages
        .iter()
        .filter_map(|(s, t)| t.rate().map(|r| (s, r)))
        .collect();
    history.push(json!({"date": report.date, "rates": rates}));
    if history.len() > HISTORY_DAYS {
        let cut = history.len() - HISTORY_DAYS;
        history.drain(..cut);
    }
    settings::set_state(&mut conn, KEY_HISTORY, &json!({"days": history})).await?;
    settings::set_state(
        &mut conn,
        KEY_DISAGREEMENTS,
        &json!({"date": report.date, "ids": disagreeing}),
    )
    .await?;

    // Side figures.
    let (pos, total) =
        repo::s1_positive_rate(&mut conn, now - Duration::days(WINDOW_DAYS), theta1).await?;
    if total > 0 {
        #[allow(clippy::cast_precision_loss)]
        let rate = pos as f64 / total as f64;
        report.s1_positive_rate = Some(rate);
        metrics::gauge!("bb_s1_positive_rate").set(rate);
    }
    if let Some(t) = repo::last_promotion(&mut conn).await? {
        let weeks = (now - t).as_seconds_f64() / (7.0 * 86_400.0);
        report.weeks_since_promotion = Some(weeks);
        metrics::gauge!("bb_weeks_since_promotion").set(weeks);
    }
    if let Some(p) = settings::get_state(&mut conn, KEY_TEACHER_PRECISION).await? {
        if let Some(obj) = p.as_object() {
            for (stage, v) in obj {
                let agree = v.get("agree").and_then(Value::as_u64).unwrap_or(0);
                let total = v.get("total").and_then(Value::as_u64).unwrap_or(0);
                if total > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    let precision = agree as f64 / total as f64;
                    report.teacher_precision.insert(stage.clone(), precision);
                    metrics::gauge!("bb_teacher_precision", "stage" => stage.clone())
                        .set(precision);
                }
            }
        }
    }
    drop(conn);

    for alert in &report.alerts {
        tracing::warn!(alert = %alert, "drift alert");
    }
    metrics::gauge!("bb_drift_alerts").set(f64::from(
        u32::try_from(report.alerts.len()).unwrap_or(u32::MAX),
    ));
    let key = format!("eval/drift/{}.json", report.date);
    let body = serde_json::to_vec_pretty(&report)?;
    env.buckets
        .exports
        .put(&key, bytes::Bytes::from(body))
        .await?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn located() -> Value {
        json!({
            "s1": {"label": "relevant", "use": true},
            "s2": {"complete": true},
            "claims": [{
                "quote": {"start": 10, "end": 40},
                "use": {"s2": true, "s3": true, "s4": true, "s5": true},
                "s3": {"claim_type": "festival"},
                "s4": {"label": "yes"},
                "s5": {"label": "entailment"},
            }],
        })
    }

    #[test]
    fn agreement_per_stage() {
        let student = json!({"spans": [{
            "start": 12, "end": 38, "label": "EVIDENCE",
            "s3": {"type": "festival"},
            "s4": {"yes": 0.2, "no": 0.7, "cannot_tell": 0.1},
            "s5": {"entail": 0.8, "neutral": 0.1, "contra": 0.1},
        }]});
        let got = student_agreement(&located(), Some(0.9), Some(&student), 0.5);
        assert_eq!(
            got,
            vec![
                ("s1", true),
                ("s2", true),
                ("s3", true),
                ("s4", false),
                ("s5", true)
            ]
        );
        // The student missed the span.
        let got = student_agreement(&located(), Some(0.1), Some(&json!({"spans": []})), 0.5);
        assert_eq!(got, vec![("s1", false), ("s2", false)]);
        // Nothing stored for the chunk: only S1 compares.
        assert_eq!(
            student_agreement(&located(), Some(0.9), None, 0.5),
            vec![("s1", true)]
        );
    }

    #[test]
    fn negative_rows_compare_s2() {
        let neg = json!({"s1": {"label": "not_relevant", "use": true}, "s2": {"complete": true}, "claims": []});
        let got = student_agreement(
            &neg,
            None,
            Some(&json!({"spans": [{"start": 1, "end": 5}]})),
            0.5,
        );
        assert_eq!(got, vec![("s2", false)]);
    }

    #[test]
    fn medians() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), Some(2.5));
        assert_eq!(Tally { agree: 1, total: 4 }.rate(), Some(0.25));
    }
}
