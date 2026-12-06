/**
 * Evidence display: the disambiguation block, quotes with their labelled
 * machine translation, and model probabilities.
 *
 * All evidence text is rendered as text nodes. Nothing here interprets
 * source text as HTML.
 */
import type { ReactElement } from "react";

import { wording } from "@/shared/wording/generated";

import type { EntityKind, ExternalId, NamedRef, VerifyScores } from "../api/types";
import { formatProbability, formatYears } from "../lib/format";

/** Languages written right to left get `dir="rtl"`; everything else `dir="auto"`. */
function quoteDir(lang: string): "rtl" | "auto" {
  const base = lang.toLowerCase().split("-")[0] ?? "";
  return ["ar", "he", "fa", "ur", "yi"].includes(base) ? "rtl" : "auto";
}

/**
 * A quote in its original language, with the machine translation underneath
 * (never instead of it), labelled as such. The API sends `translation: null`
 * both when there is none and after a reviewer flagged it wrong, so a
 * flagged translation is simply not shown.
 */
export function Quote({
  quote,
  lang,
  translation,
}: {
  quote: string;
  lang: string;
  translation: string | null;
}): ReactElement {
  return (
    <div>
      <blockquote
        lang={lang}
        dir={quoteDir(lang)}
        className="bb-evidence border-l-4 border-slate-500 pl-3 whitespace-pre-wrap break-words"
      >
        {quote}
      </blockquote>
      <p className="mt-0.5 text-xs text-slate-600">Original ({lang})</p>
      {translation !== null ? (
        <div className="mt-2">
          <p
            lang="en"
            className="bb-evidence border-l-4 border-dotted border-slate-400 pl-3 whitespace-pre-wrap break-words"
          >
            {translation}
          </p>
          <p className="mt-0.5 text-xs text-slate-600">{wording.fixed.machine_translation}</p>
        </div>
      ) : (
        <p className="mt-2 text-xs text-slate-600">{wording.fixed.no_translation}</p>
      )}
    </div>
  );
}

function ExternalIds({ ids }: { ids: readonly ExternalId[] }): ReactElement {
  if (ids.length === 0) return <span className="text-slate-600">no external IDs</span>;
  return (
    <ul className="flex flex-wrap gap-x-3 gap-y-0.5">
      {ids.map((ext) => (
        <li key={`${ext.source}:${ext.external_id}`}>
          <span className="text-slate-600">{ext.source}: </span>
          {ext.url ? (
            <a
              href={ext.url}
              target="_blank"
              rel="noopener noreferrer nofollow"
              className="font-mono text-blue-800 underline"
            >
              {ext.external_id}
            </a>
          ) : (
            <span className="font-mono">{ext.external_id}</span>
          )}
        </li>
      ))}
    </ul>
  );
}

/**
 * The disambiguation block, pinned at the top of every claim decision:
 * wrong-entity evidence is the main error the reviewer is there to catch.
 */
/**
 * What the block shows. The review bundle's entity carries all of it; the
 * spot-check entity has no members, labels, external IDs or same-name count,
 * and those rows are then left out.
 */
export interface DisambiguationEntity {
  name: string;
  kind: EntityKind;
  country: string | null;
  begin_year: number | null;
  end_year: number | null;
  disambiguation: string | null;
  members?: readonly NamedRef[];
  labels?: readonly NamedRef[];
  external_ids?: readonly ExternalId[];
  /** Number of OTHER active entities with the same name and kind. */
  same_name_entities?: number;
}

function names(items: readonly NamedRef[]): string {
  return items.length > 0 ? items.map((item) => item.name).join(", ") : "—";
}

export function Disambiguation({ entity }: { entity: DisambiguationEntity }): ReactElement {
  const others = entity.same_name_entities ?? 0;
  return (
    <div
      role="group"
      className="rounded border-2 border-slate-700 bg-white p-2"
      aria-label="Which entity this is"
    >
      <p className="font-semibold">
        {entity.name} <span className="font-normal text-slate-700">({entity.kind})</span>
      </p>
      <dl className="mt-1 grid grid-cols-[7rem_1fr] gap-x-2 gap-y-0.5 text-sm">
        <dt className="text-slate-600">Country</dt>
        <dd>{entity.country ?? "country unknown"}</dd>
        <dt className="text-slate-600">Years</dt>
        <dd>{formatYears(entity.begin_year, entity.end_year)}</dd>
        {entity.disambiguation ? (
          <>
            <dt className="text-slate-600">Descriptor</dt>
            <dd>{entity.disambiguation}</dd>
          </>
        ) : null}
        {/* Aliases are not part of the review bundle; they are on the entity page. */}
        {entity.members !== undefined ? (
          <>
            <dt className="text-slate-600">Members</dt>
            <dd>{names(entity.members)}</dd>
          </>
        ) : null}
        {entity.labels !== undefined ? (
          <>
            <dt className="text-slate-600">Labels</dt>
            <dd>{names(entity.labels)}</dd>
          </>
        ) : null}
        {entity.external_ids !== undefined ? (
          <>
            <dt className="text-slate-600">External IDs</dt>
            <dd>
              <ExternalIds ids={entity.external_ids} />
            </dd>
          </>
        ) : null}
      </dl>
      {others > 0 ? (
        <p className="mt-1 rounded border border-amber-700 bg-amber-50 px-2 py-1 font-medium text-amber-950">
          <span aria-hidden="true">! </span>
          {others} other {others === 1 ? "entity shares" : "entities share"} this name. Check that
          the evidence is about this one.
        </p>
      ) : null}
    </div>
  );
}

interface BarPart {
  label: string;
  value: number;
  /** SVG pattern/fill class; parts also differ by position and by their text. */
  fill: string;
}

/** A small stacked bar with every value also given as text. */
export function ProbabilityBar({
  title,
  parts,
}: {
  title: string;
  parts: readonly BarPart[];
}): ReactElement {
  const total = parts.reduce((sum, p) => sum + Math.max(0, p.value), 0);
  const width = 160;
  let offset = 0;
  return (
    <div>
      <p className="text-xs text-slate-600">{title}</p>
      <div className="flex items-center gap-2">
        <svg
          width={width}
          height={10}
          role="img"
          aria-label={`${title}: ${parts.map((p) => `${p.label} ${formatProbability(p.value)}`).join(", ")}`}
        >
          <rect x={0} y={0} width={width} height={10} fill="#e2e8f0" />
          {parts.map((part) => {
            const w = total > 0 ? (Math.max(0, part.value) / total) * width : 0;
            const x = offset;
            offset += w;
            return (
              <rect
                key={part.label}
                x={x}
                y={0}
                width={w}
                height={10}
                fill={part.fill}
                stroke="#ffffff"
                strokeWidth={1}
              />
            );
          })}
        </svg>
        <span className="text-xs tabular-nums">
          {parts.map((p) => `${p.label} ${formatProbability(p.value)}`).join(" · ")}
        </span>
      </div>
    </div>
  );
}

/**
 * S5 verify scores: the templated hypothesis that was tested, the
 * entailment / neutral / contradiction probabilities and the S4 subject
 * distribution. There is no free-text model rationale (G-15).
 */
export function VerifyScoresView({ scores }: { scores: VerifyScores }): ReactElement {
  // The scores are stored JSON passed through by the API: every part may be absent.
  const hasVerification =
    scores.p_entail !== undefined ||
    scores.p_neutral !== undefined ||
    scores.p_contra !== undefined;
  return (
    <div className="rounded border border-slate-300 bg-slate-50 p-2">
      {scores.hypothesis !== undefined ? (
        <>
          <p className="text-xs text-slate-600">Hypothesis tested (S5)</p>
          <p className="mb-1 italic">{scores.hypothesis}</p>
        </>
      ) : null}
      {hasVerification ? (
        <ProbabilityBar
          title="Verification (S5)"
          parts={[
            { label: "entail", value: scores.p_entail ?? 0, fill: "#1e3a8a" },
            { label: "neutral", value: scores.p_neutral ?? 0, fill: "#94a3b8" },
            { label: "contra", value: scores.p_contra ?? 0, fill: "#7f1d1d" },
          ]}
        />
      ) : null}
      {scores.s4 !== undefined ? (
        <ProbabilityBar
          title="Subject is this entity (S4)"
          parts={[
            { label: "yes", value: scores.s4.yes, fill: "#1e3a8a" },
            { label: "cannot tell", value: scores.s4.cannot_tell, fill: "#94a3b8" },
            { label: "no", value: scores.s4.no, fill: "#7f1d1d" },
          ]}
        />
      ) : null}
    </div>
  );
}
