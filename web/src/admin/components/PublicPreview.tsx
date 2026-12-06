import type { ReactElement } from "react";

import type { Tier } from "../api/types";
import { buildPublicPreview, forbiddenPhrases, type PreviewInput } from "../lib/wording";
import { TierBadge } from "./TierBadge";
import { Badge } from "./ui";

/**
 * Live preview of how a decision will read on the public site, built from the
 * wording contract only. Used in the override, approve and withdraw dialogs.
 */
export function PublicPreview({
  input,
  heading = "On the public page",
}: {
  input: PreviewInput;
  heading?: string;
}): ReactElement {
  const model = buildPublicPreview(input);
  const tier: Tier | null = input.state === "published" ? input.tier : null;
  const offending =
    input.overrideReason !== null ? forbiddenPhrases(input.overrideReason, tier) : [];

  return (
    <section aria-label={heading} className="rounded border border-slate-400 bg-slate-50 p-3">
      <p className="mb-2 text-xs font-semibold uppercase tracking-wide text-slate-600">{heading}</p>
      <div className="flex flex-wrap items-center gap-2">
        {tier !== null ? (
          <TierBadge tier={tier} />
        ) : (
          <Badge tone="neutral" mark={false}>
            {model.badgeLabel}
          </Badge>
        )}
        {model.reviewLine !== null ? (
          <Badge tone={model.reviewLineKind === "reviewed" ? "ok" : "neutral"}>
            {model.reviewLine}
          </Badge>
        ) : null}
        {model.confidenceBand !== null ? (
          <span className="text-xs text-slate-700">Confidence: {model.confidenceBand}</span>
        ) : null}
      </div>
      <p className="mt-2">{model.meaning}</p>
      {model.notices.map((notice) => (
        <p key={notice} className="mt-2 border-l-4 border-slate-500 pl-2">
          {notice}
        </p>
      ))}
      {model.overrideBasis !== null ? (
        <p className="mt-2">
          <span className="text-slate-600">Why this rating: </span>
          {model.overrideBasis}
        </p>
      ) : null}
      {model.dormancyNote !== null ? <p className="mt-2">{model.dormancyNote}</p> : null}
      {model.coverageNote !== null ? (
        <p className="mt-2 text-slate-800">
          {model.coverageAboveFold ? (
            <span className="text-slate-600">Shown above the fold: </span>
          ) : null}
          {model.coverageNote}
        </p>
      ) : null}
      {offending.length > 0 ? (
        <p
          role="alert"
          className="mt-2 rounded border border-amber-700 bg-amber-50 p-2 text-amber-950"
        >
          <span aria-hidden="true">! </span>
          The reason is shown publicly and contains wording the contract forbids for this tier:{" "}
          {offending.map((p) => `“${p}”`).join(", ")}. Describe the evidence, not the band.
        </p>
      ) : null}
    </section>
  );
}
