//! Seed data: `source_domain` rows and `crawl_feed` rows from the TOML files
//! under `deploy/seed/` (`fetch.seed_dir`). Applying is idempotent: a second
//! run updates what the files own and never re-enables something a human
//! switched off.

use std::path::Path;

use bb_core::enums::ReputationTier;
use bb_core::jobs::Seed;
use bb_core::{Error, Result};
use bb_db::repo;
use bb_db::repo::source::DomainSeed;
use bb_db::Env;
use serde::{Deserialize, Serialize};

use crate::fetch::canon;

/// File with the `source_domain` seed rows.
pub const DOMAINS_FILE: &str = "source_domains.toml";
/// File with the `crawl_feed` seed rows.
pub const FEEDS_FILE: &str = "crawl_feeds.toml";

/// What `apply` did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SeedReport {
    /// Files read.
    pub files: Vec<String>,
    /// Domains inserted.
    pub domains_inserted: u64,
    /// Domains updated.
    pub domains_updated: u64,
    /// Feeds inserted.
    pub feeds_inserted: u64,
    /// Feeds whose interval was updated.
    pub feeds_updated: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DomainsFile {
    #[serde(default)]
    domain: Vec<DomainEntry>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DomainEntry {
    domain: String,
    reputation: String,
    #[serde(default)]
    weight: Option<f32>,
    #[serde(default)]
    independence_group: Option<String>,
    #[serde(default)]
    min_delay_ms: Option<i32>,
    #[serde(default)]
    strict: bool,
    #[serde(default)]
    daily_cap: Option<i32>,
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default)]
    notes: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FeedsFile {
    #[serde(default)]
    feed: Vec<FeedEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FeedEntry {
    connector: String,
    seed: Seed,
    interval_hours: f64,
    #[serde(default = "yes")]
    enabled: bool,
}

/// One `crawl_feed` seed row.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedSeed {
    /// Connector name.
    pub connector: String,
    /// The seed.
    pub seed: Seed,
    /// Seconds between runs.
    pub interval_secs: f64,
    /// Initial `enabled` value (applied on insert only).
    pub enabled: bool,
}

/// Default source weight of a reputation tier, used when the file gives
/// none. The values are starting points for section 04 to tune.
#[must_use]
pub fn default_weight(tier: ReputationTier) -> f32 {
    match tier {
        ReputationTier::Primary => 1.0,
        ReputationTier::Research | ReputationTier::Journalism => 0.9,
        ReputationTier::Reference => 0.8,
        ReputationTier::Unknown => 0.5,
        ReputationTier::Crowd => 0.3,
    }
}

/// Parses `source_domains.toml`.
pub fn parse_domains(text: &str, default_delay_ms: i32) -> Result<Vec<DomainSeed>> {
    let file: DomainsFile =
        toml::from_str(text).map_err(|e| Error::invalid(format!("{DOMAINS_FILE}: {e}")))?;
    let mut out = Vec::with_capacity(file.domain.len());
    for d in file.domain {
        let domain = d.domain.trim().to_ascii_lowercase();
        if domain.is_empty() || canon::registrable_domain_of_host(&domain) != domain {
            return Err(Error::invalid(format!(
                "{DOMAINS_FILE}: {domain:?} is not a registrable domain"
            )));
        }
        if canon::is_excluded_domain(&domain) {
            return Err(Error::invalid(format!(
                "{DOMAINS_FILE}: {domain} is on the excluded list"
            )));
        }
        let reputation: ReputationTier = d.reputation.parse()?;
        let min_delay_ms = d.min_delay_ms.unwrap_or(default_delay_ms);
        if min_delay_ms < 100 {
            return Err(Error::invalid(format!(
                "{DOMAINS_FILE}: {domain}: min_delay_ms below 100"
            )));
        }
        out.push(DomainSeed {
            independence_group: d.independence_group.unwrap_or_else(|| domain.clone()),
            domain,
            reputation,
            weight: d
                .weight
                .unwrap_or_else(|| default_weight(reputation))
                .clamp(0.0, 1.0),
            min_delay_ms,
            strict: d.strict,
            daily_cap: d.daily_cap,
            enabled: d.enabled,
            notes: d.notes,
        });
    }
    Ok(out)
}

/// Parses `crawl_feeds.toml`.
pub fn parse_feeds(text: &str) -> Result<Vec<FeedSeed>> {
    let file: FeedsFile =
        toml::from_str(text).map_err(|e| Error::invalid(format!("{FEEDS_FILE}: {e}")))?;
    let mut out = Vec::with_capacity(file.feed.len());
    for f in file.feed {
        // Also rejects NaN.
        #[allow(clippy::neg_cmp_op_on_partial_ord)]
        if !(f.interval_hours >= 0.25) {
            return Err(Error::invalid(format!(
                "{FEEDS_FILE}: {}: interval_hours below 0.25",
                f.connector
            )));
        }
        out.push(FeedSeed {
            connector: f.connector,
            seed: f.seed,
            interval_secs: f.interval_hours * 3600.0,
            enabled: f.enabled,
        });
    }
    Ok(out)
}

async fn read_optional(path: &Path) -> Result<Option<String>> {
    match tokio::fs::read_to_string(path).await {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::invalid(format!("{}: {e}", path.display()))),
    }
}

/// Applies the seed files in `seed_dir`. A missing file is skipped.
pub async fn apply(env: &Env, seed_dir: &Path) -> Result<SeedReport> {
    let mut report = SeedReport::default();
    let default_delay = i32::try_from(env.cfg.fetch.default_delay_ms).unwrap_or(i32::MAX);
    let domains = match read_optional(&seed_dir.join(DOMAINS_FILE)).await? {
        Some(text) => {
            report.files.push(DOMAINS_FILE.to_owned());
            parse_domains(&text, default_delay)?
        }
        None => Vec::new(),
    };
    let feeds = match read_optional(&seed_dir.join(FEEDS_FILE)).await? {
        Some(text) => {
            report.files.push(FEEDS_FILE.to_owned());
            parse_feeds(&text)?
        }
        None => Vec::new(),
    };
    // Both files are parsed before anything is written: a typo in one does
    // not leave the other half applied.
    let mut tx = bb_db::begin(&env.pool).await?;
    for d in &domains {
        if repo::source::upsert_domain_seed(&mut tx, d).await? {
            report.domains_inserted += 1;
        } else {
            report.domains_updated += 1;
        }
    }
    for f in &feeds {
        let seed = serde_json::to_value(&f.seed)?;
        if repo::crawl::upsert_feed(&mut tx, &f.connector, &seed, f.interval_secs, f.enabled)
            .await?
        {
            report.feeds_inserted += 1;
        } else {
            report.feeds_updated += 1;
        }
    }
    bb_db::commit(tx).await?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_parse() {
        let text = r#"
            [[domain]]
            domain = "musicbrainz.org"
            reputation = "reference"
            min_delay_ms = 1100

            [[domain]]
            domain = "metal-archives.com"
            reputation = "crowd"
            strict = true
            daily_cap = 2000
            enabled = false
        "#;
        let d = parse_domains(text, 5000).unwrap();
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].min_delay_ms, 1100);
        assert_eq!(d[0].independence_group, "musicbrainz.org");
        assert!(d[1].strict && !d[1].enabled);
        assert_eq!(d[1].min_delay_ms, 5000);
    }

    #[test]
    fn bad_domains_are_refused() {
        assert!(parse_domains(
            "[[domain]]\ndomain = \"www.example.org\"\nreputation = \"unknown\"\n",
            5000
        )
        .is_err());
        assert!(parse_domains(
            "[[domain]]\ndomain = \"example.org\"\nreputation = \"nonsense\"\n",
            5000
        )
        .is_err());
        assert!(parse_domains(
            "[[domain]]\ndomain = \"example.org\"\nreputation = \"unknown\"\nextra = 1\n",
            5000
        )
        .is_err());
    }

    #[test]
    fn feeds_parse() {
        let text = r#"
            [[feed]]
            connector = "news"
            seed = { type = "feed", url = "https://example.org/feed.xml" }
            interval_hours = 6

            [[feed]]
            connector = "musicbrainz"
            seed = { type = "dump", file = "artist.tar.xz" }
            interval_hours = 168
            enabled = false
        "#;
        let f = parse_feeds(text).unwrap();
        assert_eq!(f.len(), 2);
        assert_eq!(
            f[0].seed,
            Seed::Feed {
                url: "https://example.org/feed.xml".into()
            }
        );
        assert!((f[1].interval_secs - 604_800.0).abs() < 1e-6);
        assert!(!f[1].enabled);
    }
}
