# blacklist-eval

Offline evaluation harness for The Blacklist: reference-set loader and
validator, metrics, reports, baseline comparison and CI gates. Specified in
`docs/07-evaluation-gold-set/`. Python is used only under `eval/` and `train/`.

The package reads files and writes files. It never opens the database and
never loads a model: the pipeline runs inside `bb-cli eval …` (Rust), which
writes a run directory; this package measures it.

```bash
uv sync --extra dev
uv run pytest
uv run python -m blacklist_eval --help      # or: uv run blacklist-eval --help
```

Dependencies: `numpy`, `scipy`, `zstandard`. Optional extra `seqeval` for a
cross-check of exact span F1. No torch, no GPU.

## Commands

| Command | What it does |
|---|---|
| `validate <snapshot> [--previous <older>]` | Validates a reference snapshot; with `--previous`, checks that no group moved |
| `coverage <snapshot>` | Coverage targets of gold-set-spec.md against the snapshot |
| `report <run_dir> [--ref <snapshot>] [--baseline <run_dir or ci.json>]` | Writes `metrics.json` and `report.md` in the run directory and a copy under `eval/reports/<run_id>/` |
| `gate <run_dir> --gate ci\|box\|rules\|teacher\|promotion\|release` | Evaluates a gate of `gates.toml`, writes `gate.json` |
| `baseline <run_dir> --out baselines/ci.json` | Writes the committed baseline file for Gate A |
| `run --snapshot … --split … [--gate …]` | `bb-cli eval run`, then report and gate |
| `promote --snapshot … --candidate <stage>@<version>` | Promotion gate P1–P6 through `bb-cli` |
| `determinism <run_a> <run_b>` | Two runs that should be identical |
| `teacher-noise <run_a> <run_b> --model …` | Spread of teacher precision between two live runs |
| `cassette <dir> [--against <dir>]` | Checks a teacher cassette directory |

Exit codes of `gate`, `run --gate` and `promote`: `0` pass (also when the
owner's approval is needed), `1` fail, `2` usage or input error, `3` everything
passed and the sealed-test check P6 is still pending.

Try it on the synthetic example (invented band names):

```bash
uv run python -m blacklist_eval validate examples/reference/r2027-01-03
uv run python -m blacklist_eval report examples/runs/example-val \
    --ref examples/reference/r2027-01-03 --no-copy
```

## Layout

| Path | Content | In git |
|---|---|---|
| `blacklist_eval/` | the package | yes |
| `gates.toml` | gate definitions as data | yes |
| `baselines/ci.json` | committed baseline of the CI subset | yes |
| `examples/` | synthetic snapshot and run | yes |
| `reference/r<date>/` | reference snapshots, `TEST_RUNS.md` | no |
| `reports/<run_id>/` | reports; `reports/noise/teacher-<model>.json` | no |
| `cassettes/teacher/<model>/<family>@<n>/<2 hex>.jsonl.zst` | recorded teacher calls | no |
| `teacher-ci/labels.sha256` | expected hash of the recorded teacher labels | yes |

## Reference snapshot

`bands.jsonl`, `claims.jsonl`, `er_pairs.jsonl`, `splits.json`,
`manifest.json`, as in gold-set-spec.md. Optional fields this package also
reads: band `inconsistent`, `n_docs`; claim `spans` (`[{tag,start,end}]`),
`translation_flagged`; manifest `sha256` (`{file: hex}`), `counts.auto_merges`.

Validation errors (the snapshot is unusable): malformed items, a quote whose
byte length differs from its offsets, a band in two groups, a band whose split
differs from its group's, a CI band outside validation, a hard negative rated
T3/T4, a hash that does not match the manifest. Warnings (reported in every
report): cross-split links and evidence documents shared between splits.

Gate mode is `reviewed` when the test split holds at least 30 T3/T4 bands and
100 other reviewed bands; otherwise `provisional`, and every report carries the
banner.

## Run directory

Written by `bb-cli eval run`. Only `run.json` is required; a metric whose
input file is absent is left out of the report and its gate check fails or is
skipped as `gates.toml` says.

| File | One row per | Fields |
|---|---|---|
| `run.json` | – | `run_id`, `started_at`, `finished_at`, `reference`, `gate_mode`, `split`, `corpus_id`, `provider`, `stages`, `models{…}`, `candidate`, `git_commit`, `config_hash`, `seeds{…}`, `clock`, `thresholds{theta_1, theta_sup, theta_tr, top_n, k_candidates}`, `counters{quote_invariant_failed}` |
| `per_band.jsonl` | reference band of the split | `ref_id`, `entity_id`, `split`, `reviewed_tier`, `predicted_tier`, `model_tier`, `score`, `confidence`, `features`, `rule_trace`, `coverage`, `stats{wall_ms, stage_ms{…}}`, `summary`, `summary_check{passed, forbidden_phrases, markers, markers_resolved}`, `weak_expected`, `error` |
| `per_claim.jsonl` | candidate claim | `ref_id`, `claim_id`, `dedup_key`, `claim_type`, `polarity`, `content_hash`, `chunk_key`, `quote_start`, `quote_end`, `quote`, `lang`, `source_url`, `probs{s3_type, s3_polarity, s4{yes,no,cannot_tell}, s5{entailment,neutral,contradiction}}`, `subject`, `verdict`, `usable`, `used_in_assessment`, `role`, `model_versions`, `quote_ok`, `snapshot_ok`, `translation_cosine` |
| `per_span.jsonl` | chunk that reached S2 | `ref_id`, `chunk_key`, `lang`, `spans[{tag,start,end}]` |
| `per_chunk.jsonl` | candidate chunk, and every chunk of a claim-level reference item | `ref_id`, `chunk_key`, `lang`, `retrieval_score`, `rerank_score`, `sources`, `candidate_rank`, `rank`, `p_relevant` |
| `er.jsonl` | reference pair | `pair_id`, `decision`, `score`, `auto` |
| `per_item.jsonl` (optional) | claim-level reference item, stages forced onto its span | `ref_claim_id`, `p_relevant`, `s3{claim_type,polarity,p}`, `s4{label,p_yes}`, `s5{label,p_entail}` |
| `per_band_oof.jsonl` (optional) | train-split band, scorer out of fold | as `per_band.jsonl` |
| `teacher_items.jsonl` (optional) | teacher-labelled item | `item_id`, `stage`, `lang`, `stream`, `holdout`, `chunk_key`, `ref_id`, `teacher`, `student`, `click`, `student_p`, `namesake`, span variants |
| `loop.json` (optional) | – | `teacher{…}`, `training{minutes{…}}`, `production{…}` |

Offsets are byte offsets into the chunk text, half-open. `error` non-null
marks an errored band; it counts against every recall.

This package adds `metrics.json`, `report.md`, `gate.json` and
`orchestration.json`.

## bb-cli

Called only from `blacklist_eval/bbcli.py`. `BB_CLI` overrides the binary;
`BB_PROFILE=eval` is set for every call except `eval churn`. Each command
prints one JSON object as the last non-empty line of stdout and exits
non-zero on failure.

| Command | Last line of stdout |
|---|---|
| `bb-cli --json eval run --ref <snapshot> --split <split> --models active\|<models.json> --provider gpu-fp32\|cpu-int8 --stages all\|retrieve\|chain\|score [--candidate <stage>@<version>] [--resume <run_id>]` | `{"run_id", "run_dir"}` |
| `bb-cli --json eval parity --stage <stage> --version <version>` | `{"stage", "version", "n", "agree", "spans_n", "spans_identical"}` |
| `bb-cli --json eval churn --candidate <stage>@<version>` | `{"candidate", "sampled", "changed", "touching_134", "changes": [{"entity_id", "from", "to"}]}` |
| `bb-cli --json eval teacher --set teacher-ci --mode recorded\|record\|live` | `{"run_dir", "teacher_version", "calls", "misses", "schema_failures"}` |

## Not here

Scorer training and model export belong to `train/`. Escalation-trigger
tracking and the quarterly test-wear comparison are manual.
