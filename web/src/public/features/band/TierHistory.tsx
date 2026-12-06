import type { ReactElement } from "react";

import type { HistoryItem } from "@/shared/api/types";
import { t } from "@/shared/i18n";
import { formatTimestampDate } from "@/shared/lib/dates";
import { TierBadge } from "@/shared/ui/TierBadge";
import { changeCauseLabel } from "@/shared/wording";

export type HistorySegment =
  | { kind: "period"; item: HistoryItem; first: boolean }
  | { kind: "gap"; from: string; to: string | null };

/**
 * Periods in order, with a gap segment wherever no rating was published
 * (a withdrawal shows only as that gap; api-spec.md).
 */
export function historySegments(items: readonly HistoryItem[]): HistorySegment[] {
  const sorted = [...items].sort((a, b) => Date.parse(a.from) - Date.parse(b.from));
  const segments: HistorySegment[] = [];
  sorted.forEach((item, index) => {
    segments.push({ kind: "period", item, first: index === 0 });
    const next = sorted[index + 1];
    const end = item.to ?? null;
    if (end !== null && next === undefined) {
      segments.push({ kind: "gap", from: end, to: null });
    } else if (end !== null && next !== undefined && Date.parse(next.from) > Date.parse(end)) {
      segments.push({ kind: "gap", from: end, to: next.from });
    }
  });
  return segments;
}

function periodText(from: string, to: string | null | undefined): string {
  const start = formatTimestampDate(from) ?? t("date.unknown");
  const end = to ? formatTimestampDate(to) : null;
  return end
    ? t("history.period", { from: start, to: end })
    : t("history.periodOpen", { from: start });
}

function causeText(item: HistoryItem, first: boolean): string {
  if (first && !item.change_cause) return t("history.firstRating");
  return changeCauseLabel(item.change_cause) ?? t("history.causeUnknown");
}

export interface TierHistoryProps {
  items: readonly HistoryItem[];
}

/**
 * Tier history: a horizontal strip of periods on wide screens, and the same
 * data as a table, which is what screen readers and narrow screens get.
 * Each change carries its cause; a change caused by the method, not the
 * evidence, is drawn with a dashed frame and shows its note.
 */
export function TierHistory({ items }: TierHistoryProps): ReactElement {
  const segments = historySegments(items);
  return (
    <div>
      <p className="mb-4 max-w-3xl text-sm text-muted">{t("history.intro")}</p>

      <ol aria-hidden="true" className="mb-6 hidden gap-2 md:flex">
        {segments.map((segment, index) =>
          segment.kind === "gap" ? (
            <li
              key={`gap-${index}`}
              className="flex-1 rounded-sm border border-dotted border-line-strong p-3 text-sm text-muted"
            >
              <p className="font-semibold">{t("history.gap")}</p>
              <p className="mt-1">{periodText(segment.from, segment.to)}</p>
            </li>
          ) : (
            <li
              key={`period-${index}`}
              className={[
                "flex-1 rounded-sm bg-panel p-3 text-sm",
                segment.item.change_cause === "method_change"
                  ? "border-2 border-dashed border-line-strong"
                  : "border border-line",
              ].join(" ")}
            >
              <TierBadge state="published" tier={segment.item.tier} size="sm" />
              <p className="mt-2 text-muted">{periodText(segment.item.from, segment.item.to)}</p>
              <p className="mt-1 font-semibold">{causeText(segment.item, segment.first)}</p>
              {segment.item.note ? <p className="mt-1">{segment.item.note}</p> : null}
            </li>
          ),
        )}
      </ol>

      <div className="overflow-x-auto md:sr-only">
        <table className="w-full border-collapse text-left text-sm">
          <caption className="mb-2 text-left font-semibold">{t("history.tableCaption")}</caption>
          <thead>
            <tr>
              <th scope="col" className="border-b-2 border-line-strong px-2 py-1.5">
                {t("history.colPeriod")}
              </th>
              <th scope="col" className="border-b-2 border-line-strong px-2 py-1.5">
                {t("history.colRating")}
              </th>
              <th scope="col" className="border-b-2 border-line-strong px-2 py-1.5">
                {t("history.colCause")}
              </th>
            </tr>
          </thead>
          <tbody>
            {segments.map((segment, index) =>
              segment.kind === "gap" ? (
                <tr key={`gap-${index}`} className="align-top">
                  <th scope="row" className="border-b border-line px-2 py-1.5 font-normal">
                    {periodText(segment.from, segment.to)}
                  </th>
                  <td className="border-b border-line px-2 py-1.5" colSpan={2}>
                    {t("history.gap")}
                  </td>
                </tr>
              ) : (
                <tr key={`period-${index}`} className="align-top">
                  <th scope="row" className="border-b border-line px-2 py-1.5 font-normal">
                    {periodText(segment.item.from, segment.item.to)}
                  </th>
                  <td className="border-b border-line px-2 py-1.5">
                    <TierBadge state="published" tier={segment.item.tier} size="sm" />
                  </td>
                  <td className="border-b border-line px-2 py-1.5">
                    {causeText(segment.item, segment.first)}
                    {segment.item.note ? (
                      <span className="mt-1 block text-muted">{segment.item.note}</span>
                    ) : null}
                  </td>
                </tr>
              ),
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
