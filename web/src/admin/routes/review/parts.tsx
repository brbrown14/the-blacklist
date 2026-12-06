/**
 * Left-column parts of the review workspace: rule trace, evidence timeline,
 * interactive claim cards, associations and the draft summary.
 */
import { useMutation } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useEffect, useRef, useState, type ReactElement } from "react";

import { reclassifyClaim, reviewClaim } from "../../api/endpoints";
import { CLAIM_TYPES, POLARITIES, staffLabel } from "../../api/types";
import type {
  BundleClaim,
  Claim,
  ClaimType,
  Polarity,
  RejectReasonCode,
  ReviewNeighbour,
  RuleTrace,
  Temporal,
} from "../../api/types";
import { claimDateText, ReviewStatusBadge, SourceLine } from "../../components/ClaimSummary";
import { Quote, VerifyScoresView } from "../../components/Evidence";
import { MaybeTier } from "../../components/TierBadge";
import { Badge, Button, cx, ErrorNotice, Field, Select, TextArea } from "../../components/ui";
import { parseSummary } from "../../lib/citations";
import {
  CLAIM_TYPE_LABELS,
  formatDatePrecise,
  formatProbability,
  POLARITY_LABELS,
  reviewReasonLabel,
  TRAJECTORY_LABELS,
  VERDICT_LABELS,
  yearOf,
} from "../../lib/format";
import { claimDecisionError, isCorrection, REJECT_REASONS } from "../../lib/validators";

// ── rule trace ─────────────────────────────────────────────────────────────

function compactJson(value: { [key: string]: unknown } | undefined): string {
  if (value === undefined) return "";
  return Object.entries(value)
    .map(([key, v]) => `${key}: ${typeof v === "object" ? JSON.stringify(v) : String(v)}`)
    .join(", ");
}

/**
 * Which rules fired, with their inputs. The trace is stored JSON passed
 * through by the API (every key may be absent on old rows); the versions are
 * fields of the assessment.
 */
export function RuleTraceView({
  trace,
  rulesetVersion,
  scorerVersion,
}: {
  trace: RuleTrace;
  rulesetVersion: number | string | null;
  scorerVersion: string | null;
}): ReactElement {
  const reviewReasons = trace.review_reasons ?? [];
  const rules = trace.rules ?? [];
  return (
    <div>
      <p className="mb-1 text-xs text-slate-600">
        Ruleset {rulesetVersion ?? "unknown"} · scorer {scorerVersion ?? "unknown"}
      </p>
      {reviewReasons.length > 0 ? (
        <p className="mb-2 flex flex-wrap items-center gap-1">
          <span className="text-slate-600">Review reasons:</span>
          {reviewReasons.map((reason) => (
            <Badge
              key={reason}
              tone={reason === "tier_requires_review" ? "neutral" : "warn"}
              title={reason}
            >
              {reviewReasonLabel(reason)}
            </Badge>
          ))}
        </p>
      ) : null}
      {rules.length === 0 ? <p className="text-slate-700">No rule entries stored.</p> : null}
      <table className="bb-table">
        <caption className="sr-only">Rule trace</caption>
        <thead>
          <tr>
            <th scope="col">Rule</th>
            <th scope="col">Fired</th>
            <th scope="col">Inputs</th>
            <th scope="col">Effect / why not</th>
          </tr>
        </thead>
        <tbody>
          {rules.map((rule) => (
            <tr key={`${rule.id}-${rule.variant ?? ""}`}>
              <th scope="row" className="font-mono font-medium whitespace-nowrap">
                {rule.id}
                {rule.variant ? ` (${rule.variant})` : ""}
              </th>
              <td>{rule.fired ? <Badge tone="info">fired</Badge> : <span>no</span>}</td>
              <td className="font-mono text-xs break-all">{compactJson(rule.inputs)}</td>
              <td className="text-xs">
                <span className="font-mono">{compactJson(rule.effect)}</span>
                {rule.why_not ? <span> {rule.why_not}</span> : null}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

// ── evidence timeline ──────────────────────────────────────────────────────

/**
 * Supporting and refuting claims by year, the latest support, the trajectory.
 * Information only: nothing here lowers a tier for dormancy (OD-10).
 */
export function EvidenceTimeline({
  temporal,
  implicatedMembers,
  onSelectClaim,
}: {
  temporal: Temporal;
  /** `rule_trace.temporal_internal.implicated_members` (console only). */
  implicatedMembers?: readonly { person_id: string; left_year: number | null }[];
  onSelectClaim: (claimId: string) => void;
}): ReactElement {
  const years = [...(temporal.by_year ?? [])].sort((a, b) => a.year - b.year);
  const max = years.reduce((m, y) => Math.max(m, y.supports, y.refutes), 1);
  const latestYear = temporal.latest_support ? yearOf(temporal.latest_support.date) : null;
  const barMax = 28;
  const colWidth = 34;

  return (
    <div>
      <p className="mb-2 flex flex-wrap items-center gap-2">
        <span>
          Trajectory: <strong>{TRAJECTORY_LABELS[temporal.trajectory]}</strong>
        </span>
        {temporal.latest_support ? (
          <button
            type="button"
            className="text-blue-800 underline"
            onClick={() => {
              if (temporal.latest_support) onSelectClaim(temporal.latest_support.claim_id);
            }}
          >
            Latest support:{" "}
            {formatDatePrecise(temporal.latest_support.date, temporal.latest_support.precision)}
          </button>
        ) : (
          <span>No dated support</span>
        )}
        {temporal.latest_refute ? (
          <button
            type="button"
            className="text-blue-800 underline"
            onClick={() => {
              if (temporal.latest_refute) onSelectClaim(temporal.latest_refute.claim_id);
            }}
          >
            Latest refutation:{" "}
            {formatDatePrecise(temporal.latest_refute.date, temporal.latest_refute.precision)}
          </button>
        ) : null}
      </p>
      {years.length > 0 ? (
        <>
          <svg
            width={years.length * colWidth + 8}
            height={barMax * 2 + 30}
            role="img"
            aria-label="Supporting claims above the line and refuting claims below it, per year. The same numbers are in the table that follows."
          >
            <line
              x1={0}
              x2={years.length * colWidth + 8}
              y1={barMax + 2}
              y2={barMax + 2}
              stroke="#334155"
            />
            {years.map((y, index) => {
              const x = index * colWidth + 8;
              const up = (y.supports / max) * barMax;
              const down = (y.refutes / max) * barMax;
              return (
                <g key={y.year}>
                  <rect x={x} y={barMax + 2 - up} width={18} height={up} fill="#1e293b" />
                  <rect
                    x={x}
                    y={barMax + 2}
                    width={18}
                    height={down}
                    fill="#ffffff"
                    stroke="#1e293b"
                    strokeDasharray="3 2"
                  />
                  {y.year === latestYear ? (
                    <path
                      d={`M${x + 9} ${barMax - up - 6} l4 -6 h-8 z`}
                      fill="#1e293b"
                      aria-hidden="true"
                    />
                  ) : null}
                  <text
                    x={x + 9}
                    y={barMax * 2 + 22}
                    textAnchor="middle"
                    fontSize="9"
                    fill="#334155"
                  >
                    {String(y.year).slice(2)}
                  </text>
                </g>
              );
            })}
          </svg>
          <details className="mt-1">
            <summary className="cursor-pointer text-xs text-slate-700">
              Claims per year (table)
            </summary>
            <table className="bb-table mt-1">
              <thead>
                <tr>
                  <th scope="col">Year</th>
                  <th scope="col">Supports</th>
                  <th scope="col">Refutes</th>
                </tr>
              </thead>
              <tbody>
                {years.map((y) => (
                  <tr key={y.year}>
                    <th scope="row" className="font-medium">
                      {y.year}
                      {y.year === latestYear ? " (latest support)" : ""}
                    </th>
                    <td>{y.supports}</td>
                    <td>{y.refutes}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </details>
        </>
      ) : (
        <p className="text-slate-700">No dated claims.</p>
      )}
      {temporal.recent_activity ? (
        <p className="mt-1 text-xs text-slate-700">
          Recent activity: {temporal.recent_activity.docs_last_24m} documents and{" "}
          {temporal.recent_activity.releases_last_24m} releases in the last 24 months.
        </p>
      ) : null}
      {implicatedMembers && implicatedMembers.length > 0 ? (
        <p className="mt-1 text-xs text-slate-700">
          Implicated members: {implicatedMembers.length};{" "}
          {implicatedMembers.filter((m) => m.left_year !== null).length} have left the band.
        </p>
      ) : null}
    </div>
  );
}

// ── claim card ─────────────────────────────────────────────────────────────

export type PanelMode = "approve" | "reject" | "correct";

function DecisionPanel({
  claim,
  mode,
  onDone,
  onCancel,
  onReload,
}: {
  claim: Claim;
  mode: PanelMode;
  onDone: () => void;
  onCancel: () => void;
  onReload: () => void;
}): ReactElement {
  const [claimType, setClaimType] = useState<ClaimType>(claim.claim_type);
  const [polarity, setPolarity] = useState<Polarity>(claim.polarity);
  const [reasonCode, setReasonCode] = useState<RejectReasonCode | "">("");
  const [note, setNote] = useState("");
  const [touched, setTouched] = useState(false);

  const corrected = isCorrection(claim, { claim_type: claimType, polarity });
  const decision = mode === "reject" ? "rejected" : "approved";
  const changesEarlier = claim.review_status !== "pending" && claim.review_status !== decision;

  let problem: string | null;
  if (mode === "correct") {
    problem = !corrected
      ? "Choose a different type or polarity."
      : note.trim().length === 0
        ? "A note is required for a reclassification."
        : null;
  } else {
    problem = claimDecisionError({
      decision,
      reasonCode: reasonCode === "" ? null : reasonCode,
      note,
      changesEarlierDecision: changesEarlier,
    });
  }

  const send = useMutation({
    mutationFn: (): Promise<Claim> => {
      const trimmed = note.trim();
      if (mode === "correct") {
        return reclassifyClaim(claim.id, claim.etag, claimType, polarity, trimmed);
      }
      return reviewClaim(claim.id, claim.etag, {
        decision,
        reason_code: mode === "reject" && reasonCode !== "" ? reasonCode : undefined,
        note: trimmed.length > 0 ? trimmed : undefined,
        corrected: corrected ? { claim_type: claimType, polarity } : undefined,
      });
    },
    onSuccess: onDone,
  });

  const title =
    mode === "approve"
      ? "Approve claim"
      : mode === "reject"
        ? "Reject claim"
        : "Correct type / polarity";

  return (
    <form
      className="mt-3 rounded border-2 border-blue-700 bg-blue-50 p-3"
      aria-label={title}
      onSubmit={(event) => {
        event.preventDefault();
        setTouched(true);
        if (problem === null) send.mutate();
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.stopPropagation();
          onCancel();
        }
      }}
    >
      <p className="mb-2 font-semibold">{title}</p>
      {mode === "reject" ? (
        <Field
          label="Reason code"
          hint="Source unreliable, duplicate, stale and other judge the source, repetition or time: they do not count as a model error. The other codes are labels for the models."
        >
          {({ id, describedBy }) => (
            <Select
              id={id}
              autoFocus
              value={reasonCode}
              aria-describedby={describedBy}
              onChange={(event) => {
                setReasonCode(event.target.value as RejectReasonCode | "");
              }}
            >
              <option value="">Choose…</option>
              {REJECT_REASONS.map((reason) => (
                <option key={reason.code} value={reason.code}>
                  {reason.label}
                  {reason.noteRequired ? " (note required)" : ""}
                  {reason.countsAsModelError ? "" : " — not a model error"}
                </option>
              ))}
            </Select>
          )}
        </Field>
      ) : null}
      <div className="grid grid-cols-2 gap-3">
        <Field label="Claim type" hint={`Model: ${CLAIM_TYPE_LABELS[claim.claim_type]}`}>
          {({ id, describedBy }) => (
            <Select
              id={id}
              autoFocus={mode === "correct"}
              value={claimType}
              aria-describedby={describedBy}
              onChange={(event) => {
                setClaimType(event.target.value as ClaimType);
              }}
            >
              {CLAIM_TYPES.map((type) => (
                <option key={type} value={type}>
                  {CLAIM_TYPE_LABELS[type]}
                </option>
              ))}
            </Select>
          )}
        </Field>
        <Field label="Polarity" hint={`Model: ${POLARITY_LABELS[claim.polarity]}`}>
          {({ id, describedBy }) => (
            <Select
              id={id}
              value={polarity}
              aria-describedby={describedBy}
              onChange={(event) => {
                setPolarity(event.target.value as Polarity);
              }}
            >
              {POLARITIES.map((p) => (
                <option key={p} value={p}>
                  {POLARITY_LABELS[p]}
                </option>
              ))}
            </Select>
          )}
        </Field>
      </div>
      {corrected ? (
        <p className="mb-2 text-xs">
          {mode === "reject"
            ? "The claim stays rejected; the corrected type is recorded as a label only."
            : "This is a reclassification: the claim is replaced by a new approved claim with the same quote."}
        </p>
      ) : null}
      <Field label="Note">
        {({ id }) => (
          <TextArea
            id={id}
            rows={2}
            value={note}
            onChange={(event) => {
              setNote(event.target.value);
            }}
          />
        )}
      </Field>
      {touched && problem !== null ? (
        <p role="alert" className="mb-2 font-medium text-red-800">
          <span aria-hidden="true">✕ </span>
          {problem}
        </p>
      ) : null}
      {send.isError ? (
        <div className="mb-2">
          <ErrorNotice error={send.error} onReload={onReload} />
        </div>
      ) : null}
      <div className="flex gap-2">
        <Button
          type="submit"
          variant={mode === "reject" ? "danger" : "primary"}
          busy={send.isPending}
          autoFocus={mode === "approve"}
        >
          {mode === "approve"
            ? corrected
              ? "Approve as corrected"
              : "Approve"
            : mode === "reject"
              ? "Reject"
              : "Reclassify"}
        </Button>
        <Button onClick={onCancel}>Cancel</Button>
      </div>
    </form>
  );
}

export function ClaimCard({
  claim,
  number,
  selected,
  countsOnce,
  readOnly,
  panel,
  translationBusy,
  onSelect,
  onOpenPanel,
  onClosePanel,
  onToggleTranslation,
  onDecided,
  onReload,
}: {
  claim: BundleClaim;
  /** Citation number in the draft summary, when cited. */
  number: number | null;
  selected: boolean;
  countsOnce: boolean;
  readOnly: boolean;
  panel: PanelMode | null;
  translationBusy: boolean;
  onSelect: () => void;
  onOpenPanel: (mode: PanelMode) => void;
  onClosePanel: () => void;
  onToggleTranslation: () => void;
  onDecided: () => void;
  onReload: () => void;
}): ReactElement {
  const ref = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (selected && ref.current && typeof ref.current.scrollIntoView === "function") {
      ref.current.scrollIntoView({ block: "nearest" });
    }
  }, [selected]);

  const human = claim.human_authored;
  const versions = Object.entries(claim.model_versions ?? {})
    .map(([stage, version]) => `${stage}: ${version}`)
    .join("\n");
  // The API sends `translation: null` both when there is none and after a
  // reviewer flagged it wrong. "Restore" is therefore offered for every
  // machine claim without a translation; the server answers 409
  // `not_flagged` when there is nothing to restore.
  const canRestoreTranslation = claim.translation === null && !human;

  return (
    <article
      ref={ref}
      aria-current={selected ? "true" : undefined}
      className={cx(
        "rounded border bg-white p-3",
        selected ? "border-2 border-blue-700 shadow-[inset_4px_0_0_#1d4ed8]" : "border-slate-300",
      )}
    >
      <div className="mb-2 flex flex-wrap items-center gap-2">
        <button
          type="button"
          className="font-semibold text-blue-900 underline"
          aria-pressed={selected}
          onClick={onSelect}
        >
          {number !== null ? `[${number}] ` : ""}
          {CLAIM_TYPE_LABELS[claim.claim_type]}
        </button>
        <Badge tone="neutral" mark={false}>
          {POLARITY_LABELS[claim.polarity]}
        </Badge>
        {claim.role ? (
          <Badge tone={claim.role === "decisive" ? "info" : "neutral"} mark={false}>
            {claim.role}
          </Badge>
        ) : null}
        <ReviewStatusBadge status={claim.review_status} />
        {/* The reject reason code is not on the claim; it is in the claim's history (GET /claims/{id}). */}
        <span className="text-xs text-slate-700">{claimDateText(claim)}</span>
        <span
          className="cursor-help text-xs text-slate-600 underline decoration-dotted"
          title={versions}
          tabIndex={0}
          aria-label={`Model versions: ${versions.replaceAll("\n", ", ")}`}
        >
          {human ? "human-authored" : "model versions"}
        </span>
      </div>

      <Quote quote={claim.quote} lang={claim.quote_lang} translation={claim.translation} />

      <div className="mt-2">
        <SourceLine claim={claim} />
        {countsOnce ? (
          <p className="mt-1 text-xs">
            <Badge tone="neutral" mark={false}>
              counts once
            </Badge>{" "}
            Another approved claim already comes from this independence group.
          </p>
        ) : null}
        {claim.attributed_to ? (
          <p className="mt-1 text-xs text-slate-700">Attributed to: {claim.attributed_to}</p>
        ) : null}
        {claim.review_note ? (
          <p className="mt-1 text-xs text-slate-700">
            Review note{claim.reviewed_by !== null ? ` (${staffLabel(claim.reviewed_by)})` : ""}:{" "}
            {claim.review_note}
          </p>
        ) : null}
      </div>

      {selected ? (
        <div className="mt-2">
          <p className="mb-1 text-xs text-slate-700">
            S5 verdict:{" "}
            <strong>
              {claim.verdict
                ? VERDICT_LABELS[claim.verdict]
                : human
                  ? "none (human-authored)"
                  : "none"}
            </strong>
            {claim.extract_confidence !== null
              ? ` · S3 type confidence ${formatProbability(claim.extract_confidence)}`
              : ""}
          </p>
          {claim.verify_scores ? <VerifyScoresView scores={claim.verify_scores} /> : null}
        </div>
      ) : null}

      {selected && !readOnly && panel === null ? (
        <div className="mt-3 flex flex-wrap gap-2">
          <Button
            size="sm"
            variant="primary"
            disabled={claim.review_status === "approved"}
            onClick={() => {
              onOpenPanel("approve");
            }}
          >
            Approve
          </Button>
          <Button
            size="sm"
            variant="danger"
            disabled={claim.review_status === "rejected"}
            onClick={() => {
              onOpenPanel("reject");
            }}
          >
            Reject
          </Button>
          <Button
            size="sm"
            onClick={() => {
              onOpenPanel("correct");
            }}
          >
            Correct type / polarity
          </Button>
          {claim.translation !== null ? (
            <Button size="sm" busy={translationBusy} onClick={onToggleTranslation}>
              Translation wrong
            </Button>
          ) : canRestoreTranslation ? (
            <Button size="sm" busy={translationBusy} onClick={onToggleTranslation}>
              Restore flagged translation
            </Button>
          ) : null}
        </div>
      ) : null}

      {selected && !readOnly && panel !== null ? (
        <DecisionPanel
          key={panel}
          claim={claim}
          mode={panel}
          onDone={onDecided}
          onCancel={onClosePanel}
          onReload={onReload}
        />
      ) : null}
    </article>
  );
}

// ── associations ───────────────────────────────────────────────────────────

export function Associations({ items }: { items: readonly ReviewNeighbour[] }): ReactElement {
  if (items.length === 0) return <p className="text-slate-700">No association features.</p>;
  return (
    <table className="bb-table">
      <caption className="sr-only">Associations with neighbouring entities</caption>
      <thead>
        <tr>
          <th scope="col">Neighbour</th>
          <th scope="col">Link</th>
          <th scope="col">Their tier</th>
          <th scope="col">Hop</th>
          <th scope="col">Contribution</th>
        </tr>
      </thead>
      <tbody>
        {items.map((item, index) => {
          // `contribution` is the stored rule-trace entry; `entity`, `tier` and
          // `reviewed` are what the API resolved for the neighbour now.
          const c = item.contribution;
          const neighbourId = item.entity?.id ?? c.neighbour;
          const name = item.entity?.name ?? c.name ?? c.neighbour;
          const kind = item.entity?.kind ?? c.kind;
          const tier = item.tier ?? c.tier ?? null;
          return (
            <tr key={`${c.neighbour}-${c.relation}-${index}`}>
              <td>
                <Link
                  to="/review/$entityId"
                  params={{ entityId: neighbourId }}
                  className="font-medium text-blue-800 underline"
                >
                  {name}
                </Link>
                {kind !== undefined ? (
                  <span className="text-xs text-slate-600"> ({kind})</span>
                ) : null}
              </td>
              <td>
                {c.relation.replaceAll("_", " ")}
                {typeof c.year === "number" ? ` (${c.year})` : ""}
              </td>
              <td>
                <MaybeTier tier={tier} none="unrated" compact />{" "}
                {c.from_unreviewed === true || item.reviewed === false ? (
                  <Badge tone="warn">from an unreviewed result</Badge>
                ) : null}
              </td>
              <td>{c.hop ?? "—"}</td>
              <td className="tabular-nums">
                {typeof c.contribution === "number" ? c.contribution.toFixed(2) : "—"}
              </td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}

// ── draft summary ──────────────────────────────────────────────────────────

/** The read-only template summary; citation markers select the claim. */
export function DraftSummary({
  summary,
  onSelectClaim,
}: {
  summary: string | null;
  onSelectClaim: (claimId: string) => void;
}): ReactElement {
  if (summary === null || summary.length === 0) {
    return <p className="text-slate-700">No summary yet.</p>;
  }
  return (
    <p className="leading-relaxed">
      {parseSummary(summary).map((part, index) =>
        part.kind === "text" ? (
          <span key={index}>{part.text}</span>
        ) : (
          <button
            key={index}
            type="button"
            className="mx-0.5 rounded border border-slate-500 px-1 text-xs font-medium text-blue-900"
            aria-label={`Citation ${part.number}: select the claim`}
            onClick={() => {
              onSelectClaim(part.claimId);
            }}
          >
            {part.number}
          </button>
        ),
      )}
    </p>
  );
}
