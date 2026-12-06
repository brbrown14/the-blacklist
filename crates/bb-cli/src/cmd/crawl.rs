//! `bb-cli crawl …` and `bb-cli seed …`: operator entry points into section
//! 02 (`bb_connectors::ops`).

use std::path::PathBuf;

use bb_connectors::ops;
use bb_core::ids::EntityId;
use bb_core::jobs::Seed;
use clap::Subcommand;

use super::{parse_ts, print_json, Ctx};

/// `crawl` sub-commands.
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Connectors with their state (enabled, access basis, limits).
    Connectors,
    /// Per-domain crawl state, budgets, breakers and pauses.
    Status {
        /// Accepted for compatibility; the report covers every connector.
        #[arg(long)]
        connector: Option<String>,
    },
    /// Start a discovery for one connector. Give exactly one of `--dump`,
    /// `--listing`, `--query`, `--feed`, `--entity`.
    Seed {
        /// Connector name (`musicbrainz`, `discogs`, `wikidata`, …).
        #[arg(long, alias = "connector")]
        source: String,
        /// Dump file name or URL.
        #[arg(long)]
        dump: Option<String>,
        /// Listing key.
        #[arg(long)]
        listing: Option<String>,
        /// Search query.
        #[arg(long)]
        query: Option<String>,
        /// Feed URL.
        #[arg(long)]
        feed: Option<String>,
        /// Entity ID.
        #[arg(long)]
        entity: Option<uuid::Uuid>,
        /// Run in this process instead of queueing a job.
        #[arg(long)]
        now: bool,
    },
    /// Queue fetches for one entity from every connector (or one).
    Fetch {
        /// Entity ID.
        #[arg(long)]
        entity: uuid::Uuid,
        /// Only this connector.
        #[arg(long)]
        connector: Option<String>,
    },
    /// Fetch one URL through the normal gate (robots, limits, snapshot).
    Url {
        /// The URL.
        url: String,
        /// Entity the document is about.
        #[arg(long)]
        entity: Option<uuid::Uuid>,
        /// Connector to parse it with (default: by domain).
        #[arg(long)]
        connector: Option<String>,
        /// Run in this process instead of queueing a job.
        #[arg(long)]
        now: bool,
    },
    /// Stop fetching from a domain.
    Pause {
        /// Registrable domain.
        #[arg(long)]
        domain: String,
        /// Hours; without it the pause lasts until `crawl resume`.
        #[arg(long)]
        hours: Option<u32>,
        /// Why.
        #[arg(long, default_value = "operator")]
        reason: String,
    },
    /// Lift a domain pause.
    Resume {
        /// Registrable domain.
        #[arg(long)]
        domain: String,
    },
    /// Re-parse stored snapshots of a connector (after a parser fix).
    Reparse {
        /// Connector name.
        #[arg(long)]
        connector: String,
        /// Only documents fetched since (RFC 3339 or YYYY-MM-DD).
        #[arg(long)]
        since: Option<String>,
        /// Most documents.
        #[arg(long)]
        limit: Option<u64>,
    },
    /// Crawl priority of an entity, or recompute all priorities.
    Priority {
        /// Entity to explain.
        #[arg(long)]
        entity: Option<uuid::Uuid>,
        /// Accepted for compatibility; an entity is always explained.
        #[arg(long)]
        explain: bool,
        /// Recompute every entity's priority now.
        #[arg(long, conflicts_with = "entity")]
        recompute: bool,
    },
    /// Record a live response as a replay fixture for a connector's tests.
    Record {
        /// Connector name.
        #[arg(long)]
        connector: String,
        /// URL to record.
        #[arg(long = "ref", alias = "url")]
        reference: String,
        /// Fixture tag.
        #[arg(long)]
        tag: Option<String>,
        /// Fixture directory.
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// The news search queries derived from the lexicon; `--apply` stores them.
    NewsQueries {
        /// Write them as crawl feeds.
        #[arg(long)]
        apply: bool,
    },
    /// One small fetch per enabled connector, in this process: proves egress,
    /// robots handling and snapshot storage end to end.
    Smoke,
}

/// `seed` sub-commands.
#[derive(Debug, Subcommand)]
pub enum SeedCmd {
    /// Apply the reference seed files: source domains, crawl feeds and the
    /// lexicon. Idempotent.
    Reference {
        /// Seed directory.
        #[arg(long, default_value = "deploy/seed")]
        dir: PathBuf,
    },
}

fn one_seed(
    dump: Option<String>,
    listing: Option<String>,
    query: Option<String>,
    feed: Option<String>,
    entity: Option<uuid::Uuid>,
) -> anyhow::Result<Seed> {
    let mut seeds = Vec::new();
    if let Some(file) = dump {
        seeds.push(Seed::Dump {
            file,
            checkpoint: None,
        });
    }
    if let Some(key) = listing {
        seeds.push(Seed::Listing { key });
    }
    if let Some(text) = query {
        seeds.push(Seed::Query { text, lang: None });
    }
    if let Some(url) = feed {
        seeds.push(Seed::Feed { url });
    }
    if let Some(id) = entity {
        seeds.push(Seed::Entity {
            entity_id: EntityId(id),
        });
    }
    anyhow::ensure!(
        seeds.len() == 1,
        "give exactly one of --dump, --listing, --query, --feed, --entity"
    );
    Ok(seeds.remove(0))
}

/// Runs a `crawl` command.
pub async fn run(cmd: Cmd, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    match cmd {
        Cmd::Connectors => print_json(&ops::connectors(&env).await?),
        Cmd::Status { connector: _ } => print_json(&ops::status(&env).await?),
        Cmd::Seed {
            source,
            dump,
            listing,
            query,
            feed,
            entity,
            now,
        } => {
            let seed = one_seed(dump, listing, query, feed, entity)?;
            if now {
                print_json(&ops::seed_now(&env, &source, seed).await?)
            } else {
                print_json(&ops::seed(&env, &source, seed).await?)
            }
        }
        Cmd::Fetch { entity, connector } => {
            print_json(&ops::fetch_entity(&env, EntityId(entity), connector.as_deref()).await?)
        }
        Cmd::Url {
            url,
            entity,
            connector,
            now,
        } => {
            let entity = entity.map(EntityId);
            if now {
                print_json(&ops::url_now(&env, &url, entity, connector.as_deref()).await?)
            } else {
                print_json(&ops::url(&env, &url, entity, connector.as_deref()).await?)
            }
        }
        Cmd::Pause {
            domain,
            hours,
            reason,
        } => print_json(&ops::pause(&env, &domain, hours, &reason).await?),
        Cmd::Resume { domain } => print_json(&ops::resume(&env, &domain).await?),
        Cmd::Reparse {
            connector,
            since,
            limit,
        } => {
            let since = since.as_deref().map(parse_ts).transpose()?;
            print_json(&ops::reparse(&env, &connector, since, limit).await?)
        }
        Cmd::Priority {
            entity: Some(entity),
            ..
        } => print_json(&ops::priority_explain(&env, EntityId(entity)).await?),
        Cmd::Priority {
            recompute: true, ..
        } => {
            let n = ops::priority_recompute(&env, true).await?;
            println!("{n} entities re-prioritised");
            Ok(())
        }
        Cmd::Priority { .. } => anyhow::bail!("give --entity <id> or --recompute"),
        Cmd::Record {
            connector,
            reference,
            tag,
            dir,
        } => print_json(
            &ops::record(&env, &connector, &reference, tag.as_deref(), dir.as_deref()).await?,
        ),
        Cmd::NewsQueries { apply } => print_json(&ops::news_queries(&env, apply).await?),
        Cmd::Smoke => smoke(&env).await,
    }
}

/// Fetches `https://example.org/` through the generic connector. One URL is
/// enough to exercise DNS, the SSRF guard, robots, the rate limiter and the
/// snapshot store; per-connector checks need real entities and are part of
/// the Phase 1 acceptance list.
async fn smoke(env: &bb_db::Env) -> anyhow::Result<()> {
    let report = ops::url_now(env, "https://example.org/", None, Some("generic_html")).await?;
    print_json(&report)?;
    println!("smoke fetch completed");
    Ok(())
}

/// Runs a `seed` command.
pub async fn run_seed(cmd: SeedCmd, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    match cmd {
        SeedCmd::Reference { dir } => {
            let domains = ops::seed_apply(&env, Some(&dir)).await?;
            let lexicon_file = dir.join("lexicon.toml");
            let lexicon = if lexicon_file.exists() {
                Some(bb_pipeline::seed::apply_lexicon(&env, &lexicon_file).await?)
            } else {
                None
            };
            print_json(&serde_json::json!({ "sources": domains, "lexicon": lexicon }))
        }
    }
}
