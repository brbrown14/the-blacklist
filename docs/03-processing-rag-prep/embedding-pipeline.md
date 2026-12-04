# Embedding pipeline

Computes a dense vector for each chunk with bge-m3 on the CPU `embed` server and stores it as `halfvec(1024)`. Since G-18 the same job also runs **S1**, the chain's relevance gate, on the new chunks, so that new relevant evidence about a band triggers its analysis within minutes (`../04-analysis-engine/temporal-tracking.md` §1).

Server build, flags, pooling and model files are in `../00-system-architecture/model-serving.md`. Index parameters are in `../01-foundation-data-model/schema.md` (F-01).

## Flow

```mermaid
sequenceDiagram
  participant Q as embed queue (concurrency 1)
  participant H as chunk.embed handler
  participant G as CPU model gate
  participant S as embed server
  participant DB as Postgres
  Q->>H: lease {chunk_ids ≤ 64, target}
  H->>DB: SELECT id, text, heading_path, doc title WHERE still pending
  loop sub-batches of 16
    H->>G: wait while a rerank is in progress
    H->>S: POST /v1/embeddings {input: [16 strings]}
    S-->>H: 16 × 1024 floats
    H->>H: validate, L2-normalise, convert to f16
  end
  H->>H: S1 (in-process ort, GPU FP32 or CPU INT8 by GPU mode) on new chunks that have a mention
  H->>DB: UPDATE chunk SET embedding, embed_model, embed_status; INSERT chunk_relevance (one transaction)
  H->>Q: analysis.run (trigger new_evidence) for entities with p_relevant ≥ θ₁ (debounced)
```

## Input format

Format `i1`:

```
{document title}
{heading_path}

{chunk.text}
```

- Empty title or heading lines are omitted.
- No instruction prefix: bge-m3 does not use one for passages or queries.
- Truncated to 8,192 tokens by the server's context; with 512-token chunks plus a short header this limit is never reached. Inputs over 1,000 tokens are logged as anomalies.
- The format identifier is part of the version stamp: `embed_model = bge-m3@<sha256[:12]>#i1`. Changing the header format is a re-embed, exactly like changing the model. Query embeddings in section 04 must carry the same stamp; retrieval refuses to query with a mismatched stamp.

## Batching

| Level | Size | Why |
|---|---|---|
| Job | ≤ 64 chunk IDs | One lease (10 min) comfortably covers 64 chunks even at 5 chunks/s (13 s) with gate waits; small enough that a retry loses little |
| HTTP request | 16 inputs | Keeps one request to 1–3 s, which is the granularity at which embedding yields to reranking; larger requests gain no throughput on 4 threads |
| DB write | whole job | One `UPDATE … FROM (VALUES …)`; 64 half-vectors are about 130 KB |

Chunks in a job are sorted by `token_count` before sub-batching so each request has similar lengths and padding waste is small.

## Validation before storing

| Check | On failure |
|---|---|
| Response has one vector per input, in order | Whole job `Retry` |
| Dimension = 1024 | Whole job `Dead` (wrong model loaded); alert |
| All values finite | That chunk skipped and counted |
| L2 norm > 1e-6 before normalisation | That chunk skipped and counted |
| After normalisation, norm within 1 ± 1e-3 | Programming error; job `Dead` |
| Model name reported by `/v1/models` matches config (the file hash itself is checked against `deploy/models.lock` when the server starts) | Handler refuses to run; alert. Checked once per job. |

Values are converted f32 → f16 with round-to-nearest. A chunk skipped three times is set to `embed_status = 'deferred'` and reported; it remains retrievable by full-text and mention recall.

## Throughput

| Quantity | Value |
|---|---|
| Rate on 4 threads of the i7-6800K (AVX2) | 5–15 chunks/s for ~500-token chunks (source plan estimate; **measured in Phase 0 task 0.8**) |
| Per day at full duty | 430k–1.3M chunks |
| Initial corpus of 2M chunks | 1.5–4.5 days of continuous CPU |
| Steady state (new documents) | Tens of thousands of chunks per day: minutes to an hour |
| Short chunks (posts, profile fields) | Several times faster; throughput scales roughly with total tokens |

Quantisation of the bge-m3 GGUF (`Q8_0` vs `F16`) trades speed for fidelity; the Phase 0 parity check (cosine ≥ 0.99 against reference vectors) decides which is used.

## Backlog ordering

Embedding capacity is finite and the initial backlog lasts days, so order matters: the chunks most likely to be evidence are embedded first.

Priority of a `chunk.embed` job (the maximum over its chunks; `doc.chunk` groups chunks of similar priority into the same job):

| Condition on the chunk | Priority |
|---|---|
| Its document is `about`, or it mentions, an entity with a pending public analysis request | 75 |
| From a `research` or `journalism` domain **and** `lexicon_hits > 0` | 65 |
| `lexicon_hits > 0` | 60 |
| Mentions an entity that has a T2+ assessment, or is within one hop of a T3/T4 entity | 55 |
| Mentions an `in_scope` entity | 40 |
| Anything else | 15 |

Within a priority the queue serves older jobs first. The queue's age promotion (`../01-foundation-data-model/job-queue.md`) stops low-priority chunks from waiting for ever.

### Backfill sweeper

`doc.chunk` enqueues embed jobs directly, but jobs can be lost to `dead`, and deferred chunks can become eligible. `maint.embed_backfill` runs every 10 minutes:

1. If fewer than `embed.max_ready_jobs` (200) `chunk.embed` jobs are ready, select pending chunks that have no live job, ordered by `lexicon_hits DESC, id`, up to the difference × 64.
2. Cut into batches of 64 in that order and enqueue with a deterministic `dedup_key`.
3. Under the volume filter, re-evaluate up to 50,000 `deferred` chunks per run (a chunk becomes eligible when it gains a mention through `maint.mention_backfill` or a lexicon hit through `maint.lexicon_recount`).

Capping ready jobs keeps the `job` table small during the initial multi-day backlog: the backlog lives in `chunk.embed_status`, not in millions of job rows.

## Yielding to reranks

Embedding and reranking are both 4-thread CPU model servers on a 12-thread host that also runs Postgres. Running both flat out starves Postgres and slows analysis, whose reranks are on the critical path of `analysis.run` (with the transformer chain, the rerank is the largest step per band). Rule from `../00-system-architecture/architecture.md`: embedding backfill yields.

Mechanism — `CpuModelGate` in `bb-core::inference`, shared by handlers in the worker process:

```rust
pub struct CpuModelGate { /* tokio::sync::watch<u32> counting active reranks */ }
impl CpuModelGate {
    pub fn rerank_guard(&self) -> RerankGuard;      // held by section 04 around each /v1/rerank call
    pub async fn wait_clear(&self, max: Duration);  // awaited by chunk.embed before each sub-batch
}
```

- `chunk.embed` calls `wait_clear(120 s)` before every HTTP sub-batch. A rerank lasts 10–25 s, so embedding pauses for that long and resumes; an in-flight sub-batch (1–3 s) is allowed to finish.
- The 120 s bound prevents starvation by back-to-back reranks: after it, one sub-batch runs regardless.
- The job heartbeats while waiting, so the lease does not expire.
- Jobs at priority ≥ 70 (public demand) do **not** yield: they are part of someone's pending analysis.
- If workers are ever split across processes, the gate is replaced by a Postgres advisory lock with the same interface.

Expected cost: the chain makes analysis take seconds per band, so analysis is now paced by new evidence and crawl politeness rather than by model time, and each run still costs 10–25 s of rerank. How much time embedding loses depends on how many runs there are; the old estimate of 10–20% assumed one run every 1–3 minutes around the clock and is an upper bound until measured (estimate; `bb_embed_gate_wait_seconds`).

## S1 and triggering analysis

After the vectors are computed, and in the same job, S1 (relevance gate, `../04-analysis-engine/claim-extraction.md`) scores each new chunk for each entity mentioned in it (confidence ≥ 0.60), using that entity's target card. S1 runs in-process through `ort` on whichever provider the GPU mode allows (GPU FP32 in `inference` mode, CPU INT8 otherwise); it is a cheap batched call (estimate: under a second per 64-chunk job on the GPU, a few seconds on the CPU). Scores go to `chunk_relevance` with the S1 `model_version`, so `analysis.run` does not score the same chunk again. On the CPU, S1 uses the chain's own thread pool (`[chain].cpu_threads`); the `CpuModelGate` below still guards only the llama.cpp servers.

Triggers ([temporal-tracking.md](../04-analysis-engine/temporal-tracking.md) §1), whatever the entity's tier or schedule:

| Condition | Job |
|---|---|
| New chunk mentions E **and** `p_relevant ≥ θ₁` | `analysis.run` for E, priority 45, `trigger = "new_evidence"` |
| New chunk mentions E but S1 is below `θ₁` | none now; the next scheduled run picks it up, costing only S1 for that chunk |
| No S1 model is active yet (before the first chain models are trained) | the pre-chain rule: chunks with `lexicon_hits > 0` or an `about` document trigger `analysis.run` at priority 45 |

`run_at = now + 30 min` and `dedup_key = analysis.run:<entity_id>`, so a burst of documents about one band produces one run after the burst has been embedded, not one per chunk. A duplicate raises an existing job's priority (public demand at 70+ is not lowered). Deferred chunks (volume filter below) are not scored until they are embedded.

## Volume filter above 5M chunks

From the source plan: if chunk volume grows past about 5M, embed only what is likely to matter. Vectors and the HNSW index are the largest RAM consumers; text and `tsv` are cheap.

| Setting `embed.filter` | Behaviour |
|---|---|
| `off` | Embed everything |
| `auto` (default) | Off while `count(chunk) ≤ 5,000,000`; on above |
| `on` | Always |

When on, a **new** chunk is embedded only if at least one holds, else it is stored with `embed_status = 'deferred'`:

1. it has a `chunk_mention` with confidence ≥ 0.50, or
2. `lexicon_hits > 0`, or
3. its document is `about` any entity, or
4. its domain's reputation is `research` or `journalism`.

Deferred chunks keep their text, `tsv` and mentions, so full-text recall still reaches them, and they are promoted by the sweeper when they become eligible. Existing vectors are not removed when the filter turns on. Before it turns on automatically, an alert fires at 4M chunks so the choice (filter, more RAM, or lower snapshot/chunk retention) is made deliberately.

## Re-embedding on a model or format change

Follows the procedure in `../01-foundation-data-model/migrations.md`:

```mermaid
flowchart LR
  a["Migration: add embedding_next halfvec(1024)"] --> b["Start embed server with new model<br/>(or new input format)"]
  b --> c["bb-cli pipeline reembed<br/>enqueues chunk.embed target=next"]
  c --> d["Build second HNSW index CONCURRENTLY"]
  d --> e["Eval: retrieval recall on the reference set,<br/>old vs new"]
  e -->|ok| f["Swap columns + config stamp<br/>in one transaction, restart worker"]
  e -->|worse| g["Drop embedding_next, keep old"]
  f --> h["Next release: drop old column and index"]
```

| Point | Detail |
|---|---|
| Duration | Same as the initial backfill: 1.5–4.5 days for 2M chunks, in priority order |
| Only one embed server | New documents arriving during the re-embed are embedded **with the new model into `embedding_next`** and are invisible to kNN until the swap; they remain reachable by full-text and mentions. If that gap is not acceptable, run a second `embed` container temporarily (needs 2 GB more RAM and halves throughput). |
| Disk and RAM | Two vector columns and two indexes for the duration: about +10 GB. Check headroom first. |
| Different dimension | Needs a new column type; same procedure with `halfvec(n)` |
| Stamp | Queries switch to the new stamp at the swap; `analysis_run` rows record which stamp served them |

## Operations

| Command | Purpose |
|---|---|
| `bb-cli pipeline embed-status` | Counts by `embed_status`, backlog by priority band, current rate, ETA |
| `bb-cli pipeline embed-backfill --now` | Run the sweeper immediately |
| `bb-cli pipeline reembed --target next [--resume]` | Start or resume a re-embed |
| `bb-cli pipeline embed-check --sample 1000` | Re-embed a sample and compare with stored vectors (cosine ≥ 0.995 expected with f16); detects a silently changed model or pooling |

Alerts (defined in section 08): backlog of priority ≥ 60 chunks older than 6 h; rate under 3 chunks/s for 30 min while the queue is non-empty; any `Dead` embed job; `embed-check` failure.

## Tests

| Test | Checks |
|---|---|
| Handler with a fake `Embedder` | Idempotent re-run; skips already-embedded chunks; partial failure leaves the rest pending |
| S1 trigger with a fake classifier | A chunk over `θ₁` for E enqueues one `analysis.run` (`new_evidence`, 45); one under `θ₁` enqueues nothing; `chunk_relevance` rows carry the S1 version; works with the CPU provider |
| Validation | Wrong dimension, NaN, zero vector, short response each take the specified path |
| Normalisation | Stored vectors have unit norm within f16 tolerance |
| Gate | Embedding pauses while a rerank guard is held and resumes after; the 120 s bound holds; priority ≥ 70 does not wait |
| Sweeper | Never enqueues a chunk that has a live job; respects `max_ready_jobs`; promotes eligible deferred chunks |
| Filter | Each of the four conditions embeds; none defers |
| Contract test against the real server (Phase 0, then nightly) | 20 fixed sentences, cosine ≥ 0.99 against reference vectors |
