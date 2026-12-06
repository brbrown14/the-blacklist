//! Typed configuration (`docs/01-foundation-data-model/config-and-secrets.md`).
//!
//! Layers, lowest to highest: compiled defaults (`Default` impls) →
//! `config/default.toml` → `config/<profile>.toml` → environment (`BB_…`,
//! `__` for nesting) → the sops-decrypted secrets file (YAML, on tmpfs).
//!
//! Loaded once, validated at start; an unknown key is an error and a failed
//! validation lists every problem.
//!
//! Ownership of the section files (edit only your own):
//!
//! | File | Sections | Owner |
//! |---|---|---|
//! | `base.rs` | database, object_store, queue, worker, inference, chain, gpu, scorer, review, telemetry, secrets | 01 |
//! | `ingest.rs` | fetch, connectors | 02 |
//! | `pipeline.rs` | pipeline | 03 |
//! | `analysis.rs` | analysis, rules | 04 |
//! | `learning.rs` | teacher, train | 07 |
//! | `api.rs` | api | 06 |
//! | `admin.rs` | oidc, admin | 05 |

use std::path::{Path, PathBuf};

use figment::providers::{Env, Format, Toml, Yaml};
use figment::Figment;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

mod admin;
mod analysis;
mod api;
mod base;
mod ingest;
mod learning;
mod pipeline;
mod secret;

pub use self::admin::*;
pub use self::analysis::*;
pub use self::api::*;
pub use self::base::*;
pub use self::ingest::*;
pub use self::learning::*;
pub use self::pipeline::*;
pub use self::secret::Secret;

/// Environment variable that selects the profile.
pub const ENV_PROFILE: &str = "BB_PROFILE";
/// Environment variable that points at the config directory.
pub const ENV_CONFIG_DIR: &str = "BB_CONFIG_DIR";
/// Environment variable that points at the decrypted secrets file.
pub const ENV_SECRETS_FILE: &str = "BB_SECRETS_FILE";
/// Where the sops-decrypted secrets land in containers.
pub const DEFAULT_SECRETS_FILE: &str = "/run/secrets/bb.yaml";

/// Deployment profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    /// Local development: replay fetch, CPU chain, teacher stub allowed.
    #[default]
    Dev,
    /// Evaluation harness: fixed clock and seeds, database `bb_eval`, no
    /// outbound fetch.
    Eval,
    /// Private single-owner deployment (G-13): as `prod`, captcha may be off,
    /// review-after mode allowed.
    Personal,
    /// Public deployment: everything on.
    Prod,
}

impl Profile {
    /// File stem of the profile's TOML file.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Eval => "eval",
            Self::Personal => "personal",
            Self::Prod => "prod",
        }
    }

    /// Whether this profile runs against real third-party sites and data.
    #[must_use]
    pub const fn is_live(&self) -> bool {
        matches!(self, Self::Personal | Self::Prod)
    }
}

impl std::str::FromStr for Profile {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "dev" => Ok(Self::Dev),
            "eval" => Ok(Self::Eval),
            "personal" => Ok(Self::Personal),
            "prod" => Ok(Self::Prod),
            other => Err(Error::Invalid(format!("unknown profile: {other}"))),
        }
    }
}

/// The whole configuration tree.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Deployment profile (`BB_PROFILE`).
    pub profile: Profile,
    /// `[database]`
    pub database: DatabaseConfig,
    /// `[object_store]`
    pub object_store: ObjectStoreConfig,
    /// `[queue]`
    pub queue: QueueConfig,
    /// `[worker]`
    pub worker: WorkerConfig,
    /// `[fetch]`
    pub fetch: FetchConfig,
    /// `[connectors.<name>]`
    pub connectors: ConnectorsConfig,
    /// `[pipeline]`
    pub pipeline: PipelineConfig,
    /// `[inference.embed]`, `[inference.rerank]`
    pub inference: InferenceConfig,
    /// `[chain]`
    pub chain: ChainConfig,
    /// `[gpu.schedule]`
    pub gpu: GpuConfig,
    /// `[teacher]`
    pub teacher: TeacherConfig,
    /// `[train]`
    pub train: TrainConfig,
    /// `[review]`
    pub review: ReviewConfig,
    /// `[rules]`
    pub rules: RulesConfig,
    /// `[analysis]`
    pub analysis: AnalysisConfig,
    /// `[scorer]`
    pub scorer: ScorerConfig,
    /// `[api]`
    pub api: ApiConfig,
    /// `[oidc]`
    pub oidc: OidcConfig,
    /// `[admin]`
    pub admin: AdminConfig,
    /// `[telemetry]`
    pub telemetry: TelemetryConfig,
    /// `secrets:` from the decrypted secrets file.
    pub secrets: Secrets,
}

/// Where a loaded config came from, for `bb-cli config check`.
#[derive(Debug, Clone)]
pub struct ConfigSource {
    /// Config directory used.
    pub dir: PathBuf,
    /// Secrets file merged, if one was found.
    pub secrets_file: Option<PathBuf>,
}

impl Config {
    /// Loads and validates the configuration from the environment's profile
    /// and config directory.
    pub fn load() -> Result<Self> {
        Self::load_with_source().map(|(c, _)| c)
    }

    /// As [`Config::load`], also returning where it was read from.
    pub fn load_with_source() -> Result<(Self, ConfigSource)> {
        let dir = PathBuf::from(std::env::var(ENV_CONFIG_DIR).unwrap_or_else(|_| "config".into()));
        let profile: Profile = match std::env::var(ENV_PROFILE) {
            Ok(p) => p.parse()?,
            Err(_) => Profile::default(),
        };
        let secrets_file = std::env::var(ENV_SECRETS_FILE)
            .map(PathBuf::from)
            .ok()
            .or_else(|| {
                let p = PathBuf::from(DEFAULT_SECRETS_FILE);
                p.exists().then_some(p)
            });
        let cfg = Self::load_from(&dir, profile, secrets_file.as_deref(), true)?;
        Ok((cfg, ConfigSource { dir, secrets_file }))
    }

    /// Loads from explicit locations. `use_env = false` ignores `BB_…`
    /// variables (tests).
    pub fn load_from(
        dir: &Path,
        profile: Profile,
        secrets_file: Option<&Path>,
        use_env: bool,
    ) -> Result<Self> {
        let mut fig = Figment::new()
            .merge(Toml::file(dir.join("default.toml")))
            .merge(Toml::file(dir.join(format!("{}.toml", profile.as_str()))));
        if use_env {
            fig = fig.merge(
                Env::prefixed("BB_")
                    .ignore(&["config_dir", "secrets_file"])
                    .split("__"),
            );
        }
        if let Some(path) = secrets_file {
            if !path.exists() {
                return Err(Error::Invalid(format!(
                    "secrets file not found: {}",
                    path.display()
                )));
            }
            fig = fig.merge(Yaml::file(path));
        }
        let mut cfg: Self = fig.extract().map_err(|e| {
            let all: Vec<String> = e.into_iter().map(|one| one.to_string()).collect();
            Error::Invalid(format!("config: {}", all.join("; ")))
        })?;
        cfg.profile = profile;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Checks cross-field rules. Returns every problem at once.
    pub fn validate(&self) -> Result<()> {
        let mut problems = Vec::new();
        self.database.validate(self, &mut problems);
        self.object_store.validate(self, &mut problems);
        self.queue.validate(self, &mut problems);
        self.worker.validate(self, &mut problems);
        self.inference.validate(self, &mut problems);
        self.chain.validate(self, &mut problems);
        self.gpu.validate(self, &mut problems);
        self.scorer.validate(self, &mut problems);
        self.review.validate(self, &mut problems);
        self.telemetry.validate(self, &mut problems);
        self.fetch.validate(self, &mut problems);
        self.connectors.validate(self, &mut problems);
        self.pipeline.validate(self, &mut problems);
        self.analysis.validate(self, &mut problems);
        self.rules.validate(self, &mut problems);
        self.teacher.validate(self, &mut problems);
        self.train.validate(self, &mut problems);
        if problems.is_empty() {
            Ok(())
        } else {
            Err(Error::Invalid(format!(
                "config validation failed:\n  - {}",
                problems.join("\n  - ")
            )))
        }
    }

    /// The extra rules only the API process must meet (`[api]`, `[oidc]`,
    /// `[admin]` and their secrets). Kept out of [`Config::validate`] so the
    /// worker, the CLI and the trainer do not need the session and OIDC
    /// secrets in their secrets files. `bb-api` calls this at start-up;
    /// `bb-cli config check --api` runs it too.
    pub fn validate_api(&self) -> Result<()> {
        let mut problems = Vec::new();
        self.api.validate(self, &mut problems);
        self.oidc.validate(self, &mut problems);
        self.admin.validate(self, &mut problems);
        if problems.is_empty() {
            Ok(())
        } else {
            Err(Error::Invalid(format!(
                "config validation failed (api):\n  - {}",
                problems.join("\n  - ")
            )))
        }
    }

    /// The resolved tree as pretty JSON with secrets masked.
    pub fn redacted_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self).map_err(Into::into)
    }
}

/// Deserialises a list from either an array or a comma-separated string, so
/// that `BB_WORKER__QUEUES=fetch,cpu` works.
pub(crate) fn string_or_seq<'de, D>(d: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    Ok(match OneOrMany::deserialize(d)? {
        OneOrMany::One(s) => s
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect(),
        OneOrMany::Many(v) => v,
    })
}

/// Pushes a problem unless `ok` holds.
pub(crate) fn check(problems: &mut Vec<String>, ok: bool, msg: impl Into<String>) {
    if !ok {
        problems.push(msg.into());
    }
}

/// Whether a string parses as an absolute http(s) URL.
pub(crate) fn is_http_url(s: &str) -> bool {
    url::Url::parse(s)
        .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_validate_in_dev() {
        let cfg = Config::default();
        cfg.validate().unwrap();
        let json = cfg.redacted_json().unwrap();
        assert!(!json.contains("change-me"));
    }

    #[test]
    fn unknown_key_is_an_error() {
        let dir = std::env::temp_dir().join(format!("bb-cfg-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("default.toml"), "[database]\nno_such_key = 1\n").unwrap();
        let err = Config::load_from(&dir, Profile::Dev, None, false).unwrap_err();
        assert!(err.to_string().contains("no_such_key"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prod_refuses_dev_switches() {
        let cfg = Config {
            profile: Profile::Prod,
            ..Config::default()
        };
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("validation failed"));
    }
}
