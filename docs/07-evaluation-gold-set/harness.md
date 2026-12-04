# Harness

## Commands

| Command | Purpose |
|---|---|
| `bb-cli eval export-reference --out eval/reference/r<date>` | Export the reference set from `review_action` (and 03 merge decisions) into an immutable snapshot, including the split assignment from `ref_group` / `ref_group_member` ([gold-set-spec.md](gold-set-spec.md)) |
| `bb-cli eval import-reference --ref r<date> [--check]` | Validate files, resolve external IDs to entities in the target database, report unresolved or mismatching rows, coverage shortfalls, cross-split links (leakage warning) |
| `bb-cli eval freeze --ref r<date> --hops 2 --out corpus/<corpus_id>` | Build the frozen corpus from the main database |
| `bb-cli eval restore --corpus <corpus_id>` | Load a frozen corpus into database `bb_eval` |
| `bb-cli eval run --ref r<date> --split val\|train\|test\|ci\|all --models active\|<models.json> [--candidate <stage>@<version>] --provider gpu-fp32\|cpu-int8 --stages all\|retrieve\|chain\|score [--baseline <run_id>]` | Run the pipeline with pinned model versions and write a run directory |
| `bb-cli eval rescore --run <run_id> [--scorer <version>]` | Re-run rules + scorer on a stored run's claims (CPU only, seconds) |
| `bb-cli eval parity --stage <stage> --version <version>` | INT8 vs FP32 argmax agreement on the validation split (P4) |
| `bb-cli eval churn --candidate <stage>@<version>` | Dry-run re-score on the live database, read-only (P5) |
| `bb-cli eval teacher --set teacher-ci --mode recorded\|record\|live` | Run the teacher on a fixed chunk set, for regression-testing teacher prompts |
| `bb-cli eval er --ref r<date>` | Entity-resolution pairs |
| `bb-cli eval export-features --run <run_id>` | Write `features.jsonl` for scorer training |
| `python -m blacklist_eval report <run_dir> [--baseline <run_dir>]` | Metrics and comparison report |
| `python -m blacklist_eval gate <run_dir> --gate ci\|promotion\|release` | Exit non-zero when a gate fails |

All Rust commands run with `BB_PROFILE=eval`, except `eval churn` and `eval export-reference`, which read the main database through a read-only role.

The promotion gate in production is the `model.evaluate` job ([continuous-learning.md](continuous-learning.md)). It calls the same entry points as `eval run`, `eval parity` and `eval churn`, so a gate result from the job and from the command line are the same computation.

## Frozen corpus

Evaluation must be repeatable while the live database keeps changing. A corpus is a point-in-time copy of everything the pipeline reads for the reference bands.

```mermaid
flowchart LR
  main[("main database")] -->|"reference bands + 2 hops of edges"| sel["select entities"]
  sel --> docs["their source_doc (is_latest or pinned), chunk, chunk_mention, embeddings"]
  sel --> grf["entity, alias, external IDs, edge"]
  ref["lexicon_term, source_domain"] --> dump
  docs --> dump["pg_dump -Fd of bb_eval"]
  grf --> dump
  dump --> obj[("exports bucket<br/>eval/corpus/CORPUS_ID/")]
  dump --> man["manifest.json"]
```

- **Contents**: entities within 2 hops of any reference band, with aliases, external IDs and edges; documents `about` or mentioning those entities, including every document version a claim-level reference item points to (they are pinned as evidence); chunks with embeddings and mentions; `lexicon_term`; `source_domain`. No claims, runs or assessments. Assessments of neighbours, which graph propagation needs, are produced inside the eval run (see "Neighbour tiers").
- **Size estimate**: grows with the reference set; at 500 reference bands about 20–40k entities, 50–150k chunks, a 1–3 GB dump.
- **`manifest.json`**: `corpus_id = sha256` over the sorted list of `(content_hash)` of included documents plus the reference snapshot and `embed_model`; row counts per table; `embed_model`; `lexicon_version`; creation time; source database migration version.
- **Snapshots** (raw page bodies) are not copied. Citation validity checks the object's existence in the live `snapshots` bucket by `content_hash`; all documents in a corpus are marked `pinned` in the main database when the corpus is frozen, so they are never evicted.
- A corpus is immutable. The weekly loop freezes a new corpus with each reference snapshot; candidate and active models are always compared on the **same** corpus. Trend lines across corpora are flagged in the report.
- Embedding model change → new corpus (re-embed inside `bb_eval`, new ID).

### Neighbour tiers

Graph features depend on the tiers of neighbouring entities. In an eval run they come from, in order: (1) the reviewed tier when the neighbour is itself a reference band **in the same split** (never across splits); (2) a fixed file `neighbour_tiers.json` frozen with the corpus (published production tiers at freeze time, for other neighbours); (3) "unknown" otherwise. This keeps runs deterministic and stops reviewed tiers of test bands leaking into train features.

## Model versions

There is no LLM on the run-time path (G-15), so there are no recorded or live LLM modes. A run pins every model it uses:

| Input | Default | Notes |
|---|---|---|
| Stage models S1–S6 | `active` rows of `model_version` at run start | Written to `run.json` as `models.json`; `--models <file>` replays an older set exactly |
| Candidate | none | `--candidate s3@…` swaps one stage; all other stages stay at the pinned versions, as in the promotion gate |
| Scorer | active `scorer_version` (or `rules-only`) | `--scorer` on `eval rescore` |
| Hypothesis templates, summary templates, ruleset, lexicon | versions in the corpus and config | stamped in `run.json` |
| Execution provider | `gpu-fp32` on the box; `cpu-int8` in CI | `--provider`; CPU runs load the INT8 files. S6 has no INT8 export and runs FP32 on either provider |

Model files are fetched from the object store by version and checked against the registry hash (and `deploy/models.lock` for base weights) before loading.

### Teacher recorded mode

The teacher (Qwen3-8B on llama.cpp) is the only generative model left, and it runs offline. Its prompts still change, so it keeps a **cassette** layer for regression testing, around `TeacherModel` in `bb-core::inference`, enabled only in the `eval` and `dev` profiles.

| Mode | What happens | Needs GPU | Used for |
|---|---|---|---|
| `recorded` | Every teacher call is looked up in a cassette. A miss is an **error** | no | CI: proves the teacher client, schema validation, quote locator and label mapping still turn the same teacher output into the same `train_label` rows |
| `record` | Calls go to the teacher; request and response are written to the cassette | yes (teacher GPU mode) | A new teacher prompt version or teacher model |
| `live` | Calls go to the teacher; nothing is stored beyond the run output | yes | Exploratory prompt work |

- **`teacher-ci` set**: about 200 fixed chunks: chunks of claim-level reference items in every language with ≥ 30 items, the hard-negative categories, and known teacher failure cases. Fixed in `eval/teacher-ci/chunks.jsonl`, bumped deliberately.
- **Key**: `sha256(canonical_json({model, messages, response_format, temperature, max_tokens, seed}))`. **Value**: the raw response body, token counts, latency.
- **Storage**: `eval/cassettes/teacher/<teacher_model>/<prompt family>@<n>/<first 2 hex>.jsonl.zst`, committed to the private repository (a few MB).
- Because the key includes the full prompt, any change to a teacher prompt, to the lexicon text in it, to the target card or to chunking produces misses. That is intended: it routes the change to Gate T on the box ([ci-gates.md](ci-gates.md)).
- A `record` run on `teacher-ci` reports teacher precision against the clicked items in the set, and the label diff against the previous cassette.

## Determinism

| Source of variation | Control |
|---|---|
| Clock | `eval` profile injects a fixed `Clock` set to the corpus freeze time (`as_of`, temporal features) |
| Chain models | Encoders are deterministic for a given model file, execution provider and thread setting. Eval runs fix ONNX Runtime's intra-op threads and graph optimisation level. Two runs with the same provider are expected to be identical; the harness checks this on the CI subset once per new `ort` version |
| GPU FP32 vs CPU INT8 | Not identical. The difference is bounded by the INT8 parity gate (P4, ≥ 99% argmax agreement). Comparisons are always made with the same provider on both sides, and the report states it |
| Teacher | Temperature 0, fixed `seed`, `--parallel 1`. Not bit-reproducible across llama.cpp versions; on each new teacher model or llama.cpp tag, `teacher-ci` is run live twice and the spread of teacher precision is recorded in `eval/reports/noise/teacher-<model>.json`; a smaller difference is not called a change |
| Retrieval order | Ties broken by `chunk.id`; `hnsw.ef_search` fixed; iterative scan setting fixed |
| HNSW build | Approximate index: the corpus restore builds it with a fixed `maintenance_work_mem` and single worker; retrieval recall is measured, so an index difference shows up |
| Job order | The harness does not use queue priorities: bands are processed in `ref_id` order |
| Random draws (CV folds, churn sample, group assignment) | Seeds stored in `run.json` |
| Code and config | `pipeline_version`, git commit, and a hash of the resolved config are stored in `run.json` |

## Run output

```
<run_dir>/                         eval/runs/<run_id>/ locally; copied to exports bucket eval/runs/<run_id>/
  run.json          run_id, started/finished, reference snapshot, gate mode, split, corpus_id,
                    provider, models.json (every stage version, scorer_version, ruleset_version,
                    hypothesis and summary template versions, lexicon_version, embed_model,
                    pipeline_version), candidate (if any), git commit, config hash, seeds
  per_band.jsonl    ref_id, entity_id, reviewed tier, predicted tier, model_tier, score, confidence,
                    features, rule_trace, coverage, stats (timings per stage), summary, error
  per_claim.jsonl   ref_id, dedup_key, claim_type, polarity, doc content_hash, quote offsets,
                    S3/S4/S5 probabilities, verdict, used_in_assessment, role, model_versions
  per_span.jsonl    chunk key, predicted S2 spans with tags and offsets (for span F1)
  per_chunk.jsonl   ref_id, chunk content key, retrieval_score, rerank_score, sources, rank, p_relevant
  er.jsonl          (eval er only) pair_id, decision, score
  report.md         written by the Python report step
  metrics.json      every metric with n, x, interval and mode (provisional or reviewed); machine-readable for gates
```

Run output goes to files, not to new database tables: runs are write-once, read by Python, and should survive dropping `bb_eval`. `run_id` is a UUIDv7.

## Comparison report

`report.md` for a run against a baseline (for a promotion: the active model) contains, in this order:

1. Header: gate mode in large type when **provisional**; both runs' stamps side by side, with differences highlighted; corpus and reference snapshots; warning if they differ.
2. Gate table: metric, baseline, new, interval, target, pass/fail.
3. Per-stage tables (S1–S6), per language.
4. Confusion matrices and the list of **every band whose tier changed**, with old and new rule traces.
5. **Every T3/T4 false positive**, in full: features, rule trace, the claims used, quotes, sources. This list is expected to be empty.
6. Reviewed decisions the candidate disagrees with (P3).
7. Claim-level: claim precision, claim recall, trap rates.
8. Retrieval tables.
9. Calibration: reliability diagram, ECE, Brier.
10. Cost: time per band and per stage, by provider.
11. Paired significance for tier and per-stage correctness.

## Running order for a full evaluation

```mermaid
sequenceDiagram
  participant O as Operator or maint job
  participant C as bb-cli (eval profile)
  participant G as GPU (inference mode)
  participant P as Python
  O->>C: eval export-reference, eval freeze, eval restore
  O->>C: eval run --split all --models active
  C->>G: S1–S6 on the reference bands (minutes to an hour, estimate)
  C-->>O: run_dir
  O->>C: eval export-features
  O->>P: train scorer on train split (grouped CV), calibrate on validation
  P-->>O: scorer candidate
  O->>C: eval rescore --run ID --scorer candidate
  O->>P: report + gate release
```

A GPU run started from `bb-cli` takes the advisory lock `bb_gpu_exclusive` (see [architecture.md](architecture.md)); it is short enough to run inside the inference window. Production analysis is not paused: `analysis.run` jobs stay on the `analysis` queue and fall back to CPU INT8 while the GPU is held. A CPU INT8 run needs no lock.

## Failure handling

- A band that errors is recorded with `error` and counted as a **failure** in every recall metric and as "no prediction" for FP purposes; more than 1% errored bands fails the run.
- The run is resumable: `per_band.jsonl` is appended per band, and `eval run --resume <run_id>` skips finished bands.
