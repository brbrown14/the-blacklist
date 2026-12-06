//! Database access: connection pools, migrations, repositories and the queue.
//!
//! **SQL lives only in this crate.** Other crates use the functions in
//! [`repo`] and [`queue`] and never name `sqlx`; the handful of types they
//! need to hold are re-exported here ([`PgPool`], [`Conn`], [`Tx`]).
//!
//! Conventions:
//!
//! - Every repository function takes `conn: &mut Conn` and returns
//!   `bb_core::Result<T>`. A caller with a pool uses [`acquire`]; a caller
//!   that needs atomicity uses [`begin`] / [`commit`] and passes `&mut *tx`.
//! - Queries are runtime-checked (`sqlx::query` / `query_as` with
//!   `#[derive(FromRow)]` rows), not `query!` macros: the macros need a
//!   `.sqlx/` cache generated against a live database, which did not exist
//!   when this code was written. Moving to the macros is a mechanical
//!   follow-up once the schema is up (`cargo sqlx prepare --workspace`).
//! - Postgres enums are bound as text with a cast (`$1::entity_kind`) and
//!   read back as `col::text`, then parsed with the `FromStr` of the
//!   matching `bb_core::enums` type.
//! - IDs are bound with `id.as_uuid()` / `id.0`.

#![forbid(unsafe_code)]

pub mod env;
pub mod pool;
pub mod queue;
pub mod repo;

use bb_core::{Error, Result};

pub use env::Env;
pub use pgvector::HalfVector;
pub use sqlx::postgres::PgPool;

/// A single connection; what every repository function takes.
pub type Conn = sqlx::PgConnection;
/// An open transaction. `&mut *tx` is a `&mut Conn`.
pub type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;
/// A connection checked out of a pool. `&mut *conn` is a `&mut Conn`.
pub type PoolConn = sqlx::pool::PoolConnection<sqlx::Postgres>;

const SERVICE: &str = "postgres";

/// Marks SQL assembled at run time as safe to execute. Every caller builds
/// its text from constants in this crate (column lists, fixed fragments);
/// values always travel as bind parameters, never in the string.
pub(crate) fn dynsql(sql: &str) -> sqlx::AssertSqlSafe<&str> {
    sqlx::AssertSqlSafe(sql)
}

/// Maps a `sqlx` error to the workspace error type.
#[must_use]
pub fn map_sqlx_error(e: sqlx::Error) -> Error {
    match &e {
        sqlx::Error::RowNotFound => Error::NotFound("row".into()),
        sqlx::Error::Database(db) => {
            let code = db.code().map(|c| c.to_string()).unwrap_or_default();
            let msg = db.message().to_owned();
            match code.as_str() {
                // unique_violation, exclusion_violation
                "23505" | "23P01" => Error::Conflict(msg),
                // foreign_key, not_null, check, string too long, bad text representation
                "23503" | "23502" | "23514" | "22001" | "22P02" => Error::Invalid(msg),
                // insufficient_privilege
                "42501" => Error::Forbidden(msg),
                // serialization_failure, deadlock_detected, lock_not_available, query_canceled,
                // admin shutdown, too many connections
                "40001" | "40P01" | "55P03" | "57014" | "57P01" | "53300" => {
                    Error::upstream(SERVICE, msg)
                }
                _ => Error::Internal(format!("database error {code}: {msg}")),
            }
        }
        sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::Io(_)
        | sqlx::Error::Tls(_) => Error::upstream(SERVICE, e),
        sqlx::Error::ColumnDecode { .. }
        | sqlx::Error::Decode(_)
        | sqlx::Error::ColumnNotFound(_) => Error::Internal(format!("row decode: {e}")),
        _ => Error::Internal(format!("database: {e}")),
    }
}

/// `.db()` on any `Result<T, sqlx::Error>`.
pub trait DbResultExt<T> {
    /// Converts the error with [`map_sqlx_error`].
    fn db(self) -> Result<T>;
}

impl<T> DbResultExt<T> for std::result::Result<T, sqlx::Error> {
    fn db(self) -> Result<T> {
        self.map_err(map_sqlx_error)
    }
}

/// Checks a connection out of the pool.
pub async fn acquire(pool: &PgPool) -> Result<PoolConn> {
    pool.acquire().await.db()
}

/// Starts a transaction.
pub async fn begin(pool: &PgPool) -> Result<Tx<'static>> {
    pool.begin().await.db()
}

/// Commits a transaction.
pub async fn commit(tx: Tx<'_>) -> Result<()> {
    tx.commit().await.db()
}

/// Rolls a transaction back (dropping it does the same).
pub async fn rollback(tx: Tx<'_>) -> Result<()> {
    tx.rollback().await.db()
}

/// Parses a `col::text` value into one of the `bb_core::enums` types.
pub fn parse_enum<T: std::str::FromStr<Err = Error>>(value: &str) -> Result<T> {
    value.parse()
}

/// `NOTIFY <channel>, '<payload>'`, delivered when the surrounding
/// transaction commits.
pub async fn notify(conn: &mut Conn, channel: &str, payload: &str) -> Result<()> {
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(channel)
        .bind(payload)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Notification channels.
pub mod channels {
    /// A job was enqueued; payload = queue name.
    pub const JOB: &str = "bb_job";
    /// The desired or actual GPU mode changed; payload = `desired` or `actual`.
    pub const GPU_MODE: &str = "bb_gpu_mode";
    /// A model was promoted or rolled back; payload = stage.
    pub const MODEL_PROMOTED: &str = "model_promoted";
    /// Public data changed; payload = entity ID (or empty for "everything").
    pub const PUBLIC_INVALIDATE: &str = "bb_public_invalidate";
    /// The published lexicon changed; payload = version.
    pub const LEXICON: &str = "bb_lexicon";
    /// Aliases changed enough to rebuild the mention automaton.
    pub const ALIASES: &str = "bb_aliases";
}
