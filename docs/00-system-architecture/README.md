# 00 — System architecture (cross-cutting)

This folder fixes everything that more than one section depends on. Section folders `01`–`08` refer here for names, IDs, job kinds, version stamps and service names. If a section doc and this folder disagree, this folder wins and the section doc is the bug.

## Contents

| Doc | What it settles |
|---|---|
| [system-context.md](system-context.md) | Who and what the system talks to (C4 context + container views) |
| [architecture.md](architecture.md) | Internal components, crate-to-service mapping, trust boundaries |
| [data-flow.md](data-flow.md) | End-to-end path from a seed to a published rating |
| [model-serving.md](model-serving.md) | Run-time transformer chain (ONNX, `ort`), CPU embedding/rerank, the overnight teacher, training, GPU modes and VRAM budget on the GTX 1080 Ti |
| [cross-cutting-contracts.md](cross-cutting-contracts.md) | IDs, time, errors, job envelope, version stamps, config layering, naming |
| [tech-stack.md](tech-stack.md) | Master registry of every tool, with the section that owns it |
| [decisions.md](decisions.md) | Global ADRs, including the places where this design departs from the source plan |
| [roadmap.md](roadmap.md) | Phases, dependency graph, exit criteria |
| [implementation-plan.md](implementation-plan.md) | Phase 0 task list and the build order across sections |
| [risk-register.md](risk-register.md) | Risks with owner section, trigger and mitigation |

## Scope

In scope: system shape, shared contracts, inference serving, global decisions, roadmap.
Out of scope: anything owned by exactly one section (table DDL is in `01`, stage models and teacher prompts in `04`, the training loop in `07`, and so on).

## Design principles (from the source plan, binding on every section)

1. **Evidence engine, not classifier.** Output is a set of cited, typed claims. The tier is derived from claims by stored rules plus a calibrated model. No tier comes straight from a model's opinion.
2. **Every claim has a source URL and an archived snapshot** that we keep for as long as the claim is shown.
3. **Human review gates T1, T3 and T4** before publication (in personal mode the review comes after the automatic first pass: G-14).
4. **Never "clean".** The floor is T0 "No evidence found", shown with a coverage note.
5. **Association is not involvement.** Association features cannot raise a tier above T2, by rule, regardless of the model score.
6. **Everything is re-derivable.** Each claim and assessment stores the version of every stage model, the rules, the scorer and the summary template, so the full set can be re-scored, re-derived or rolled back.
7. **One machine.** i7-6800K, 32 GB RAM, GTX 1080 Ti 11 GB, ~2 TB SSD. Every design choice has to fit that budget. Nothing leaves the machine: no hosted APIs, no rented GPUs (OD-9).
8. **Extractive quotes.** A quote is a byte-offset slice of the source text (S2), never model-written text (G-15).
9. **Ratings follow the record.** Every change is a new dated row with its cause; dormant ties are shown but never lower a tier (G-18, OD-10).

## Departures from the source plan

Found while checking the plan against current upstream state (November 2026). Details and reasoning are in [decisions.md](decisions.md).

| Source plan said | This design says | ADR |
|---|---|---|
| MinIO for snapshots | **Garage** (S3-compatible). MinIO community edition was archived upstream and no longer ships images. | G-03 |
| apalis for the job queue | **Hand-rolled Postgres queue** on sqlx. apalis 1.0 was still in release-candidate state when checked. | G-04 |
| "Qwen3-8B Instruct" | **Qwen3-8B** with thinking disabled. Qwen3 has no separate Instruct build; one model has a thinking switch. *Superseded by G-15/G-16*: Qwen3-8B is now only the offline teacher. | G-06 |
| Local LLM (Qwen3-8B) does claim extraction, verification and the summary at run time | **Chain of small fine-tuned transformers** (S1 relevance → S2 span tagger → S3 claim classifier → S4 subject → S5 NLI verifier → S6 opus-mt translation), ONNX in-process via `ort`, FP32 on GPU or INT8 on CPU. Summaries are templates | G-15 |
| 500-band hand-labelled gold set | **No hand-labelling.** Qwen3-8B as a local overnight teacher, weak signals, and the owner's review clicks (plus ~20 weekly spot checks) as ground truth. A **reference set** grows from clicks; metrics are provisional until it is big enough | G-16 |
| Models trained once | **Continuous retrain loop** with a model registry and a promotion gate (P1–P6); promotion re-extracts the corpus and tier changes are labelled `method_change` | G-17 |
| Re-crawl intervals by tier; one current rating | **Event-driven re-analysis**, evidence timeline, public tier history with a cause per change; dormant ties shown, never lowering a tier | G-18 |
| `external_ids jsonb` on `entity` | Separate `entity_external_id` table with a unique constraint | G-08 |
| Authentik or Keycloak | **Authelia** as the OIDC provider (fits the RAM budget) | G-09 |
| MusicBrainz "monthly" dump | Dumps are published about twice a week; we import on a monthly cadence by choice | — |
| Public page links to the archived snapshot | The public sees the **cited excerpt** and the source URL; full snapshots are for reviewers, pending counsel's view on republishing third-party pages | W-06, O-11 |
| Gold set proves T3/T4 false-positive rate < 1% | 250 negatives cannot show that statistically; the gate is **zero false positives** on all non-T3/T4 gold bands (now: on all reviewed non-T3/T4 bands in the reference set, promotion gate P2) | E-04 |
| Scorer is one gradient-boosted model | Three binary heads (`serious`, `explicit`, `concern`), clamped between rule-derived floor and ceiling. Association and recency features do not feed `serious` or `explicit`, so going quiet cannot lower a tier | E-03, A-08, G-18 |
| Retrieval is corpus-wide kNN | Retrieval is bounded to chunks connected to the entity, exact kNN inside that set | A-01 |
| Reddit and tags are stored sources | Reddit is ephemeral and only produces tips; tags are used for scope, not stored as graph data | I-08, I-09 |
| SEO by prerendering band pages | SPA plus a server-rendered HTML shell; only human-reviewed ratings are indexable | W-03, W-04 |
| Public site | **Personal mode**: private, LAN-only, one reviewer, no captcha, launch items deferred | G-13 |
| (not stated) | Host must stay on **NVIDIA driver branch 580** and **CUDA 12.x**. CUDA 13 and driver 590+ dropped Pascal. The pin also covers ONNX Runtime CUDA and PyTorch (sm_61 kernels, *unverified*). | G-05 |
