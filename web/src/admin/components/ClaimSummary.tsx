import { Link } from "@tanstack/react-router";
import type { ReactElement, ReactNode } from "react";

import type { Claim, ClaimRole, EntityBrief, ReviewStatus } from "../api/types";
import {
  CLAIM_TYPE_LABELS,
  effectiveDateText,
  formatDate,
  POLARITY_LABELS,
  REPUTATION_LABELS,
  VERDICT_LABELS,
} from "../lib/format";
import { Quote } from "./Evidence";
import { Badge, type Tone } from "./ui";

const STATUS_TONE: Record<ReviewStatus, Tone> = {
  pending: "warn",
  approved: "ok",
  rejected: "danger",
};

const STATUS_LABEL: Record<ReviewStatus, string> = {
  pending: "Pending",
  approved: "Approved",
  rejected: "Rejected",
};

export function ReviewStatusBadge({ status }: { status: ReviewStatus }): ReactElement {
  return <Badge tone={STATUS_TONE[status]}>{STATUS_LABEL[status]}</Badge>;
}

/** The effective date with its kind; "date unknown" when the claim has none. */
export function claimDateText(
  claim: Pick<Claim, "effective_date" | "effective_precision" | "effective_source">,
): string {
  if (claim.effective_precision === null || claim.effective_source === null) return "date unknown";
  return effectiveDateText(claim.effective_date, claim.effective_precision, claim.effective_source);
}

/** Source line of a claim: domain, reputation in words, weight, group, dates. */
export function SourceLine({ claim }: { claim: Claim }): ReactElement {
  const source = claim.source;
  return (
    <p className="text-xs text-slate-700">
      <Link
        to="/documents/$id"
        params={{ id: claim.doc_id }}
        search={{ chunk: claim.chunk_id, claim: claim.id }}
        className="font-medium text-blue-800 underline"
      >
        {source.title ?? source.domain}
      </Link>{" "}
      · {source.domain} · {REPUTATION_LABELS[source.reputation]} · weight {source.weight.toFixed(2)}{" "}
      · group <span className="font-mono">{source.independence_group}</span>
      {source.enabled ? "" : " · domain disabled"}
      {source.published_at ? ` · published ${formatDate(source.published_at)}` : ""} · archived{" "}
      {formatDate(source.fetched_at)}
    </p>
  );
}

/**
 * A read-only claim: type, polarity, role, status, the quote with its
 * labelled translation, effective date with its kind, and the source line.
 * The review workspace has its own interactive card; this one is for
 * disputes, spot checks and the entity page.
 */
export function ClaimSummary({
  claim,
  footer,
}: {
  /** A claim as the API returns it; `role` only exists in the review bundle. */
  claim: Claim & { role?: ClaimRole | null };
  footer?: ReactNode;
}): ReactElement {
  return (
    <article className="rounded border border-slate-300 bg-white p-3">
      <div className="mb-2 flex flex-wrap items-center gap-2">
        <span className="font-semibold">{CLAIM_TYPE_LABELS[claim.claim_type]}</span>
        <Badge tone="neutral" mark={false}>
          {POLARITY_LABELS[claim.polarity]}
        </Badge>
        {claim.role ? (
          <Badge tone={claim.role === "decisive" ? "info" : "neutral"} mark={false}>
            {claim.role}
          </Badge>
        ) : null}
        <ReviewStatusBadge status={claim.review_status} />
        {claim.verdict ? (
          <span className="text-xs text-slate-700">
            S5 verdict: {VERDICT_LABELS[claim.verdict]}
          </span>
        ) : claim.human_authored ? (
          <span className="text-xs text-slate-700">Human-authored</span>
        ) : (
          <span className="text-xs text-slate-700">No S5 verdict</span>
        )}
        <span className="text-xs text-slate-700">{claimDateText(claim)}</span>
      </div>
      <Quote quote={claim.quote} lang={claim.quote_lang} translation={claim.translation} />
      <div className="mt-2">
        <SourceLine claim={claim} />
      </div>
      {footer ? <div className="mt-2">{footer}</div> : null}
    </article>
  );
}

/** Entity name linking to the review workspace, with its disambiguation line. */
export function EntityCell({
  entity,
  to = "review",
}: {
  entity: EntityBrief;
  to?: "review" | "entity";
}): ReactElement {
  return (
    <div>
      {to === "review" ? (
        <Link
          to="/review/$entityId"
          params={{ entityId: entity.id }}
          className="font-medium text-blue-800 underline"
        >
          {entity.name}
        </Link>
      ) : (
        <Link
          to="/entities/$id"
          params={{ id: entity.id }}
          className="font-medium text-blue-800 underline"
        >
          {entity.name}
        </Link>
      )}
      <div className="text-xs text-slate-600">
        {[entity.disambiguation, entity.country ?? "country unknown"]
          .filter((part): part is string => typeof part === "string" && part.length > 0)
          .join(" · ")}
      </div>
    </div>
  );
}
