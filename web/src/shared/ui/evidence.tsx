/**
 * Evidence primitives: `Quote`, `EffectiveDate`, `SourceLine`. All quoted and
 * source-supplied text is rendered as text nodes, never as HTML.
 */
import type { ReactElement, ReactNode } from "react";

import type { EvidenceSource } from "../api/types";
import { languageName, t, type MessageKey } from "../i18n";
import { formatPartialDate, formatTimestampDate, partialDateTimeAttr } from "../lib/dates";
import { effectiveDateText, fixed } from "../wording";
import { ExternalLink } from "./basics";

export interface QuoteProps {
  /** The quote in its original language, verbatim. */
  text: string;
  /** BCP 47 tag of the original. */
  lang?: string | null;
  /** Machine translation; null when none passed the faithfulness check. */
  translation?: string | null;
  /** Name of the translation model, shown with the label. */
  translationModel?: string | null;
  /** Language of the translation (the catalogue language in v1). */
  translationLang?: string;
}

function isEnglish(lang: string | null | undefined): boolean {
  return typeof lang === "string" && /^en(-|$)/i.test(lang);
}

/**
 * The original in a `<blockquote lang>`, the machine translation beneath,
 * labelled as such. The original is authoritative; when no reliable
 * translation exists for a non-English quote, that is stated.
 */
export function Quote({
  text,
  lang,
  translation,
  translationModel,
  translationLang = "en",
}: QuoteProps): ReactElement {
  const original = lang ? languageName(lang) : null;
  const needsTranslation = Boolean(lang) && !isEnglish(lang);
  return (
    <figure className="m-0">
      <blockquote
        lang={lang ?? undefined}
        dir="auto"
        className="border-l-4 border-line-strong pl-4 font-serif text-lg leading-relaxed whitespace-pre-line text-ink"
      >
        {text}
      </blockquote>
      {original && needsTranslation ? (
        <figcaption className="mt-1 pl-5 text-xs text-muted">
          {t("quote.originalLanguage", { language: original })}
        </figcaption>
      ) : null}
      {translation ? (
        <div className="mt-3 pl-5">
          <p className="text-xs font-semibold text-muted">{fixed.machine_translation}</p>
          <blockquote
            lang={translationLang}
            className="mt-1 text-base leading-relaxed whitespace-pre-line text-ink"
          >
            {translation}
          </blockquote>
          {translationModel ? (
            <p className="mt-1 text-xs text-muted">
              {t("quote.translationModel", { model: translationModel })}
            </p>
          ) : null}
        </div>
      ) : needsTranslation ? (
        <p className="mt-3 pl-5 text-xs text-muted">{fixed.no_translation}</p>
      ) : null}
    </figure>
  );
}

export interface EffectiveDateProps {
  /** `YYYY-MM-DD`, or null when the claim has no date. */
  date?: string | null;
  /** `day`, `month`, `year` or `unknown`. */
  precision?: string | null;
  /** `event`, `published` or `first_seen`: decides the wording. */
  source?: string | null;
  className?: string;
}

/** A date with its kind and at its precision: "in 2009", "reported in June 2015", "found 2027". */
export function EffectiveDate({
  date,
  precision,
  source,
  className,
}: EffectiveDateProps): ReactElement {
  const formatted = formatPartialDate(date, precision);
  if (formatted === null) {
    return <span className={className}>{t("date.unknown")}</span>;
  }
  return (
    <time dateTime={partialDateTimeAttr(date, precision)} className={className}>
      {effectiveDateText(source, formatted)}
    </time>
  );
}

const REPUTATION_KEYS: Record<string, MessageKey> = {
  primary: "reputation.primary",
  reference: "reputation.reference",
  journalism: "reputation.journalism",
  research: "reputation.research",
  crowd: "reputation.crowd",
  unknown: "reputation.unknown",
};

/** Reputation class in words ("journalism", "the band's own channel", …). */
export function reputationLabel(reputation: string): string {
  return t(REPUTATION_KEYS[reputation] ?? "reputation.unknown");
}

export interface SourceLineProps {
  source: EvidenceSource;
  /** Link to the source record page, built by the caller (router-specific). */
  archiveLink?: (label: string) => ReactNode;
}

/**
 * Where a claim comes from: domain, title, publication date, reputation
 * class in words, the archived-copy link and the original link.
 */
export function SourceLine({ source, archiveLink }: SourceLineProps): ReactElement {
  const published = formatTimestampDate(source.published_at);
  const archived = formatTimestampDate(source.fetched_at);
  const archivedLabel = archived
    ? t("source.archivedOn", { date: archived })
    : t("source.archived");
  return (
    <div className="text-sm text-muted">
      <p>
        <span className="font-semibold text-ink">{source.domain}</span>
        {source.title ? (
          <>
            {" · "}
            <cite className="not-italic text-ink" dir="auto">
              {source.title}
            </cite>
          </>
        ) : null}
      </p>
      <ul className="mt-1 flex flex-wrap gap-x-4 gap-y-1">
        <li>
          {published ? t("source.publishedOn", { date: published }) : t("source.publishedUnknown")}
        </li>
        <li>{t("source.kind", { kind: reputationLabel(source.reputation) })}</li>
        <li>{archiveLink ? archiveLink(archivedLabel) : archivedLabel}</li>
        <li>
          <ExternalLink href={source.url}>{t("source.original")}</ExternalLink>
        </li>
      </ul>
    </div>
  );
}
