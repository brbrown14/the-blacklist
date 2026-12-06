//! Processing and RAG preparation: normalisation, entity resolution, chunking,
//! mention tagging and embedding (`docs/03-processing-rag-prep`).
//!
//! The worker calls [`register_handlers`] and [`periodic_jobs`]; `bb-cli`
//! calls the functions in [`ops`] and [`seed`]; the admin API calls
//! `bb_db::repo::er` directly or through [`er::merge`], [`er::undo_merge`]
//! and [`er::split`].

#![forbid(unsafe_code)]

pub mod chunk;
pub mod data;
pub mod doc;
pub mod embed;
pub mod er;
pub mod handlers;
pub mod html;
pub mod langdetect;
pub mod links;
pub mod maint;
pub mod mention;
pub mod normalize;
pub mod ops;
pub mod seed;
pub mod state;
pub mod tokens;
pub mod translit;

use std::time::Duration;

use bb_core::config::Config;
use bb_core::jobs::{kind, priority};
use bb_core::Result;
use bb_db::queue::{HandlerRegistry, Periodic};
use bb_db::Env;

/// How often the embed sweeper runs.
const EMBED_BACKFILL_EVERY: Duration = Duration::from_secs(600);
/// How often new aliases are searched for in old chunks.
const MENTION_BACKFILL_EVERY: Duration = Duration::from_secs(3600);
/// How often the lexicon version is checked for a recount.
const LEXICON_RECOUNT_EVERY: Duration = Duration::from_mins(15);
/// How often per-domain boilerplate is recomputed.
const BOILERPLATE_EVERY: Duration = Duration::from_hours(24);

/// Registers the handlers of `er.resolve`, `doc.chunk`, `chunk.embed` and
/// the pipeline's `maint.*` jobs.
pub fn register_handlers(reg: &mut HandlerRegistry, env: &Env) -> Result<()> {
    let chunk_cfg = &env.cfg.pipeline.chunk;
    if chunk_cfg.target_tokens == 0 || chunk_cfg.max_tokens < chunk_cfg.target_tokens {
        return Err(bb_core::Error::invalid(
            "pipeline.chunk: max_tokens must be at least target_tokens, and both positive",
        ));
    }
    reg.register(kind::ER_RESOLVE, handlers::ErResolveHandler(env.clone()));
    reg.register(kind::DOC_CHUNK, handlers::DocChunkHandler(env.clone()));
    reg.register(kind::CHUNK_EMBED, handlers::ChunkEmbedHandler(env.clone()));
    reg.register(
        kind::MAINT_MENTION_BACKFILL,
        handlers::MentionBackfillHandler(env.clone()),
    );
    reg.register(
        kind::MAINT_EMBED_BACKFILL,
        handlers::EmbedBackfillHandler(env.clone()),
    );
    reg.register(
        kind::MAINT_LEXICON_RECOUNT,
        handlers::LexiconRecountHandler(env.clone()),
    );
    reg.register(
        kind::MAINT_ALIAS_AUTOMATON,
        handlers::AliasAutomatonHandler(env.clone()),
    );
    reg.register(
        kind::MAINT_BOILERPLATE,
        handlers::BoilerplateHandler(env.clone()),
    );
    Ok(())
}

/// The periodic jobs of the pipeline.
#[must_use]
pub fn periodic_jobs(cfg: &Config) -> Vec<Periodic> {
    let rebuild = Duration::from_secs(cfg.pipeline.mention.rebuild_interval_secs.max(600));
    vec![
        Periodic::maint(kind::MAINT_EMBED_BACKFILL, EMBED_BACKFILL_EVERY)
            .with_priority(priority::SCHEDULED),
        Periodic::maint(kind::MAINT_ALIAS_AUTOMATON, rebuild).with_priority(priority::BACKFILL_MAX),
        Periodic::maint(kind::MAINT_MENTION_BACKFILL, MENTION_BACKFILL_EVERY)
            .with_priority(priority::BACKFILL_MIN),
        Periodic::maint(kind::MAINT_LEXICON_RECOUNT, LEXICON_RECOUNT_EVERY)
            .with_priority(priority::BACKFILL_MIN),
        Periodic::maint(kind::MAINT_BOILERPLATE, BOILERPLATE_EVERY),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periodic_kinds_are_distinct() {
        let jobs = periodic_jobs(&Config::default());
        let mut kinds: Vec<&str> = jobs.iter().map(|j| j.kind).collect();
        kinds.sort_unstable();
        kinds.dedup();
        assert_eq!(kinds.len(), jobs.len());
    }
}
