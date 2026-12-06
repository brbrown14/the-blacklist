/**
 * The rating block of a published band page and the two text blocks that
 * depend on it: the summary with citation links and the basis list.
 * Required elements per tier follow the table in pages.md.
 */
import type { MouseEvent, ReactElement } from "react";

import type { Assessment, Coverage } from "@/shared/api/types";
import { formatList, formatNumber, t, type MessageKey } from "@/shared/i18n";
import { claimAnchorId, parseSummary } from "@/shared/lib/citations";
import { formatTimestampDate } from "@/shared/lib/dates";
import { list } from "@/shared/lib/misc";
import { Notice, LINK_CLASS } from "@/shared/ui/basics";
import { TierBadge, TierMeaning } from "@/shared/ui/TierBadge";
import { coverageNoteFull, coverageNoteShort, fixed } from "@/shared/wording";

import { sourceName } from "../../hooks";

/** Claim types that record an association rather than the band's own conduct. */
const ASSOCIATION_CLAIM_TYPES = ["label_affiliation", "festival", "split"];

export interface RequiredElements {
  reviewedMark: boolean;
  automatedNotice: boolean;
  associationDisclaimer: boolean;
  fullCoverageNote: boolean;
}

/**
 * Which fixed elements a rating shows (pages.md, "Required elements per
 * tier"). The reviewed mark follows the `reviewed` flag, so a page never
 * claims a review that did not happen; tier 0 always carries the automated
 * notice and never the reviewed mark.
 */
export function requiredElements(
  tier: number,
  reviewed: boolean,
  claimCounts: Readonly<Record<string, number>>,
): RequiredElements {
  const hasAssociationClaims = ASSOCIATION_CLAIM_TYPES.some((type) => (claimCounts[type] ?? 0) > 0);
  return {
    reviewedMark: tier !== 0 && reviewed,
    automatedNotice: tier === 0 || !reviewed,
    associationDisclaimer: tier === 2 || ((tier === 1 || tier === 3) && hasAssociationClaims),
    fullCoverageNote: tier === 0,
  };
}

function coverageValues(coverage: Coverage): {
  documentsTotal: string;
  sourcesChecked: string;
  analysedAt: string;
  sourcesNotChecked: string;
} {
  const checked = list(coverage.sources_checked).map((entry) => sourceName(entry.source));
  const notChecked = list(coverage.sources_not_checked).map((code) => sourceName(code));
  return {
    documentsTotal: formatNumber(coverage.documents_total),
    sourcesChecked: checked.length > 0 ? formatList(checked) : t("coverage.noSources"),
    analysedAt: formatTimestampDate(coverage.analysed_at) ?? t("date.unknown"),
    sourcesNotChecked:
      notChecked.length > 0 ? formatList(notChecked, "disjunction") : t("coverage.noOtherSources"),
  };
}

const CONFIDENCE_KEYS: Record<string, MessageKey> = {
  low: "confidence.low",
  medium: "confidence.medium",
  high: "confidence.high",
};

export interface RatingPanelProps {
  assessment: Assessment;
  onOpenCoverage: () => void;
}

export function RatingPanel({ assessment, onOpenCoverage }: RatingPanelProps): ReactElement {
  const elements = requiredElements(
    assessment.tier,
    assessment.reviewed,
    assessment.claim_counts ?? {},
  );
  const values = coverageValues(assessment.coverage);
  const published = formatTimestampDate(assessment.published_at);
  const confidenceKey = CONFIDENCE_KEYS[assessment.confidence_band];
  return (
    <section aria-labelledby="rating-title" className="rounded-sm border border-line bg-panel p-5">
      <h2 id="rating-title" className="sr-only">
        {t("band.ratingTitle")}
      </h2>
      {assessment.under_dispute ? (
        <Notice tone="attention" role="note" className="mb-4">
          <p className="font-semibold">{fixed.dispute_notice}</p>
        </Notice>
      ) : null}
      <TierBadge state="published" tier={assessment.tier} size="lg" />
      <TierMeaning
        state="published"
        tier={assessment.tier}
        className="mt-3 max-w-3xl text-base leading-relaxed"
      />

      {elements.fullCoverageNote ? (
        <p className="mt-3 max-w-3xl border-l-4 border-line-strong pl-3 text-base leading-relaxed">
          {coverageNoteFull(values)}
        </p>
      ) : null}

      <ul className="mt-4 space-y-1 text-sm">
        {elements.reviewedMark ? (
          <li className="font-semibold">
            <span aria-hidden="true">✓ </span>
            {fixed.reviewed_mark}
          </li>
        ) : null}
        {elements.automatedNotice ? (
          <li className="font-semibold">{fixed.unreviewed_notice}</li>
        ) : null}
        {confidenceKey ? (
          <li>
            <span title={t("confidence.value", { value: assessment.confidence.toFixed(2) })}>
              {t(confidenceKey)}
            </span>{" "}
            <span className="text-muted">{t("confidence.explanation")}</span>
          </li>
        ) : null}
        {published ? (
          <li className="text-muted">{t("band.publishedOn", { date: published })}</li>
        ) : null}
      </ul>

      {elements.associationDisclaimer ? (
        <p className="mt-4 max-w-3xl text-sm leading-relaxed">{fixed.association_disclaimer}</p>
      ) : null}

      {!elements.fullCoverageNote ? (
        <p className="mt-4 max-w-3xl text-sm text-muted">{coverageNoteShort(values)}</p>
      ) : null}
      <p className="mt-1 text-sm">
        <button type="button" className={LINK_CLASS} onClick={onOpenCoverage}>
          {t("band.openCoverage")}
        </button>
      </p>
    </section>
  );
}

export interface CitationLinkProps {
  claimId: string;
  number: number;
  onCite: (claimId: string) => void;
}

/** Numbered link from the summary or basis to an evidence item. */
export function CitationLink({ claimId, number, onCite }: CitationLinkProps): ReactElement {
  const onClick = (event: MouseEvent<HTMLAnchorElement>): void => {
    event.preventDefault();
    onCite(claimId);
  };
  return (
    <sup className="ml-0.5 text-xs">
      <a
        href={`#${claimAnchorId(claimId)}`}
        onClick={onClick}
        className={LINK_CLASS}
        aria-label={t("citation.label", { number })}
      >
        [{number}]
      </a>
    </sup>
  );
}

export interface SummaryProps {
  summary: string;
  numbers: ReadonlyMap<string, number>;
  onCite: (claimId: string) => void;
}

/**
 * The templated summary. Markers `[c:<claim_id>]` become numbered links;
 * everything else is plain text. When the ties are dormant the summary
 * already ends with the dormancy note (assembled by the server).
 */
export function Summary({ summary, numbers, onCite }: SummaryProps): ReactElement {
  const segments = parseSummary(summary, numbers);
  return (
    <p className="max-w-3xl text-lg leading-relaxed">
      {segments.map((segment, index) =>
        segment.kind === "text" ? (
          <span key={index}>{segment.text}</span>
        ) : (
          <CitationLink
            key={index}
            claimId={segment.claimId}
            number={segment.number}
            onCite={onCite}
          />
        ),
      )}
    </p>
  );
}

export interface BasisListProps {
  basis: Assessment["basis"];
  numbers: ReadonlyMap<string, number>;
  onCite: (claimId: string) => void;
}

/** "Why this rating": the rules that applied, each with the claims it rests on. */
export function BasisList({ basis, numbers, onCite }: BasisListProps): ReactElement {
  const items = list(basis);
  if (items.length === 0) {
    return <p className="text-sm text-muted">{t("band.basisEmpty")}</p>;
  }
  return (
    <ul className="max-w-3xl list-disc space-y-2 pl-6">
      {items.map((item, index) => (
        <li key={`${item.rule}-${index}`} className="leading-relaxed">
          {item.text}
          {list(item.claim_ids).map((claimId) => {
            const number = numbers.get(claimId);
            return number === undefined ? null : (
              <CitationLink key={claimId} claimId={claimId} number={number} onCite={onCite} />
            );
          })}
        </li>
      ))}
    </ul>
  );
}
