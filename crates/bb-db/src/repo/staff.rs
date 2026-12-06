//! `staff_user`: who may use the admin console and in which role
//! (`docs/05-review-moderation/authn-authz.md`).
//!
//! OIDC proves identity; this table answers "what may they do" (R-01). The
//! row is loaded on every admin request, so deactivating a user or changing
//! a role takes effect at once.

use bb_core::enums::StaffRole;
use bb_core::ids::StaffId;
use bb_core::{Error, Result};
use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use super::review::etag_sql;
use crate::{Conn, DbResultExt};

fn cols() -> String {
    format!(
        "id, oidc_sub, email, display_name, role::text AS role, active, created_at, updated_at, last_login_at, {} AS etag",
        etag_sql("updated_at")
    )
}

#[derive(Debug, sqlx::FromRow)]
struct Row {
    id: Uuid,
    oidc_sub: String,
    email: Option<String>,
    display_name: Option<String>,
    role: String,
    active: bool,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
    last_login_at: Option<OffsetDateTime>,
    etag: String,
}

/// One row of `staff_user`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StaffUser {
    /// Primary key.
    pub id: StaffId,
    /// OIDC subject.
    pub oidc_sub: String,
    /// E-mail from the provider.
    pub email: Option<String>,
    /// Name shown in the console.
    pub display_name: Option<String>,
    /// Role.
    pub role: StaffRole,
    /// Inactive users are refused on their next request.
    pub active: bool,
    /// Creation time.
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Last change (`ETag` source).
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    /// Last successful login.
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_login_at: Option<OffsetDateTime>,
    /// `ETag` for `If-Match`.
    pub etag: String,
}

impl TryFrom<Row> for StaffUser {
    type Error = Error;

    fn try_from(r: Row) -> Result<Self> {
        Ok(Self {
            id: StaffId(r.id),
            oidc_sub: r.oidc_sub,
            email: r.email,
            display_name: r.display_name,
            role: r.role.parse()?,
            active: r.active,
            created_at: r.created_at,
            updated_at: r.updated_at,
            last_login_at: r.last_login_at,
            etag: r.etag,
        })
    }
}

/// A staff user to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewStaff {
    /// OIDC subject (unique).
    pub oidc_sub: String,
    /// E-mail.
    pub email: Option<String>,
    /// Display name.
    pub display_name: Option<String>,
    /// Role.
    pub role: StaffRole,
}

/// One staff user by ID.
pub async fn get(conn: &mut Conn, id: StaffId) -> Result<Option<StaffUser>> {
    let row: Option<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {} FROM staff_user WHERE id = $1",
        cols()
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(StaffUser::try_from).transpose()
}

/// One staff user by ID, locked `FOR UPDATE`.
pub async fn lock(conn: &mut Conn, id: StaffId) -> Result<Option<StaffUser>> {
    let row: Option<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {} FROM staff_user WHERE id = $1 FOR UPDATE",
        cols()
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(StaffUser::try_from).transpose()
}

/// One staff user by OIDC subject.
pub async fn get_by_sub(conn: &mut Conn, oidc_sub: &str) -> Result<Option<StaffUser>> {
    let row: Option<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {} FROM staff_user WHERE oidc_sub = $1",
        cols()
    )))
    .bind(oidc_sub)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(StaffUser::try_from).transpose()
}

/// Every staff user, admins first.
pub async fn list(conn: &mut Conn) -> Result<Vec<StaffUser>> {
    let rows: Vec<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {} FROM staff_user ORDER BY array_position(ARRAY['admin','reviewer','viewer'], role::text), created_at",
        cols()
    )))
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(StaffUser::try_from).collect()
}

/// Creates a staff user. `Conflict` when the subject already exists.
pub async fn insert(conn: &mut Conn, s: &NewStaff) -> Result<StaffUser> {
    let sub = s.oidc_sub.trim();
    if sub.is_empty() {
        return Err(Error::Invalid("oidc_sub must not be empty".into()));
    }
    let row: Row = sqlx::query_as(crate::dynsql(&format!(
        "INSERT INTO staff_user (id, oidc_sub, email, display_name, role)
         VALUES ($1, $2, $3, $4, $5::staff_role)
         RETURNING {}",
        cols()
    )))
    .bind(Uuid::now_v7())
    .bind(sub)
    .bind(&s.email)
    .bind(&s.display_name)
    .bind(s.role.as_str())
    .fetch_one(conn)
    .await
    .db()?;
    StaffUser::try_from(row)
}

/// Changes role and/or the active flag. `None` leaves a column as it is.
pub async fn set_role_active(
    conn: &mut Conn,
    id: StaffId,
    role: Option<StaffRole>,
    active: Option<bool>,
) -> Result<StaffUser> {
    let row: Option<Row> = sqlx::query_as(crate::dynsql(&format!(
        "UPDATE staff_user
         SET role = COALESCE($2::staff_role, role), active = COALESCE($3, active), updated_at = clock_timestamp()
         WHERE id = $1
         RETURNING {}",
        cols()
    )))
    .bind(id.0)
    .bind(role.map(|r| r.as_str()))
    .bind(active)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(StaffUser::try_from)
        .transpose()?
        .ok_or_else(|| Error::NotFound(format!("staff user {id}")))
}

/// Records a successful login and refreshes the profile fields the provider
/// sent. Does not touch `updated_at`, so open console tabs keep their `ETag`.
pub async fn record_login(
    conn: &mut Conn,
    id: StaffId,
    email: Option<&str>,
    display_name: Option<&str>,
    at: OffsetDateTime,
) -> Result<()> {
    sqlx::query(
        "UPDATE staff_user
         SET last_login_at = $2, email = COALESCE($3, email), display_name = COALESCE($4, display_name)
         WHERE id = $1",
    )
    .bind(id.0)
    .bind(at)
    .bind(email)
    .bind(display_name)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Number of active users holding any of `roles`.
pub async fn count_active(conn: &mut Conn, roles: &[StaffRole]) -> Result<i64> {
    let roles: Vec<String> = roles.iter().map(|r| r.as_str().to_owned()).collect();
    sqlx::query_scalar("SELECT count(*) FROM staff_user WHERE active AND role::text = ANY($1)")
        .bind(&roles)
        .fetch_one(conn)
        .await
        .db()
}

/// Number of active admins other than `except` (last-admin protection).
pub async fn count_other_active_admins(conn: &mut Conn, except: StaffId) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM staff_user WHERE active AND role = 'admin' AND id <> $1",
    )
    .bind(except.0)
    .fetch_one(conn)
    .await
    .db()
}
