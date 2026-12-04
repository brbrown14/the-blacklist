# Roadmap

Same phases as the source plan, with what each depends on and how we know it is finished. Weeks are elapsed time for one person working part-time and are estimates.

```mermaid
flowchart LR
  p0["0 Setup"] --> p1["1 Graph spine"]
  p1 --> p2["2 Text sources"]
  p2 --> p3["3 Analysis MVP"]
  p2 --> t["Teacher labelling<br/>nightly, starts once chunks exist"]
  t --> p3
  p3 --> p4["4 Learning loop + scorer"]
  p3 --> p5["5 Review console"]
  p5 -.->|"review clicks grow the reference set"| p4
  p5 --> p6["6 Public beta"]
  p4 --> p6
  p6 --> p7["7 Hardening, personal mode"]
  p7 -.-> p8["8 Going public<br/>deferred"]
  legal["Legal review<br/>deferred with phase 8"] --> p8
```

| Phase | Weeks | Sections | Deliverable | Exit criteria |
|---|---|---|---|---|
| **0 Setup** | 1 | 00, 01, 08 | Repo, workspace, Compose with Postgres, Garage, teacher (llama.cpp CUDA 12, arch 61), embed, rerank, worker with GPU passthrough, trainer image; CI; first migrations | `docker compose up` healthy; 1080 Ti visible in `worker`; **sm_61 kernel checks pass (or the CPU fallback is chosen) for ONNX Runtime CUDA and PyTorch**; a stock XLM-R ONNX model runs FP32 on GPU and INT8 on CPU in `worker`; no FP16 path anywhere; `bb-cli gpu mode teacher` starts the teacher and the 8B model answers a JSON-schema request; embedding parity check passes; measured VRAM, chain latency (GPU and CPU) and teacher s/chunk recorded in `model-serving.md`; restore from backup tested once |
| **1 Graph spine** | 2–4 | 01, 02, 03 | MusicBrainz dump import, Wikidata, Discogs dump; deterministic + fuzzy entity resolution; `bb-cli` | ≥50k bands with edges; entity-resolution precision ≥ 99% on a 200-pair hand-checked sample; no duplicate `(source, external_id)` |
| **2 Text sources** | 4–6 | 02, 03 | Wikipedia (multi-language), Metal Archives slow crawl, GDELT/RSS, watchdog list; chunking, mention tagging, embeddings | ≥200k chunks embedded; robots compliance test suite green; a cited page can be opened from its snapshot; kNN query p95 < 100 ms |
| **3 Analysis MVP** | 6–9 | 04, 07 | Teacher labelling of a first sample → first chain models (S1–S5) trained on teacher labels → retrieval → chain → rule-based tiering → template summaries (results provisional) | 20 hand-picked fixture bands (10 known T3/T4, 10 dark-but-not-fascist) give the expected tier; 100% of stored quotes match their chunk; 100% of summary citations resolve; INT8 vs FP32 parity within the gate |
| **4 Learning loop + scorer** | 8–11 | 07, 04, 05 | Review clicks → reference set, spot checks, model registry, promotion gate (P1–P6), weekly retrain, drift report, temporal tracking and tier history, harness, LightGBM → ONNX scorer, calibration | A candidate goes through the gate end to end and is promoted (owner approval while provisional), re-extraction records `method_change`; temporal fixtures pass (dormant band keeps its tier, disavowal → T1, relapse → `disavowal_contradicted`); targets met or escalation step chosen: zero T3/T4 false positives on reviewed negatives, T4 recall ≥ 85%, citation validity 100% (provisional until the reference set reaches ≥ 30 T3/T4 and ≥ 100 other bands) |
| **5 Review console** | 10–12 | 05 | Queues, claim approval, publish, audit log | A T3 assessment can be reviewed and published end to end; in review-after mode the first pass publishes unreviewed and the results map shows every result and opens it for review (G-14); audit chain verifies; permission matrix tests pass |
| **6 Public beta** | 12–15 | 06 | Search, band page, evidence, graph, disputes, tips | Closed beta behind basic auth; dispute reaches the admin queue; Lighthouse accessibility ≥ 95; wording rules enforced |
| **7 Hardening (personal mode)** | 15–17 | 08, 02 | DR drill, Bluesky/Reddit/Last.fm connectors, private use on the LAN | Restore drill from the USB drive within the RTO |
| **8 Going public (deferred, not scheduled)** | — | 06, 08 | Domain, captcha, counsel review, load test, public policies | Counsel sign-off recorded; publisher identity and jurisdiction decided (OD-5); captcha chosen (OD-3); every published T1/T3/T4 reviewed and `review.mode` switched back to `before` (G-14); second reviewer for T4; k6: p95 < 300 ms at 200 RPS; `prod` profile validates |

## Personal mode

Per G-13 the project runs privately until further notice. Phases 0–7 are unchanged in what gets built (the 2026-11-24 change to a transformer chain and a learning loop, G-15 … G-18, changed phases 0, 3 and 4). Phase 6's "closed beta" means the operator using the site locally. Legal review is no longer on the critical path; it is the first item of phase 8. The first pass is scored automatically and reviewed afterwards on the results map (G-14), so phases 3–5 produce visible results without waiting for review.

## Critical path

Setup → spine → text → analysis → review → beta → launch. Two items sit off the path and must start early because they take calendar time, not effort:

1. **Labels accumulate over time, not effort.** There is no hand-labelling (G-16). The teacher labels ~4,000 chunks a night (estimate) from the moment phase 2 produces chunks, and the reference set grows only as the owner reviews results and answers spot checks (from phase 5). Metrics stay **provisional** until it holds ≥ 30 T3/T4 and ≥ 100 other bands.
2. **Legal review** is deferred with phase 8 (G-13). When going public is on the table, it starts first, since it takes calendar time.

## Backlog after launch

- Semantic search on the public site.
- Person pages (needs a privacy decision; see G-12).
- X/Instagram/Facebook via user-submitted URLs only.
- Postgres major upgrade before November 2028.
- GPU replacement (local, Turing or newer, 16 GB+) before driver 580 leaves support (about mid-2028); enables FP16, larger encoders, a larger teacher and vLLM/TEI.
- Revisit the review-click approach if the G-16 trigger fires (backlog > 200 items or > 30 days for two weeks).
