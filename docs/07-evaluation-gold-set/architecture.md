# Evaluation architecture

Since G-15 to G-17 the evaluation loop has two halves: the **harness**, which runs the pipeline with pinned model versions on a frozen corpus and measures it against the reference set, and the **learning loop** ([continuous-learning.md](continuous-learning.md)), which produces candidate models and uses the harness as its promotion gate.

## The loop

```mermaid
flowchart LR
  subgraph src["Main database"]
    ra[("review_action, spot_check<br/>clicks + spot checks")]
    rg[("ref_group<br/>split assignment")]
    mq[("03 merge decisions")]
    reg[("model_version<br/>registry")]
  end
  subgraph refset["eval/reference/rDATE (private)"]
    bands["bands.jsonl<br/>reviewed tiers"]
    claims["claims.jsonl<br/>claim-level items"]
    pairs["er_pairs.jsonl<br/>same / different"]
    splits["splits.json<br/>copy of ref_group: train / val / test"]
  end
  subgraph corpus["Frozen corpus"]
    snap["corpus snapshot<br/>pg_dump of bb_eval + manifest"]
  end
  subgraph run["bb-cli eval run (eval profile)"]
    pipe["bb-analysis<br/>retrieve, chain S1–S6, graph, score, template summary"]
    models["pinned model set<br/>active, or active + 1 candidate"]
  end
  subgraph out["Run output"]
    perband["per_band.jsonl"]
    perclaim["per_claim.jsonl, per_span.jsonl"]
    runmeta["run.json<br/>version stamps, corpus id"]
  end
  subgraph py["eval/ and train/ Python"]
    metrics["metrics + report"]
    train["scorer training<br/>(chain training: continuous-learning.md)"]
  end
  ra --> bands & claims
  mq --> pairs
  rg --> splits
  bands --> pipe
  snap --> pipe
  reg --> models --> pipe
  pipe --> perband & perclaim & runmeta
  perband --> metrics
  perclaim --> metrics
  claims --> metrics
  splits --> metrics
  perband -->|"features, train split"| train
  train -->|"scorer candidate"| reg
  metrics --> gates["Gates<br/>ci-gates.md<br/>promotion gate P1–P6"]
  gates -->|"promote / reject"| reg
```

## Components

| Component | Language | Where | Purpose |
|---|---|---|---|
| Reference export | Rust | `bb-cli eval export-reference` | Turn review actions and merge decisions into an immutable snapshot, keyed by external IDs; assign groups to splits |
| `bb-cli eval import-reference` | Rust | `bb-cli` | Resolve external IDs to entity IDs in `bb_eval`, validate items, report coverage |
| `bb-cli eval freeze` | Rust | `bb-cli` | Copy the reference bands and their neighbourhood from the main database into `bb_eval`, dump it, write a manifest |
| `bb-cli eval run` | Rust | `bb-cli` | Run the pipeline on a split with a pinned model set, write run output |
| `bb-cli eval parity`, `eval churn` | Rust | `bb-cli` | INT8 parity (P4) and dry-run churn on the live database (P5) |
| `bb-cli eval er` | Rust | `bb-cli` | Run entity resolution on the pair file |
| Teacher cassette layer | Rust | `bb-core::inference` (a `TeacherModel` decorator) | Record and replay teacher calls for teacher-prompt regression tests |
| `eval/blacklist_eval/` | Python | `eval/` | Metrics, comparison report, scorer training, ONNX export of the scorer |
| `train/` | Python | `trainer` container | Teacher sampling helpers, chain training, ONNX export and INT8 quantisation ([continuous-learning.md](continuous-learning.md)) |
| `model.evaluate` | Rust job | `gpu` queue | The promotion gate for a candidate; calls the harness entry points |
| Reports | Markdown + JSON | `eval/reports/`, `exports` bucket, registry (`metrics.json` per candidate) | One per run; comparison against the active model |

## Where evaluation plugs into the pipeline

```mermaid
flowchart TB
  r["Retrieve + rerank"] -->|"recall@k vs evidence chunks of approved claims"| m1["Retrieval metrics"]
  s1["S1 relevance"] -->|"recall at θ₁"| m2["Stage metrics"]
  s2["S2 span tagger"] -->|"span F1, exact and overlap"| m2
  s3["S3 claim classifier"] -->|"macro-F1 per claim type, polarity"| m2
  s4["S4 subject"] -->|"accuracy, namesake trap rate"| m2
  s5["S5 NLI verifier"] -->|"supported precision"| m2
  s6["S6 translation"] -->|"faithfulness rate"| m2
  sc["Rules + scorer"] -->|"tier confusion matrix, T3/T4 FPs, calibration"| m4["Tier metrics"]
  u["Template summary"] -->|"validator pass rate, citation validity"| m5["Summary metrics"]
  er["Entity resolution"] -->|"merge precision, namesake merges"| m6["ER metrics"]
  r --> s1 --> s2 --> s3 --> s4 --> s5 --> sc --> u
  s5 --> s6
```

Each stage is measured alone (with all other stages at their active versions) as well as end to end, so a drop in the tier metrics can be traced to the stage that caused it.

## Isolation

- The harness uses database `bb_eval` on the same Postgres server, role `bb_worker`, config profile `eval`. `eval churn` and `eval export-reference` read the main database through a read-only role and never write to it.
- The `eval` profile's validation refuses to start if the fetch layer is not disabled or the clock is not fixed (see `../01-foundation-data-model/config-and-secrets.md`).
- The promotion gate runs as `model.evaluate` on the `gpu` queue (concurrency 1, which carries only `teacher.label`, `model.train` and `model.evaluate`). A GPU eval run started from `bb-cli` or a CI job instead takes the same Postgres advisory lock `bb_gpu_exclusive` that the GPU scheduler holds (`../00-system-architecture/model-serving.md`). Run-time analysis (`analysis.run`, on its own `analysis` queue) does not stop: while the lock is held by something other than inference mode, the chain runs on CPU INT8.
- A CPU INT8 eval run needs no lock and can run alongside production.
- Eval never writes to the production tables and never publishes. Promotion is a separate step that the gate result authorises.

## Data sensitivity

The reference set names real bands and persons together with the owner's judgements, including ones that were never published. It stays private (E-07). Reports that leave the private area (for the methodology page) contain aggregate numbers only.
