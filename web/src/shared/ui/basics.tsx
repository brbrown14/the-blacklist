/**
 * Small presentational primitives shared by the public pages. Styling is
 * Tailwind classes only (the CSP forbids inline styles).
 */
import type { ReactElement, ReactNode } from "react";

import { ProblemError } from "../api/client";
import { t } from "../i18n";
import { safeHttpUrl } from "../lib/url";

export const LINK_CLASS =
  "text-accent underline decoration-1 underline-offset-2 hover:decoration-2 focus-visible:decoration-2";

export const BUTTON_CLASS =
  "inline-flex items-center justify-center rounded-sm border border-ink bg-ink px-4 py-2 text-sm font-semibold text-paper hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-60";

export const BUTTON_SECONDARY_CLASS =
  "inline-flex items-center justify-center rounded-sm border border-line-strong bg-panel px-4 py-2 text-sm font-semibold text-ink hover:border-ink disabled:cursor-not-allowed disabled:opacity-60";

export interface ExternalLinkProps {
  href: string;
  children: ReactNode;
  className?: string;
}

/**
 * Outbound link to a source or profile. Only `http(s)` URLs become links;
 * anything else is rendered as plain text. `rel` follows the security
 * section of frontend-architecture.md.
 */
export function ExternalLink({ href, children, className }: ExternalLinkProps): ReactElement {
  const safe = safeHttpUrl(href);
  if (safe === null) {
    return <span className={className}>{children}</span>;
  }
  return (
    <a href={safe} rel="noopener noreferrer nofollow" className={className ?? LINK_CLASS}>
      {children}
    </a>
  );
}

export type NoticeTone = "neutral" | "info" | "attention";

const NOTICE_CLASSES: Record<NoticeTone, string> = {
  neutral: "border-line bg-panel",
  info: "border-accent bg-panel",
  attention: "border-attention-line bg-attention-bg",
};

export interface NoticeProps {
  tone?: NoticeTone;
  title?: string;
  /** `status` announces politely, `alert` at once; omit for static text. */
  role?: "status" | "alert" | "note";
  className?: string;
  children: ReactNode;
}

export function Notice({
  tone = "neutral",
  title,
  role,
  className,
  children,
}: NoticeProps): ReactElement {
  return (
    <div
      role={role}
      className={[
        "rounded-sm border border-l-4 px-4 py-3 text-sm text-ink",
        NOTICE_CLASSES[tone],
        className ?? "",
      ].join(" ")}
    >
      {title ? <p className="mb-1 font-semibold">{title}</p> : null}
      {children}
    </div>
  );
}

export interface LoadingProps {
  label?: string;
}

/** Loading text, announced politely. No spinner animation. */
export function Loading({ label }: LoadingProps): ReactElement {
  return (
    <p role="status" className="py-6 text-sm text-muted">
      {label ?? t("state.loading")}
    </p>
  );
}

/** Human-readable message for any thrown value. */
export function errorMessage(error: unknown): string {
  if (error instanceof ProblemError) {
    if (error.isRateLimited) {
      return error.retryAfterSeconds !== null
        ? t("error.rateLimitedIn", { seconds: error.retryAfterSeconds })
        : t("error.rateLimited");
    }
    if (error.status === 0) return t("error.network");
    if (error.isUnavailable) return t("error.unavailable");
    if (error.isNotFound) return t("error.notFound");
    if (error.status === 409 || error.status === 422) {
      return error.detail ?? t("error.generic");
    }
  }
  return t("error.generic");
}

export interface ErrorNoticeProps {
  error: unknown;
  onRetry?: () => void;
  className?: string;
}

/** Inline error state: 429 with the retry delay, 503 with a retry button, and a fallback. */
export function ErrorNotice({ error, onRetry, className }: ErrorNoticeProps): ReactElement {
  const requestId = error instanceof ProblemError ? error.requestId : null;
  const canRetry =
    onRetry !== undefined && !(error instanceof ProblemError && error.isNotFound);
  return (
    <Notice tone="attention" role="alert" className={className}>
      <p>{errorMessage(error)}</p>
      {requestId ? (
        <p className="mt-1 text-xs text-muted">{t("error.requestId", { id: requestId })}</p>
      ) : null}
      {canRetry ? (
        <p className="mt-2">
          <button type="button" className={BUTTON_SECONDARY_CLASS} onClick={onRetry}>
            {t("action.retry")}
          </button>
        </p>
      ) : null}
    </Notice>
  );
}

export interface PageProps {
  children: ReactNode;
  /** Narrow column for prose and forms. */
  narrow?: boolean;
}

/** Page column inside `<main>`. */
export function Page({ children, narrow = false }: PageProps): ReactElement {
  return (
    <div className={["mx-auto w-full px-4 py-8", narrow ? "max-w-3xl" : "max-w-5xl"].join(" ")}>
      {children}
    </div>
  );
}

export interface PageHeadingProps {
  children: ReactNode;
  lead?: ReactNode;
}

/** The single `h1` of a page. */
export function PageHeading({ children, lead }: PageHeadingProps): ReactElement {
  return (
    <header className="mb-6">
      <h1 className="font-serif text-3xl font-semibold leading-tight text-ink">{children}</h1>
      {lead ? <p className="mt-2 text-base text-muted">{lead}</p> : null}
    </header>
  );
}

export interface SectionProps {
  id?: string;
  title: string;
  children: ReactNode;
  className?: string;
}

export function Section({ id, title, children, className }: SectionProps): ReactElement {
  return (
    <section aria-labelledby={id ? `${id}-title` : undefined} className={className ?? "mt-8"}>
      <h2 id={id ? `${id}-title` : undefined} className="mb-3 font-serif text-xl font-semibold">
        {title}
      </h2>
      {children}
    </section>
  );
}
