//! Operator functions over the model registry, for `bb-cli model …` and
//! `bb-cli train …` (and usable by the admin API): list, show, activate,
//! roll back, approve, reject, evaluate now, plan a retrain, train now.
//!
//! Every state change is written to the audit log in the same transaction
//! (`model.activate`, `model.approve`, `model.reject`), and an activation
//! enqueues `maint.reextract_plan` so that affected entities are re-analysed.

use bb_core::enums::{ModelStatus, StageRole};
use bb_core::ids::StaffId;
use bb_core::jobs::{kind, priority, queue as queues, MaintPayload, ModelEvaluate, ModelTrain};
use bb_core::{Error, Result};
use bb_db::queue::{self, EnqueueOpts};
use bb_db::repo::models::{self, ModelVersion};
use bb_db::repo::{audit, learning as repo};
use bb_db::{Conn, Env};
use serde::Serialize;
use serde_json::{json, Value};

/// A registry row as the CLI prints it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelView {
    /// Row ID.
    pub id: String,
    /// Stage (`s1` … `s6`, `scorer`).
    pub role: String,
    /// `<stage>@<hash[:12]>`.
    pub version: String,
    /// Registry status.
    pub status: String,
    /// Base checkpoint.
    pub base_checkpoint: String,
    /// Key prefix in the `models` bucket.
    pub artefact_prefix: String,
    /// Combined artefact hash.
    pub sha256: String,
    /// Teacher that produced the labels.
    pub teacher_version: Option<String>,
    /// Staff member who approved it.
    pub approved_by: Option<String>,
    /// Registration time (RFC 3339).
    pub created_at: String,
    /// Promotion time.
    pub promoted_at: Option<String>,
    /// Retirement time.
    pub retired_at: Option<String>,
    /// Gate mode of the last gate run (`provisional` / `reviewed`).
    pub gate_mode: Option<String>,
    /// Outcome of the last gate run.
    pub gate_outcome: Option<String>,
}

impl From<&ModelVersion> for ModelView {
    fn from(m: &ModelVersion) -> Self {
        let gate = |field: &str| {
            m.metrics
                .pointer(&format!("/gate/{field}"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        Self {
            id: m.id.to_string(),
            role: m.role.as_str().to_owned(),
            version: m.version.clone(),
            status: m.status.as_str().to_owned(),
            base_checkpoint: m.base_checkpoint.clone(),
            artefact_prefix: m.artefact_prefix.clone(),
            sha256: m.combined_sha256(),
            teacher_version: m.teacher_version.clone(),
            approved_by: m.approved_by.map(|s| s.to_string()),
            created_at: bb_core::time::rfc3339(m.created_at),
            promoted_at: m.promoted_at.map(bb_core::time::rfc3339),
            retired_at: m.retired_at.map(bb_core::time::rfc3339),
            gate_mode: gate("gate_mode"),
            gate_outcome: gate("outcome"),
        }
    }
}

/// A registry row with its metrics, gate report and data manifest.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelDetail {
    /// The row.
    pub model: ModelView,
    /// Training metrics and the gate report (`metrics.gate`).
    pub metrics: Value,
    /// IDs and hashes of the training rows.
    pub data_manifest: Value,
    /// Per-file hashes.
    pub sha256: Value,
}

/// Result of an activation, approval or rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Activation {
    /// Stage.
    pub stage: String,
    /// Version that is active now.
    pub version: String,
    /// Version that was active before.
    pub previous: Option<String>,
    /// Audit action written.
    pub audit_action: String,
}

/// A job that was enqueued on the operator's behalf.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Enqueued {
    /// Job kind.
    pub kind: String,
    /// Job ID; `None` when an identical job is already running.
    pub job_id: Option<String>,
    /// What it will do.
    pub detail: String,
}

/// A `train_run` row as the CLI prints it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrainRunView {
    /// Run ID.
    pub id: String,
    /// Stage.
    pub stage: String,
    /// `requested`, `running`, `succeeded`, `failed` or `skipped`.
    pub status: String,
    /// When the worker asked for it.
    pub requested_at: String,
    /// When the trainer started.
    pub started_at: Option<String>,
    /// When it ended.
    pub finished_at: Option<String>,
    /// Candidate it produced.
    pub model_version: Option<String>,
    /// Failure or skip reason.
    pub error: Option<String>,
}

fn actor(staff: Option<StaffId>) -> String {
    match staff {
        Some(id) => audit::actor::staff(id),
        None => audit::actor::system("bb-cli"),
    }
}

async fn require(conn: &mut Conn, version: &str) -> Result<ModelVersion> {
    models::get_by_version(conn, version)
        .await?
        .ok_or_else(|| Error::NotFound(format!("model {version}")))
}

/// `bb-cli model list`: registry rows, newest first.
pub async fn list(
    env: &Env,
    role: Option<StageRole>,
    status: Option<ModelStatus>,
    limit: i64,
) -> Result<Vec<ModelView>> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let rows = models::list(&mut conn, role, status, limit.clamp(1, 1000)).await?;
    Ok(rows.iter().map(ModelView::from).collect())
}

/// `bb-cli model show <version>`.
pub async fn show(env: &Env, version: &str) -> Result<ModelDetail> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let m = require(&mut conn, version).await?;
    Ok(ModelDetail {
        model: ModelView::from(&m),
        metrics: m.metrics.clone(),
        data_manifest: m.data_manifest.clone(),
        sha256: m.sha256.clone(),
    })
}

async fn activate_in_tx(
    env: &Env,
    version: &str,
    staff: Option<StaffId>,
    action: &str,
    reason: &str,
    only_from: Option<ModelStatus>,
) -> Result<Activation> {
    let mut tx = bb_db::begin(&env.pool).await?;
    let m = require(&mut tx, version).await?;
    if let Some(expected) = only_from {
        if m.status != expected {
            return Err(Error::Conflict(format!(
                "model {version} is {}, not {}",
                m.status, expected
            )));
        }
    }
    let previous = models::activate(&mut tx, version, staff).await?;
    let entry = audit::AuditEntry::new(actor(staff), action)
        .target("model_version", m.id)
        .payload(json!({
            "version": m.version,
            "stage": m.role.as_str(),
            "before": {"status": m.status.as_str(), "active": previous},
            "after": {"status": "active"},
            "reason": reason,
        }));
    audit::append(&mut tx, &entry).await?;
    queue::enqueue_singleton(
        &mut tx,
        queues::MAINT,
        kind::MAINT_REEXTRACT_PLAN,
        json!({"v": 1}),
        priority::VERSION_CHANGE,
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(Activation {
        stage: m.role.as_str().to_owned(),
        version: m.version,
        previous: previous.filter(|p| p != version),
        audit_action: action.to_owned(),
    })
}

/// `bb-cli model activate <version>`: makes a version active (also the way
/// to roll back to a named retired version). Audit action `model.activate`.
/// A rejected version cannot be activated.
pub async fn activate(
    env: &Env,
    version: &str,
    staff: Option<StaffId>,
    reason: &str,
) -> Result<Activation> {
    activate_in_tx(env, version, staff, "model.activate", reason, None).await
}

/// `bb-cli model rollback <stage>`: re-activates the most recently retired
/// version of a stage. Audit action `model.activate`.
pub async fn rollback(
    env: &Env,
    stage: StageRole,
    staff: Option<StaffId>,
    reason: &str,
) -> Result<Activation> {
    let previous = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let mut retired =
            models::list(&mut conn, Some(stage), Some(ModelStatus::Retired), 50).await?;
        retired.sort_by_key(|m| std::cmp::Reverse(m.retired_at));
        retired.into_iter().next()
    };
    let Some(target) = previous else {
        return Err(Error::NotFound(format!(
            "no retired {stage} model to roll back to"
        )));
    };
    activate_in_tx(env, &target.version, staff, "model.activate", reason, None).await
}

/// `bb-cli model approve <version>`: the owner's approval of a candidate the
/// gate left `awaiting_approval`; activates it. Audit action `model.approve`.
pub async fn approve(
    env: &Env,
    version: &str,
    approver: StaffId,
    reason: &str,
) -> Result<Activation> {
    activate_in_tx(
        env,
        version,
        Some(approver),
        "model.approve",
        reason,
        Some(ModelStatus::AwaitingApproval),
    )
    .await
}

/// `bb-cli model reject <version>`: rejects a candidate or a version that
/// awaits approval. Audit action `model.reject`.
pub async fn reject(
    env: &Env,
    version: &str,
    staff: Option<StaffId>,
    reason: &str,
) -> Result<ModelView> {
    let mut tx = bb_db::begin(&env.pool).await?;
    let m = require(&mut tx, version).await?;
    if !matches!(
        m.status,
        ModelStatus::Candidate | ModelStatus::AwaitingApproval
    ) {
        return Err(Error::Conflict(format!(
            "model {version} is {} and cannot be rejected",
            m.status
        )));
    }
    models::set_status(&mut tx, version, ModelStatus::Rejected, None).await?;
    let entry = audit::AuditEntry::new(actor(staff), "model.reject")
        .target("model_version", m.id)
        .payload(json!({
            "version": m.version,
            "stage": m.role.as_str(),
            "before": {"status": m.status.as_str()},
            "after": {"status": "rejected"},
            "reason": reason,
        }));
    audit::append(&mut tx, &entry).await?;
    let after = require(&mut tx, version).await?;
    bb_db::commit(tx).await?;
    Ok(ModelView::from(&after))
}

/// `bb-cli model evaluate <version>`: enqueues the promotion gate for a
/// candidate (for example one trained by hand while `gpu.enabled = false`).
pub async fn evaluate_now(env: &Env, version: &str) -> Result<Enqueued> {
    let mut tx = bb_db::begin(&env.pool).await?;
    let m = require(&mut tx, version).await?;
    if !matches!(
        m.status,
        ModelStatus::Candidate | ModelStatus::AwaitingApproval
    ) {
        return Err(Error::Conflict(format!(
            "model {version} is {}; only candidates are evaluated",
            m.status
        )));
    }
    let id = queue::enqueue(
        &mut tx,
        &ModelEvaluate {
            v: 1,
            model_version: m.version.clone(),
        },
        EnqueueOpts::priority(priority::STAFF),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(Enqueued {
        kind: kind::MODEL_EVALUATE.to_owned(),
        job_id: id.map(|j| j.to_string()),
        detail: format!("promotion gate for {}", m.version),
    })
}

/// `bb-cli train plan [--stage <s>]`: runs the retrain plan now instead of
/// on the weekly schedule. With a stage, that stage is trained whatever the
/// new-data counts say.
pub async fn plan_retrain(env: &Env, stage: Option<StageRole>) -> Result<Enqueued> {
    let mut payload = MaintPayload::empty().with("force", true);
    if let Some(s) = stage {
        payload = payload.with("stage", s.as_str());
    }
    let mut tx = bb_db::begin(&env.pool).await?;
    let id = queue::enqueue_singleton(
        &mut tx,
        queues::MAINT,
        kind::MAINT_RETRAIN_PLAN,
        serde_json::to_value(&payload)?,
        priority::STAFF,
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(Enqueued {
        kind: kind::MAINT_RETRAIN_PLAN.to_owned(),
        job_id: id.map(|j| j.to_string()),
        detail: stage.map_or_else(
            || "retrain plan for every stage".to_owned(),
            |s| format!("retrain plan forcing {s}"),
        ),
    })
}

/// `bb-cli train run <stage>`: enqueues `model.train` directly. The job is
/// leased only when the GPU is in `training` mode.
pub async fn train_now(env: &Env, stage: StageRole) -> Result<Enqueued> {
    if !crate::learning::train::trainable(stage) {
        return Err(Error::Invalid(format!("{stage} is not trained here")));
    }
    let mut tx = bb_db::begin(&env.pool).await?;
    let id = queue::enqueue(
        &mut tx,
        &ModelTrain { v: 1, stage },
        EnqueueOpts::priority(priority::STAFF),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(Enqueued {
        kind: kind::MODEL_TRAIN.to_owned(),
        job_id: id.map(|j| j.to_string()),
        detail: format!("training run for {stage}"),
    })
}

/// `bb-cli train runs`: recent trainer runs, newest first.
pub async fn train_runs(env: &Env, limit: i64) -> Result<Vec<TrainRunView>> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let rows = repo::list_train_runs(&mut conn, limit.clamp(1, 500)).await?;
    Ok(rows
        .into_iter()
        .map(|r| TrainRunView {
            id: r.id.to_string(),
            stage: r.stage.as_str().to_owned(),
            status: r.status,
            requested_at: bb_core::time::rfc3339(r.requested_at),
            started_at: r.started_at.map(bb_core::time::rfc3339),
            finished_at: r.finished_at.map(bb_core::time::rfc3339),
            model_version: r.model_version,
            error: r.error,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bb_core::ids::ModelVersionId;
    use time::OffsetDateTime;

    #[test]
    fn view_reads_the_gate_report() {
        let m = ModelVersion {
            id: ModelVersionId::new(),
            role: StageRole::S4,
            version: "s4@0123456789ab".into(),
            base_checkpoint: "mdeberta-v3-base".into(),
            sha256: json!({"combined": "abc", "files": {}}),
            artefact_prefix: "models/s4/s4@0123456789ab/".into(),
            status: ModelStatus::AwaitingApproval,
            metrics: json!({"gate": {"gate_mode": "provisional", "outcome": "awaiting_approval"}}),
            data_manifest: json!({}),
            teacher_version: None,
            approved_by: None,
            created_at: OffsetDateTime::UNIX_EPOCH,
            promoted_at: None,
            retired_at: None,
        };
        let v = ModelView::from(&m);
        assert_eq!(v.sha256, "abc");
        assert_eq!(v.gate_mode.as_deref(), Some("provisional"));
        assert_eq!(v.gate_outcome.as_deref(), Some("awaiting_approval"));
        assert_eq!(actor(None), audit::actor::system("bb-cli"));
    }
}
