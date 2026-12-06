//! Shared domain types, taxonomy, configuration, errors and inference traits.
//!
//! `bb-core` depends on no other workspace crate. It holds the types, enums,
//! config, errors and inference traits that more than one crate needs.
//!
//! Contracts: `docs/00-system-architecture/cross-cutting-contracts.md`.

#![forbid(unsafe_code)]

pub mod card;
pub mod config;
pub mod enums;
pub mod error;
pub mod ids;
pub mod inference;
pub mod jobs;
pub mod objects;
pub mod taxonomy;
pub mod telemetry;
pub mod text;
pub mod time;
pub mod version;

pub use config::Config;
pub use error::{Error, Result};
pub use jobs::JobOutcome;
pub use taxonomy::Tier;
pub use time::{Clock, FixedClock, SystemClock};

/// Workspace semver, recorded as `pipeline_version` on runs and assessments.
pub const PIPELINE_VERSION: &str = env!("CARGO_PKG_VERSION");
