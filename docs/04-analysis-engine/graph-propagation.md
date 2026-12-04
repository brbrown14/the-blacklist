# Graph propagation (association features)

Turns edges into **features**, never into claims. Runs on CPU inside `assessment.score`.

## Principles

1. Association is shown as association and is capped at T2 by rule HR-70 in [scoring.md](scoring.md).
2. Only neighbours with a **published effective tier of 3 or 4** contribute. Those tiers need direct evidence and human review, so association cannot chain: a band that is T2 by association contributes nothing to its own neighbours. This also removes feedback loops; no fixed-point iteration is needed.
3. T1 (disavowed) neighbours contribute 0 and are listed as context only.
4. Edges are facts from structured sources (`edge.source`), independent of the extraction models.

## Band-level relations

Edges are person → band, band → label and so on. Association is computed on relations **between E and a flagged entity F**:

| Relation | Path in `edge` | Hop class | Base weight `w` |
|---|---|---|---|
| `on_flagged_label` | E `released_on` F (F is a label, T3/T4) | 1 | 0.70 |
| `at_flagged_festival` | E `played_at` F (F is a festival, T3/T4) | 1 | 0.60 |
| `split_with_flagged` | E `split_with` F (band) | 1 | 0.80 |
| `collab_with_flagged` | E `collab` F | 1 | 0.50 |
| `shared_member` | P `member_of` E and P `member_of` F | 1 | 0.70 (see overlap factor) |
| `member_in_flagged_org` | P `member_of` E and P `member_of_org` F (org, T3/T4) | 1 | 0.90 |
| `label_mate` | E and F both `released_on` an **unflagged** label L | 2 | 0.50 |
| `festival_bill` | E and F both `played_at` an **unflagged** festival | 2 | 0.35 |
| `second_degree` | E has a hop-1 band relation (split, collab, shared member) to unflagged band X, and X has one to F | 2 | product of the two base weights |

`member_in_flagged_org` is the strongest association and still only an association: T3 for "member belongs to an extremist organisation" needs a `member_org_membership` **claim** with a quote. The feature raises analysis priority to 70 so that a claim, if one exists in the text, is found.

## Contribution of one relation

```
c = w × τ(F) × ρ(edge) × o(edge) × δ^(hop − 1)
```

| Factor | Definition |
|---|---|
| `τ(F)` | 1.0 if F is T4, 0.7 if T3 |
| `ρ` recency | `0.5 ^ (years since edge end_date / 10)`; 1.0 if ongoing; 0.7 if dates are unknown |
| `o` overlap (shared member only) | 1.0 if the person's tenures in E and F overlap or are within 3 years; 0.5 otherwise; × 0.6 if the role in either band is session/live/guest |
| `δ` damping | **0.3** per extra hop |

Repeats of the same relation kind with the **same** F (three releases on one flagged label) saturate rather than add: `c_kind,F = 1 − Π(1 − c_i)` capped at **0.9**.

### Hub exclusion (2-hop only)

Large intermediates say nothing: sharing a major label or a 100-band festival with a flagged band is noise.

| Intermediate | Excluded from 2-hop when |
|---|---|
| Label | more than 300 bands have released on it |
| Festival | more than 150 bands have played it (all editions) |
| Person | member of more than 15 bands |
| Band X (`second_degree`) | more than 40 hop-1 band relations |

Below the limit the contribution is further scaled by `1 / log2(2 + degree)`.

## Aggregates

```
assoc_1hop  = 1 − Π(1 − c_j)   over hop-1 contributions
assoc_2hop  = min(0.30, 1 − Π(1 − c_j))   over hop-2 contributions
assoc_score = 1 − (1 − assoc_1hop)(1 − assoc_2hop)
```

| Aggregate | Cap | Use |
|---|---|---|
| per relation kind and neighbour | 0.90 | — |
| `assoc_2hop` | 0.30 | 2-hop alone can never reach the T2 threshold |
| `assoc_1hop` | < 1 by construction | T2 threshold (below) |

**T2 by association** (rule HR-60) needs `assoc_1hop ≥ 0.50`, **or** at least two distinct flagged neighbours each contributing ≥ 0.30 at hop 1. Examples:

| Situation | Contribution | Result |
|---|---|---|
| One split with a T4 band, 5 years ago | 0.8 × 1.0 × 0.71 = 0.57 | T2 |
| One split with a T3 band, 20 years ago | 0.8 × 0.7 × 0.25 = 0.14 | below threshold |
| Former member (no tenure overlap) also played in a T4 band | 0.7 × 1.0 × 1.0 × 0.5 = 0.35 | below threshold alone |
| That, plus one release on a T3 label 2 years ago | 0.35 and 0.7 × 0.7 × 0.87 = 0.43 → two ≥ 0.30 | T2 |
| Label-mate of a T4 band on a 40-band label | 0.5 × 1.0 × 0.3 × 1/log2(42) = 0.028 | nothing |

Starting values. The eval harness tunes them against the T2 edge cases in the reference set (07); any change bumps `ruleset_version`.

## Features emitted

| Feature | Type |
|---|---|
| `assoc_1hop`, `assoc_2hop`, `assoc_score` | float |
| `assoc_max_contrib` | float |
| `n_flagged_neighbours_1hop`, `n_flagged_neighbours_2hop` | int |
| `n_t4_neighbours_1hop` | int |
| `c_on_flagged_label`, `c_at_flagged_festival`, `c_split_with_flagged`, `c_shared_member`, `c_member_in_flagged_org`, `c_collab_with_flagged` | float (saturated sum per kind) |
| `n_releases_on_flagged_labels`, `n_flagged_festival_appearances` | int |
| `assoc_most_recent_year` | int or null |

The individual contributions (neighbour ID, relation, edge IDs, factors) are stored in `assessment.rule_trace.association[]`, so the public page can list each association with its basis and the reviewer can see the arithmetic.

## Implementation

- One SQL function per relation kind in `bb-db::repo::graph`, each a join from E through `edge` to `public_assessment` with effective tier ≥ 3. Hop-1 queries are index range scans on `(src_id, kind)` / `(dst_id, kind)`.
- 2-hop queries pre-filter hubs using a materialised degree table `entity_degree (entity_id, kind, degree)` refreshed nightly by `maint.entity_degree`.
- Target: under 50 ms for hop 1, under 500 ms for hop 2.
- Entities are resolved through `entity_resolved` first, so merged entities do not split their edges.

## Propagation of changes

When an assessment for F is published, superseded or withdrawn and its effective tier crosses the 3-or-4 boundary (in either direction, or between 3 and 4), `assessment.score` is enqueued (priority 40) for every hop-1 neighbour of F, and with priority 20 for hop-2 neighbours below the hub limits. This is CPU-only work. Because only T3/T4 propagate and T2-by-association does not, this fan-out is one wave and terminates.

## Temporal note for the public page

Each association is displayed with its dates ("split release, 2009, with X (rated Explicit)"). An association that predates the neighbour's own earliest dated evidence is flagged `predates_evidence = true` in the trace and its contribution is halved; the wording on the page says so.
