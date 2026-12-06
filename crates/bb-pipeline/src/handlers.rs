//! Job handlers of the pipeline. Each is a thin adapter from a payload to
//! the module that does the work; all of them are idempotent.

use std::fmt::Debug;
use std::time::Duration;

use async_trait::async_trait;
use bb_core::jobs::{ChunkEmbed, DocChunk, ErResolve, JobOutcome, MaintPayload};
use bb_core::Result;
use bb_db::queue::{JobCtx, JobHandler};
use bb_db::Env;

use crate::doc::DocOutcome;
use crate::{doc, embed, er, maint};

/// Delay before a job retries because a prerequisite is not there yet.
const NOT_READY_RETRY: Duration = Duration::from_secs(30);

/// Attempt from which a missing parsed-text artefact is final.
const MISSING_ARTEFACT_ATTEMPTS: i16 = 3;

fn outcome<T: Debug>(ctx: &JobCtx, result: Result<T>) -> JobOutcome {
    match result {
        Ok(report) => {
            tracing::debug!(kind = %ctx.kind, job = %ctx.job_id, ?report, "job done");
            JobOutcome::Done
        }
        Err(e) => {
            if e.is_retryable() {
                tracing::warn!(kind = %ctx.kind, job = %ctx.job_id, error = %e, "job failed, will retry");
            } else {
                tracing::error!(kind = %ctx.kind, job = %ctx.job_id, error = %e, "job failed");
            }
            JobOutcome::from_error(&e)
        }
    }
}

/// `er.resolve`
#[derive(Debug, Clone)]
pub struct ErResolveHandler(pub Env);

#[async_trait]
impl JobHandler for ErResolveHandler {
    type Payload = ErResolve;

    async fn handle(&self, ctx: &JobCtx, payload: ErResolve) -> JobOutcome {
        if let Some(entity_id) = payload.entity_id {
            return outcome(ctx, er::resolve_entity(&self.0, entity_id).await);
        }
        match &payload.batch {
            Some(batch) => outcome(ctx, er::resolve_batch(&self.0, ctx, batch).await),
            None => JobOutcome::dead("er.resolve payload names neither an entity nor a batch"),
        }
    }
}

/// `doc.chunk`
#[derive(Debug, Clone)]
pub struct DocChunkHandler(pub Env);

#[async_trait]
impl JobHandler for DocChunkHandler {
    type Payload = DocChunk;

    async fn handle(&self, ctx: &JobCtx, payload: DocChunk) -> JobOutcome {
        match doc::process_doc(&self.0, Some(ctx), payload.doc_id).await {
            Ok(DocOutcome::Done(_) | DocOutcome::Skipped(_)) => JobOutcome::Done,
            Ok(DocOutcome::NotReady(reason)) => JobOutcome::retry_after(NOT_READY_RETRY, reason),
            Ok(DocOutcome::Missing) => {
                if ctx.attempt >= MISSING_ARTEFACT_ATTEMPTS || ctx.is_last_attempt() {
                    JobOutcome::dead("parsed_text_missing")
                } else {
                    JobOutcome::retry_after(NOT_READY_RETRY, "parsed text artefact not found yet")
                }
            }
            Err(e) => outcome::<()>(ctx, Err(e)),
        }
    }
}

/// `chunk.embed`
#[derive(Debug, Clone)]
pub struct ChunkEmbedHandler(pub Env);

#[async_trait]
impl JobHandler for ChunkEmbedHandler {
    type Payload = ChunkEmbed;

    async fn handle(&self, ctx: &JobCtx, payload: ChunkEmbed) -> JobOutcome {
        if payload.chunk_ids.is_empty() {
            return JobOutcome::Done;
        }
        if payload.chunk_ids.len() > ChunkEmbed::MAX_IDS {
            return JobOutcome::dead(format!(
                "chunk.embed with {} chunk IDs (max {})",
                payload.chunk_ids.len(),
                ChunkEmbed::MAX_IDS
            ));
        }
        match embed::run(&self.0, ctx, &payload).await {
            Ok(stats) if stats.interrupted => {
                JobOutcome::retry_after(Duration::from_secs(5), "worker shutting down")
            }
            other => outcome(ctx, other),
        }
    }
}

/// `maint.mention_backfill`
#[derive(Debug, Clone)]
pub struct MentionBackfillHandler(pub Env);

#[async_trait]
impl JobHandler for MentionBackfillHandler {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, payload: MaintPayload) -> JobOutcome {
        outcome(ctx, maint::mention_backfill(&self.0, ctx, &payload).await)
    }
}

/// `maint.embed_backfill`
#[derive(Debug, Clone)]
pub struct EmbedBackfillHandler(pub Env);

#[async_trait]
impl JobHandler for EmbedBackfillHandler {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        outcome(ctx, maint::embed_backfill(&self.0, ctx).await)
    }
}

/// `maint.lexicon_recount`
#[derive(Debug, Clone)]
pub struct LexiconRecountHandler(pub Env);

#[async_trait]
impl JobHandler for LexiconRecountHandler {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, payload: MaintPayload) -> JobOutcome {
        outcome(ctx, maint::lexicon_recount(&self.0, ctx, &payload).await)
    }
}

/// `maint.alias_automaton`
#[derive(Debug, Clone)]
pub struct AliasAutomatonHandler(pub Env);

#[async_trait]
impl JobHandler for AliasAutomatonHandler {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        outcome(ctx, maint::alias_automaton(&self.0).await)
    }
}

/// `maint.boilerplate`
#[derive(Debug, Clone)]
pub struct BoilerplateHandler(pub Env);

#[async_trait]
impl JobHandler for BoilerplateHandler {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        outcome(ctx, maint::boilerplate(&self.0, ctx).await)
    }
}
