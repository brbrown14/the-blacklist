//! `model_version`: the model registry (G-16, G-17).

use bb_core::enums::{ModelStatus, StageRole};
use bb_core::ids::{ModelVersionId, StaffId};
use bb_core::inference::load::StageArtefact;
use bb_core::version::ModelVersions;
use bb_core::{Error, Result};
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{channels, Conn, DbResultExt};

const COLS: &str = "id, role, version, base_checkpoint, sha256, artefact_prefix, status::text AS status, metrics, \
                    data_manifest, teacher_version, approved_by, created_at, promoted_at, retired_at";

#[derive(Debug, sqlx::FromRow)]
struct Row {
    id: Uuid,
    role: String,
    version: String,
    base_checkpoint: String,
    sha256: Value,
    artefact_prefix: String,
    status: String,
    metrics: Value,
    data_manifest: Value,
    teacher_version: Option<String>,
    approved_by: Option<Uuid>,
    created_at: OffsetDateTime,
    promoted_at: Option<OffsetDateTime>,
    retired_at: Option<OffsetDateTime>,
}

/// One row of `model_version`.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelVersion {
    /// Primary key.
    pub id: ModelVersionId,
    /// Stage or `scorer`.
    pub role: StageRole,
    /// `<stage>@<hash[:12]>`.
    pub version: String,
    /// Base checkpoint (listed in `deploy/models.lock`).
    pub base_checkpoint: String,
    /// `{"combined": "<hex>", "files": {"model.fp32.onnx": "<hex>", …}}`.
    pub sha256: Value,
    /// Key prefix in the `models` bucket.
    pub artefact_prefix: String,
    /// Registry status.
    pub status: ModelStatus,
    /// Training metrics and the promotion-gate report.
    pub metrics: Value,
    /// IDs and hashes of the training rows.
    pub data_manifest: Value,
    /// Teacher that produced the labels.
    pub teacher_version: Option<String>,
    /// Owner approval, when promotion needed one.
    pub approved_by: Option<StaffId>,
    /// Registration time.
    pub created_at: OffsetDateTime,
    /// Promotion time.
    pub promoted_at: Option<OffsetDateTime>,
    /// Retirement time.
    pub retired_at: Option<OffsetDateTime>,
}

impl ModelVersion {
    /// The combined artefact hash (`sha256.combined`), empty when absent.
    #[must_use]
    pub fn combined_sha256(&self) -> String {
        self.sha256
            .get("combined")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }

    /// What the loader needs to fetch and verify this version.
    #[must_use]
    pub fn artefact(&self) -> StageArtefact {
        StageArtefact {
            role: self.role,
            version: self.version.clone(),
            prefix: self.artefact_prefix.clone(),
            sha256: self.combined_sha256(),
        }
    }
}

impl TryFrom<Row> for ModelVersion {
    type Error = Error;

    fn try_from(r: Row) -> Result<Self> {
        Ok(Self {
            id: ModelVersionId(r.id),
            role: r.role.parse()?,
            version: r.version,
            base_checkpoint: r.base_checkpoint,
            sha256: r.sha256,
            artefact_prefix: r.artefact_prefix,
            status: r.status.parse()?,
            metrics: r.metrics,
            data_manifest: r.data_manifest,
            teacher_version: r.teacher_version,
            approved_by: r.approved_by.map(StaffId),
            created_at: r.created_at,
            promoted_at: r.promoted_at,
            retired_at: r.retired_at,
        })
    }
}

/// A model to register as a candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct NewModelVersion {
    /// Stage or `scorer`.
    pub role: StageRole,
    /// `<stage>@<hash[:12]>`.
    pub version: String,
    /// Base checkpoint.
    pub base_checkpoint: String,
    /// Artefact hashes (`combined` + `files`).
    pub sha256: Value,
    /// Key prefix in the `models` bucket.
    pub artefact_prefix: String,
    /// `metrics.json`.
    pub metrics: Value,
    /// Data manifest.
    pub data_manifest: Value,
    /// Teacher version, when there was one.
    pub teacher_version: Option<String>,
}

/// Registers a candidate. Registering the same version twice is a no-op that
/// returns the existing row's ID (training is deterministic per manifest).
pub async fn insert_candidate(conn: &mut Conn, m: &NewModelVersion) -> Result<ModelVersionId> {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO model_version (id, role, version, base_checkpoint, sha256, artefact_prefix, metrics, data_manifest, teacher_version)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (version) DO UPDATE SET version = EXCLUDED.version
         RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(m.role.as_str())
    .bind(&m.version)
    .bind(&m.base_checkpoint)
    .bind(&m.sha256)
    .bind(&m.artefact_prefix)
    .bind(&m.metrics)
    .bind(&m.data_manifest)
    .bind(&m.teacher_version)
    .fetch_one(conn)
    .await
    .db()?;
    Ok(ModelVersionId(id))
}

/// One model by version stamp.
pub async fn get_by_version(conn: &mut Conn, version: &str) -> Result<Option<ModelVersion>> {
    let row: Option<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM model_version WHERE version = $1"
    )))
    .bind(version)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(ModelVersion::try_from).transpose()
}

/// Models, newest first, optionally filtered.
pub async fn list(
    conn: &mut Conn,
    role: Option<StageRole>,
    status: Option<ModelStatus>,
    limit: i64,
) -> Result<Vec<ModelVersion>> {
    let rows: Vec<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM model_version
         WHERE ($1::text IS NULL OR role = $1) AND ($2::text IS NULL OR status = $2::model_status)
         ORDER BY created_at DESC LIMIT $3"
    )))
    .bind(role.map(|r| r.as_str()))
    .bind(status.map(|s| s.as_str()))
    .bind(limit.clamp(1, 1000))
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(ModelVersion::try_from).collect()
}

/// The active model of every stage that has one.
pub async fn active(conn: &mut Conn) -> Result<Vec<ModelVersion>> {
    let rows: Vec<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM model_version WHERE status = 'active' ORDER BY role"
    )))
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(ModelVersion::try_from).collect()
}

/// The active model of one stage.
pub async fn active_for(conn: &mut Conn, role: StageRole) -> Result<Option<ModelVersion>> {
    let row: Option<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM model_version WHERE status = 'active' AND role = $1"
    )))
    .bind(role.as_str())
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(ModelVersion::try_from).transpose()
}

/// Version stamps of the active chain stages (`s1` … `s6`), as recorded in
/// the registry (not necessarily what a given worker has loaded).
pub async fn active_versions(conn: &mut Conn) -> Result<ModelVersions> {
    let mut v = ModelVersions::new();
    for m in active(conn).await? {
        if m.role != StageRole::Scorer {
            v.set(m.role, m.version);
        }
    }
    Ok(v)
}

/// Sets the status of a model that is not active (`candidate` →
/// `awaiting_approval` / `rejected`, …). Activation goes through
/// [`activate`].
pub async fn set_status(
    conn: &mut Conn,
    version: &str,
    status: ModelStatus,
    approved_by: Option<StaffId>,
) -> Result<bool> {
    if status == ModelStatus::Active {
        return Err(Error::Invalid(
            "use models::activate to make a model active".into(),
        ));
    }
    let n = sqlx::query(
        "UPDATE model_version
         SET status = $2::model_status,
             approved_by = COALESCE($3, approved_by),
             retired_at = CASE WHEN $2 = 'retired' THEN now() ELSE retired_at END
         WHERE version = $1 AND status <> 'active'",
    )
    .bind(version)
    .bind(status.as_str())
    .bind(approved_by.map(|s| s.0))
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Merges a JSON object into `metrics` (the promotion-gate report).
pub async fn merge_metrics(conn: &mut Conn, version: &str, patch: &Value) -> Result<()> {
    sqlx::query("UPDATE model_version SET metrics = metrics || $2 WHERE version = $1")
        .bind(version)
        .bind(patch)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Promotion and rollback: retires the stage's current active model, makes
/// `version` active and issues `NOTIFY model_promoted, '<stage>'`. Run inside
/// a transaction. Returns the version that was active before, if any.
pub async fn activate(
    conn: &mut Conn,
    version: &str,
    approved_by: Option<StaffId>,
) -> Result<Option<String>> {
    let target = get_by_version(conn, version)
        .await?
        .ok_or_else(|| Error::NotFound(format!("model {version}")))?;
    if target.status == ModelStatus::Active {
        return Ok(Some(target.version));
    }
    if target.status == ModelStatus::Rejected {
        return Err(Error::Conflict(format!(
            "model {version} was rejected and cannot be activated"
        )));
    }
    let previous: Option<String> = sqlx::query_scalar(
        "UPDATE model_version SET status = 'retired', retired_at = now()
         WHERE role = $1 AND status = 'active' RETURNING version",
    )
    .bind(target.role.as_str())
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    sqlx::query(
        "UPDATE model_version
         SET status = 'active', promoted_at = now(), retired_at = NULL, approved_by = COALESCE($2, approved_by)
         WHERE version = $1",
    )
    .bind(version)
    .bind(approved_by.map(|s| s.0))
    .execute(&mut *conn)
    .await
    .db()?;
    crate::notify(conn, channels::MODEL_PROMOTED, target.role.as_str()).await?;
    Ok(previous)
}

/// Artefacts of the active chain stages, for the loader.
pub async fn active_artefacts(conn: &mut Conn) -> Result<Vec<StageArtefact>> {
    Ok(active(conn)
        .await?
        .iter()
        .map(ModelVersion::artefact)
        .collect())
}

/// Whether a SHA-256 appears among any registered model's artefact hashes.
pub async fn knows_hash(conn: &mut Conn, sha256_hex: &str) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM model_version m
           WHERE m.sha256 ->> 'combined' = $1
              OR EXISTS (SELECT 1 FROM jsonb_each_text(COALESCE(m.sha256 -> 'files', '{}'::jsonb)) f WHERE f.value = $1))",
    )
    .bind(sha256_hex.to_ascii_lowercase())
    .fetch_one(conn)
    .await
    .db()
}
