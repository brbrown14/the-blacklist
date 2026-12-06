//! `audit_log`: the append-only, hash-chained event stream
//! (`docs/05-review-moderation/audit-log.md`).
//!
//! ```text
//! canonical = JCS({ "id", "at" (RFC 3339 UTC, microseconds), "actor", "action",
//!                   "target_type", "target_id", "payload" })
//! hash      = SHA-256( prev_hash || canonical )
//! ```

use bb_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use crate::{Conn, DbResultExt};

/// Advisory-lock key that serialises appends (`pg_advisory_xact_lock`).
const AUDIT_LOCK_KEY: &str = "hashtextextended('bb_audit_log', 0)";

/// Genesis `prev_hash`: 32 zero bytes.
pub const GENESIS: [u8; 32] = [0u8; 32];

/// Actor strings.
pub mod actor {
    use bb_core::ids::StaffId;

    /// `staff:<id>`.
    #[must_use]
    pub fn staff(id: StaffId) -> String {
        format!("staff:{id}")
    }

    /// `system:<component>`.
    #[must_use]
    pub fn system(component: &str) -> String {
        format!("system:{component}")
    }

    /// An anonymous member of the public.
    pub const PUBLIC: &str = "public";
}

/// An event to append.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditEntry {
    /// `staff:<id>`, `system:<component>` or `public`.
    pub actor: String,
    /// Action name, e.g. `assessment.publish`.
    pub action: String,
    /// Target type, e.g. `assessment`.
    pub target_type: Option<String>,
    /// Target ID (a UUID, or a public reference).
    pub target_id: Option<String>,
    /// `{before, after, reason, request_id, ip_hash, entity_id}`; changed
    /// fields only, no contact data, no free text from the public.
    pub payload: Value,
}

impl AuditEntry {
    /// An entry with an empty payload.
    pub fn new(actor: impl Into<String>, action: impl Into<String>) -> Self {
        Self {
            actor: actor.into(),
            action: action.into(),
            target_type: None,
            target_id: None,
            payload: json!({}),
        }
    }

    /// Sets the target.
    #[must_use]
    pub fn target(mut self, target_type: &str, target_id: impl ToString) -> Self {
        self.target_type = Some(target_type.to_owned());
        self.target_id = Some(target_id.to_string());
        self
    }

    /// Sets the payload.
    #[must_use]
    pub fn payload(mut self, payload: Value) -> Self {
        self.payload = payload;
        self
    }
}

/// One stored row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct AuditRow {
    /// Chain order.
    pub id: i64,
    /// Transaction timestamp.
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    /// Actor.
    pub actor: String,
    /// Action.
    pub action: String,
    /// Target type.
    pub target_type: Option<String>,
    /// Target ID.
    pub target_id: Option<String>,
    /// Payload.
    pub payload: Value,
    /// Hash of the previous row.
    #[serde(with = "hex_bytes")]
    pub prev_hash: Vec<u8>,
    /// Hash of this row.
    #[serde(with = "hex_bytes")]
    pub hash: Vec<u8>,
}

mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        hex::decode(s).map_err(serde::de::Error::custom)
    }
}

/// `YYYY-MM-DDTHH:MM:SS.ffffffZ`.
fn at_micros(at: OffsetDateTime) -> String {
    let at = at.to_offset(time::UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}Z",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        at.microsecond()
    )
}

/// The canonical (RFC 8785) form of a row.
pub fn canonical(
    id: i64,
    at: OffsetDateTime,
    actor: &str,
    action: &str,
    target_type: Option<&str>,
    target_id: Option<&str>,
    payload: &Value,
) -> Result<String> {
    let v = json!({
        "id": id,
        "at": at_micros(at),
        "actor": actor,
        "action": action,
        "target_type": target_type,
        "target_id": target_id,
        "payload": payload,
    });
    serde_jcs::to_string(&v).map_err(|e| Error::Internal(format!("canonical JSON: {e}")))
}

/// `SHA-256(prev_hash || canonical)`.
#[must_use]
pub fn chain_hash(prev_hash: &[u8], canonical: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(prev_hash);
    h.update(canonical.as_bytes());
    h.finalize().into()
}

/// Appends an event inside the caller's transaction and returns its `id`.
/// Appends are serialised with a transaction-level advisory lock.
pub async fn append(conn: &mut Conn, entry: &AuditEntry) -> Result<i64> {
    sqlx::query(crate::dynsql(&format!(
        "SELECT pg_advisory_xact_lock({AUDIT_LOCK_KEY})"
    )))
    .execute(&mut *conn)
    .await
    .db()?;
    let prev: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT hash FROM audit_log ORDER BY id DESC LIMIT 1")
            .fetch_optional(&mut *conn)
            .await
            .db()?;
    let prev = prev.unwrap_or_else(|| GENESIS.to_vec());
    // Postgres keeps microseconds, so `at` read back later is identical.
    let (id, at): (i64, OffsetDateTime) =
        sqlx::query_as("SELECT nextval('audit_log_id_seq'), date_trunc('microseconds', now())")
            .fetch_one(&mut *conn)
            .await
            .db()?;
    let canon = canonical(
        id,
        at,
        &entry.actor,
        &entry.action,
        entry.target_type.as_deref(),
        entry.target_id.as_deref(),
        &entry.payload,
    )?;
    let hash = chain_hash(&prev, &canon);
    sqlx::query(
        "INSERT INTO audit_log (id, at, actor, action, target_type, target_id, payload, prev_hash, hash)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(id)
    .bind(at)
    .bind(&entry.actor)
    .bind(&entry.action)
    .bind(&entry.target_type)
    .bind(&entry.target_id)
    .bind(&entry.payload)
    .bind(&prev)
    .bind(&hash[..])
    .execute(conn)
    .await
    .db()?;
    Ok(id)
}

/// Rows with `id > after_id`, in chain order.
pub async fn page(conn: &mut Conn, after_id: i64, limit: i64) -> Result<Vec<AuditRow>> {
    sqlx::query_as(
        "SELECT id, at, actor, action, target_type, target_id, payload, prev_hash, hash
         FROM audit_log WHERE id > $1 ORDER BY id LIMIT $2",
    )
    .bind(after_id)
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()
}

/// Rows for one target, newest first (history panels, exports by entity).
pub async fn for_target(
    conn: &mut Conn,
    target_type: &str,
    target_id: &str,
    limit: i64,
) -> Result<Vec<AuditRow>> {
    sqlx::query_as(
        "SELECT id, at, actor, action, target_type, target_id, payload, prev_hash, hash
         FROM audit_log WHERE target_type = $1 AND target_id = $2 ORDER BY id DESC LIMIT $3",
    )
    .bind(target_type)
    .bind(target_id)
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()
}

/// Rows in a time range, in chain order (exports).
pub async fn in_range(
    conn: &mut Conn,
    from: OffsetDateTime,
    to: OffsetDateTime,
    after_id: i64,
    limit: i64,
) -> Result<Vec<AuditRow>> {
    sqlx::query_as(
        "SELECT id, at, actor, action, target_type, target_id, payload, prev_hash, hash
         FROM audit_log WHERE at >= $1 AND at < $2 AND id > $3 ORDER BY id LIMIT $4",
    )
    .bind(from)
    .bind(to)
    .bind(after_id)
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()
}

/// Outcome of a verification pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerifyReport {
    /// Rows checked.
    pub rows: u64,
    /// Last row checked.
    pub last_id: i64,
    /// First row whose hash or link is wrong; `None` = the chain is intact.
    pub first_bad_id: Option<i64>,
}

impl VerifyReport {
    /// Whether the chain verified.
    #[must_use]
    pub const fn ok(&self) -> bool {
        self.first_bad_id.is_none()
    }
}

/// Checks one row against the hash of the row before it.
pub fn verify_row(row: &AuditRow, expected_prev: &[u8]) -> Result<bool> {
    if row.prev_hash != expected_prev {
        return Ok(false);
    }
    let canon = canonical(
        row.id,
        row.at,
        &row.actor,
        &row.action,
        row.target_type.as_deref(),
        row.target_id.as_deref(),
        &row.payload,
    )?;
    Ok(chain_hash(&row.prev_hash, &canon)[..] == row.hash[..])
}

/// Recomputes the chain for rows with `id > from_id` (at most `max_rows`).
/// Starting mid-chain trusts the hash of row `from_id`.
pub async fn verify(conn: &mut Conn, from_id: i64, max_rows: u64) -> Result<VerifyReport> {
    let mut prev: Vec<u8> = if from_id <= 0 {
        GENESIS.to_vec()
    } else {
        let h: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT hash FROM audit_log WHERE id <= $1 ORDER BY id DESC LIMIT 1",
        )
        .bind(from_id)
        .fetch_optional(&mut *conn)
        .await
        .db()?;
        h.unwrap_or_else(|| GENESIS.to_vec())
    };
    let mut report = VerifyReport {
        rows: 0,
        last_id: from_id.max(0),
        first_bad_id: None,
    };
    loop {
        let rows = page(conn, report.last_id, 2000).await?;
        if rows.is_empty() {
            break;
        }
        for row in rows {
            if !verify_row(&row, &prev)? {
                report.first_bad_id = Some(row.id);
                return Ok(report);
            }
            prev.clone_from(&row.hash);
            report.rows += 1;
            report.last_id = row.id;
            if report.rows >= max_rows {
                return Ok(report);
            }
        }
    }
    Ok(report)
}

/// `(id, hash)` of the newest row, for the daily off-box anchor.
pub async fn head(conn: &mut Conn) -> Result<Option<(i64, Vec<u8>)>> {
    sqlx::query_as("SELECT id, hash FROM audit_log ORDER BY id DESC LIMIT 1")
        .fetch_optional(conn)
        .await
        .db()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_is_sorted_and_stable() {
        let at = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
        let c = canonical(
            7,
            at,
            "system:test",
            "x.y",
            Some("entity"),
            None,
            &json!({"b": 1, "a": [true, null]}),
        )
        .unwrap();
        assert_eq!(
            c,
            r#"{"action":"x.y","actor":"system:test","at":"2023-11-14T22:13:20.000000Z","id":7,"payload":{"a":[true,null],"b":1},"target_id":null,"target_type":"entity"}"#
        );
        let h1 = chain_hash(&GENESIS, &c);
        let h2 = chain_hash(&GENESIS, &c);
        assert_eq!(h1, h2);
        assert_ne!(h1, chain_hash(&h1, &c));
    }
}
