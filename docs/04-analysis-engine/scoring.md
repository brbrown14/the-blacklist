# Scoring

`assessment.score` (CPU). Input: usable claims for E + association features. Output: a draft `assessment` with tier, `model_tier`, score, confidence, features, rule trace and its cited claims. No extraction model runs here: it reads stored claims only (ADR G-02).

Hard-rule IDs are `HR-nn` (not to be confused with risk IDs `R-nn` in the risk register).

```mermaid
flowchart LR
  c["usable_claim rows for E"] --> f["Feature vector"]
  g["Graph features"] --> f
  f --> el["Eligibility rules<br/>HR-10 … HR-70<br/>→ floor, ceiling"]
  f --> m["Scorer<br/>ONNX + isotonic<br/>→ p, model_tier"]
  el --> cmb["HR-80 clamp<br/>HR-85 reviewer floor"]
  m --> cmb
  cmb --> t1["HR-90 disavowal → T1"]
  t1 --> conf["Confidence"]
  conf --> tmp["Temporal block<br/>(display + review reason only)"]
  tmp --> out["assessment (draft)<br/>rule_trace, review_reasons"]
```

## Definitions used by the rules

| Term | Definition |
|---|---|
| Usable claim | Row of the `usable_claim` view with `subject_entity_id = E` (resolved): `quote_verified AND verdict = 'supported' AND review_status <> 'rejected'` (`verdict` is the S5 result, formerly `llm_verdict`) |
| Concrete claim | Usable, `polarity = supports`, type other than `accusation_only` |
| Explicit claim | Concrete claim of type `self_identification`, `lyrics`, `imagery` or `statement` |
| Tie claim | Concrete claim of type `member_org_membership` or `conviction` |
| Scene claim | Concrete claim of type `label_affiliation`, `festival` or `split` |
| Qualifying group | An `independence_group` in which at least one cited domain has `reputation IN ('primary', 'reference', 'journalism', 'research')` and `weight ≥ 0.4` |
| Non-qualifying | Groups whose domains are all `crowd` or `unknown` |
| Approved claim | `review_status = 'approved'` |

Independence is counted in **groups**, never in documents or domains: ten mirrors of one article are one source.

## Feature vector (`feature_schema_version = 2`)

All features are numeric; missing = `NaN` (LightGBM handles it). Order is fixed by `features::SCHEMA` and exported to 07. Version 2 (G-15, G-18): confidence features come from the chain's calibrated probabilities instead of the `low | medium | high` enum, and recency features are restricted to the `concern` head.

| Group | Features |
|---|---|
| Counts per claim type (12 × 2) | `n_<type>` (usable), `g_<type>` (qualifying groups citing that type) |
| Explicit evidence | `n_explicit`, `g_explicit`, `n_explicit_primary` (from the band's own channels), `max_w_explicit` (max domain weight) |
| Ties | `n_tie`, `g_tie`, `max_w_tie` |
| Scene | `n_scene`, `g_scene`, `n_scene_distinct_related` |
| Accusations | `n_accusation`, `g_accusation` |
| Counter-evidence | `n_disavowal`, `n_denial`, `n_refuting_statement`, `disavowal_after_last_support` (0/1/NaN), `years_since_disavowal` |
| Source quality | `g_total`, `g_qualifying`, `sum_w` (sum of best weight per group), `max_w`, `share_research`, `share_journalism`, `share_crowd` |
| Recency (**`concern` head only**, non-decreasing monotonic constraint; A-20) | `years_since_latest_support`, `years_since_earliest_support`, `years_active_after_last_tie`, `share_dated` |
| Verification | `mean_extract_conf` (mean calibrated S3 probability of the chosen type), `mean_p_entail` (mean S5 `p_entail` over usable claims), `share_approved`, `n_rejected_by_reviewer`, `share_unsupported_in_runs` (non-supported / all verified items for E) |
| Language | `n_langs`, `share_non_english` |
| Association | the features listed in [graph-propagation.md](graph-propagation.md) |
| Crowd | `lastfm_tag_weight` (normalised weight of extremist scene tags), `n_crowd_mentions` |
| Coverage | `n_docs_checked`, `n_connectors_checked`, `has_profile_doc`, `short_circuit` (0/1) |
| Entity | `kind` (one-hot), `n_same_name_entities`, `active_years` |

About 75 features. The exact list with types is generated into `eval/features.schema.json` by `bb-cli eval export-schema`; training fails if the model's feature list and the code's differ.

## Hard rules (ordered; `ruleset_version = 1`)

Each rule records `{id, fired, inputs, effect}` in the trace. Eligibility rules set `ceiling` and `floor`; they start at `ceiling = 0`, `floor = 0`.

| ID | Rule | Effect |
|---|---|---|
| **HR-00** | Scope. Only usable claims about E; claims from `source_domain.enabled = false` are ignored | Defines the input set |
| **HR-10** | Crowd and unknown sources. Claims from non-qualifying groups count in features but in **no** eligibility rule below | Crowd tags and forum posts can never be decisive |
| **HR-20** | `accusation_only` claims count in **no** rule for T3 or T4 | An accusation without a concrete fact is never decisive, however often it is repeated |
| **HR-30** | **T4 eligibility.** (a) ≥ 1 explicit claim of type `self_identification`, `lyrics` or `statement`, or ≥ 2 `imagery` claims from different documents; **and** (b) at least one of those is from a qualifying group; **and** (c) the concrete claims together span **≥ 2 qualifying groups** | `ceiling = 4` |
| **HR-40** | **T3 eligibility.** Any of: (a) ≥ 1 tie claim from a qualifying group; (b) ≥ 3 scene claims with ≥ 2 distinct `related_entity`/event dates, from ≥ 2 documents, ≥ 1 qualifying group; (c) HR-30 (a) and (b) hold but only **one** qualifying group (T4 shortfall); (d) ≥ 2 scene claims from a qualifying group **and** structural confirmation `n_releases_on_flagged_labels + n_flagged_festival_appearances ≥ 2` | `ceiling = max(ceiling, 3)` |
| **HR-50** | **T2 by direct evidence.** Any of: (a) ≥ 1 concrete claim from a qualifying group (that did not reach HR-40); (b) ≥ 2 `accusation_only` claims from ≥ 2 qualifying groups | `ceiling = max(ceiling, 2)`, `floor = max(floor, 2)` |
| **HR-60** | **T2 by association.** `assoc_1hop ≥ 0.50`, or ≥ 2 flagged hop-1 neighbours each contributing ≥ 0.30 | `ceiling = max(ceiling, 2)`, `floor = max(floor, 2)` |
| **HR-70** | **Association cap.** If neither HR-30 nor HR-40 fired, `ceiling ≤ 2`, whatever the scorer says | The source plan's guarantee: association alone never exceeds T2 |
| **HR-75** | Leads only. Usable claims exist but none of HR-30…HR-60 fired (crowd-only, single accusation, unknown-reputation only) | Tier stays 0; `coverage.unused_leads = n`; analysis priority raised; re-crawl of E scheduled |
| **HR-80** | **Combine.** `tier = clamp(model_tier, floor, ceiling)`. In `rules-only` mode `model_tier := ceiling` | Rules cap and floor the model |
| **HR-85** | **Reviewer floor.** If `ceiling ≥ 3` and every claim that makes HR-30/HR-40 true is approved, `tier = ceiling` | A human-approved evidence set outranks the model |
| **HR-90** | **Disavowal → T1.** If `tier ≥ 3` (or HR-30/HR-40 fired) and there is a usable `disavowal` claim from a qualifying group, dated *d*, and no concrete claim is dated after *d*: `tier = 1` | See date handling below |
| **HR-95** | **Denial.** Usable `denial` claims are cited as context, lower confidence by 0.10, and never change the tier | A denial is shown; it is not a disavowal |
| **HR-99** | **Review reasons.** Collects flags that force human review regardless of tier (list below) | `rule_trace.review_reasons[]` |

### HR-90 date handling

| Situation | Outcome |
|---|---|
| Disavowal dated; all concrete claims dated on or before it (compared at the coarser of the two precisions) | T1 |
| A concrete claim is dated after the disavowal | Tier unchanged; reason `disavowal_contradicted`; the disavowal is cited as context |
| Disavowal undated | Use the citing document's `published_at`; if that is also missing, tier unchanged and reason `disavowal_undated` |
| Concrete claims undated | Treated as before the disavowal only if their documents were published before it; otherwise reason `disavowal_unresolved` |
| Disavowal present but HR-30/HR-40 never fired | No T1 (there is nothing documented to disavow); the claim is shown |

T1 is not "a little less than T3". It is its own state and always goes to review. Code never derives it by comparing tier numbers (`taxonomy::severity()`, contracts doc).

### HR-90 and the temporal block

The temporal block (`rule_trace.temporal`, [temporal-tracking.md](temporal-tracking.md) §3) is computed **after** HR-90 and reads its result; it never feeds back into the rules.

| Situation | Rules | Temporal block |
|---|---|---|
| HR-90 fired | `tier = 1` | `trajectory = disavowed`; `latest_refute` = the disavowal |
| A concrete claim dated after the disavowal | Tier unchanged, reason `disavowal_contradicted` | `trajectory = contradicted_disavowal` |
| Old evidence, members departed, band still active, no disavowal | Tier unchanged; **no** move to T1 | `dormant = true`, reason `dormant_ties`, summary sentence 6 (OD-10) |

HR-90 compares the dates above (`event_date`, else the citing document's `published_at`). A claim's `effective_date` follows the same order and adds `first_seen_at` as a last resort; a `first_seen` date only says when we found the text, so HR-90 treats such a claim as undated (`disavowal_unresolved` when it matters).

### HR-99 review reasons

`tier_requires_review` (1, 3, 4) · `model_below_rules` (ceiling ≥ 3, model_tier < 3) · `model_above_rules` (p ≥ p_hi but ceiling ≤ 2) · `disavowal_contradicted` · `disavowal_undated` · `disavowal_unresolved` · `wrong_subject_alarm` (≥ 3 `wrong_subject` verdicts in the latest run) · `same_name_entities` (≥ 1 same-name entity and any concrete claim) · `single_source_explicit` (HR-40 c) · `injection_suspect` · `prior_override` (the published assessment has `override_tier`) · `dormant_ties` (`rule_trace.temporal.dormant = true`; [temporal-tracking.md](temporal-tracking.md) §4. It sends the band to review and changes nothing else).

## Scorer

| Item | Value |
|---|---|
| Model | Three LightGBM binary heads in one ONNX graph, trained in `eval/` (07, ADR E-03): `serious` (ties are real: reviewed T3, T4 or T1), `explicit` (T4 among serious), `concern` (anything at T1 or above). Outputs `p_serious`, `p_explicit`, `p_concern`. Association features feed `concern` only. Recency features likewise feed `concern` only, with a non-decreasing monotonic constraint, so a band going quiet can never lower `model_tier` (A-20, OD-10). In this doc **`p` means calibrated `p_serious`**; it is what `assessment.score` stores |
| Format | ONNX, loaded with `ort`; one session per process, CPU execution provider, 1 intra-op thread |
| Files | From the model registry (`model_version.role = scorer`, `models/scorer/<version>/`): `scorer.onnx`, `calibration.json` (isotonic breakpoints for `serious` and the thresholds of all three heads), `scorer/feature_spec.json` (ordered feature names, types, defaults, monotonic direction, `feature_schema_version`, training run ID, reference-set version). Same three files as `../07-evaluation-gold-set/scorer-training.md` |
| `scorer_version` | `gbm@<first 12 hex of sha256(scorer.onnx ‖ calibration.json ‖ feature_spec.json)>` |
| Calibration | Raw probability → isotonic map by linear interpolation between breakpoints, in Rust (no Python at serve time) |
| Thresholds (in `calibration.json`, chosen in 07) | `p_hi` = θ_serious: lowest threshold with zero reference-set T3/T4 false positives plus a 0.05 margin (expected 0.5–0.8) · θ_explicit on `p_explicit` · `p_lo` = θ_concern on `p_concern` (0.15 starting value) |
| `model_tier` | `p ≥ p_hi` → 4 if `p_explicit ≥ θ_explicit` **and** HR-30 fired, else 3 · otherwise `p_concern ≥ p_lo` → 2 · else 0. T1 is never proposed by the model; it comes from the disavowal rules |
| Latency | well under 1 ms per band |
| Start-up check | Feature names in `feature_spec.json` must equal `features::SCHEMA`; else fall back to `rules-only` and alert |

### How rules and model combine

| Rules say | Model says | Tier | Review reason |
|---|---|---|---|
| ceiling 4 | p ≥ p_hi | 4 | `tier_requires_review` |
| ceiling 3 | p ≥ p_hi | 3 | `tier_requires_review` |
| ceiling ≥ 3, claims not all approved | p < p_hi | 2 (floor permitting) | `model_below_rules` → a human decides whether it is T3/T4 |
| ceiling ≥ 3, deciding claims all approved | any | ceiling (HR-85) | `tier_requires_review` unless carried forward |
| ceiling 2, floor 2 | any | 2 | `model_above_rules` if p ≥ p_hi |
| ceiling 0 | `p_concern` ≥ p_lo | 0 | `model_above_rules` if p ≥ p_hi (a lead for the reviewer, nothing public) |

So the model can **withhold** a serious tier that the rules would allow (sending it to a human), and can **flag** a band the rules do not reach. It can never **publish or raise** beyond what cited, rule-satisfying evidence supports.

### Rules-only mode (Phase 3, before the reference set is large enough)

`scorer.mode = "rules-only"`: `model_tier := ceiling`, `score = NULL`, `scorer_version = "rules-only"`. Everything else is identical, so switching the model on later is a config change plus a CPU-only re-score.

## Which claims are cited (`assessment_claim.role`)

| Role | Claims |
|---|---|
| `decisive` | The minimal set that makes the fired eligibility rule true: chosen by highest domain weight, then approved status, then earliest date; at most 6 |
| `supporting` | Other concrete claims and usable accusations, best first, at most 12 |
| `context` | Disavowals, denials, refuting statements; at most 6 |

For T0 the set is empty. For T2 by association only, the set is empty and the page shows the association list from the trace.

## Confidence

One number 0–1: how well-founded the assigned tier is. Shown publicly as low (< 0.40), medium (< 0.70), high.

For tiers 1–4:

```
confidence = clip( 0.30·S_ind + 0.20·S_rep + 0.15·S_margin + 0.15·S_cov + 0.20·S_rev − penalties , 0, 1 )
```

| Term | Definition |
|---|---|
| `S_ind` | `min(1, (g_qualifying over cited claims) / 3)` |
| `S_rep` | mean of the best domain weight per cited group |
| `S_margin` | `min(1, |p − p_hi| / 0.3)` in model mode; 0.5 in rules-only mode |
| `S_cov` | `min(1, n_connectors_checked / 5) × (1 if has_profile_doc else 0.7)` |
| `S_rev` | share of decisive claims that are approved |
| Penalties | denial present 0.10 · model/rule disagreement 0.15 · `same_name_entities` 0.10 · any decisive claim with `extract_confidence` < 0.40 (calibrated S3 probability; starting value, replaces the former `low` enum) 0.05 · T2 by association only: confidence capped at 0.60 |

For T0, confidence means "how thoroughly did we look": `confidence = S_cov × (0.6 if short_circuit and n_docs_checked < 3 else 1)`. A T0 with two documents checked is shown as "No evidence found — limited coverage".

Weights are starting values; 07 checks that confidence is monotone with accuracy on the reference set and adjusts them. They are part of `ruleset_version`.

## Rule trace (example, T3)

```json
{
  "ruleset_version": 1,
  "scorer_version": "gbm@4be19a02c7d1",
  "feature_schema_version": 2,
  "as_of": "2026-11-19",
  "rules": [
    {"id": "HR-00", "fired": true,  "inputs": {"usable_claims": 7, "ignored_disabled_domain": 0}},
    {"id": "HR-10", "fired": true,  "inputs": {"non_qualifying_claims": 2}},
    {"id": "HR-20", "fired": true,  "inputs": {"accusation_only": 1}},
    {"id": "HR-30", "fired": false, "inputs": {"explicit": 1, "explicit_qualifying": 1, "qualifying_groups": 1},
                    "why_not": "needs 2 qualifying groups, has 1"},
    {"id": "HR-40", "fired": true,  "variant": "a",
                    "inputs": {"tie_claims": ["0193…a1"], "groups": ["example-news.de"]}, "effect": {"ceiling": 3}},
    {"id": "HR-50", "fired": true,  "variant": "a", "effect": {"floor": 2}},
    {"id": "HR-60", "fired": false, "inputs": {"assoc_1hop": 0.21}},
    {"id": "HR-70", "fired": false},
    {"id": "HR-80", "fired": true,  "inputs": {"p": 0.83, "p_hi": 0.62, "model_tier": 3, "floor": 2, "ceiling": 3},
                    "effect": {"tier": 3}},
    {"id": "HR-85", "fired": false, "inputs": {"deciding_approved": 0, "deciding_total": 1}},
    {"id": "HR-90", "fired": false, "inputs": {"disavowals": 0}},
    {"id": "HR-95", "fired": true,  "inputs": {"denials": 1}, "effect": {"confidence_penalty": 0.10}}
  ],
  "review_reasons": ["tier_requires_review"],
  "association": [
    {"neighbour": "0193…7c", "relation": "split_with_flagged", "edge_ids": ["0193…e4"],
     "tier": 4, "w": 0.8, "rho": 0.35, "hop": 1, "contribution": 0.28}
  ],
  "temporal": {"latest_support": {"date": "2019", "precision": "year", "claim_id": "0193…a1"},
               "latest_refute": null, "dormant": false, "trajectory": "active"},
  "confidence_terms": {"S_ind": 0.33, "S_rep": 0.80, "S_margin": 0.70, "S_cov": 0.80, "S_rev": 0.0, "penalties": 0.10},
  "fingerprint": "sha256:9c1f…"
}
```

The trace is what the methodology page promises: for any public tier, the exact rules and inputs that produced it can be shown.

## Thresholds and where they live

All numeric thresholds in this file are in `config/rules.v<ruleset_version>.toml`, loaded into a typed `Ruleset`. Changing the file without bumping `ruleset_version` fails a CI check (hash of the file is recorded per version). A bump triggers `bb-cli rescore --all` (CPU only, minutes).

## Properties tested (property-based tests on `rules`)

1. No input without an HR-30 or HR-40 firing yields tier > 2 (for any model output).
2. Adding only `accusation_only`, crowd or unknown-source claims never raises a tier above 2.
3. Adding association features never raises a tier above 2.
4. Rejecting a claim (removing it from the usable set) never raises a tier.
5. Tier 1 occurs only when HR-90 fired.
6. Same inputs → same output and same fingerprint.
7. Shifting all claim dates into the past never lowers `tier` or `model_tier` (A-20).
8. `temporal.dormant` never changes `tier`, `model_tier`, floor, ceiling or confidence; it only adds `dormant_ties`.
