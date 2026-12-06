/**
 * The console's own UI primitives. Plain elements with Tailwind classes; no
 * component library, so the admin bundle depends on nothing outside
 * `src/admin/` except the wording contract.
 */
import {
  useEffect,
  useId,
  useState,
  type ComponentProps,
  type ReactElement,
  type ReactNode,
} from "react";

import { describeError } from "../lib/errors";

export function cx(...parts: (string | false | null | undefined)[]): string {
  return parts.filter((p): p is string => typeof p === "string" && p.length > 0).join(" ");
}

// ── buttons ────────────────────────────────────────────────────────────────

export type ButtonVariant = "primary" | "secondary" | "danger" | "ghost";

const BUTTON_VARIANTS: Record<ButtonVariant, string> = {
  primary: "bg-blue-700 text-white border-blue-800 hover:bg-blue-800",
  secondary: "bg-white text-slate-900 border-slate-500 hover:bg-slate-100",
  danger: "bg-white text-red-800 border-red-700 hover:bg-red-50",
  ghost: "bg-transparent text-blue-800 border-transparent hover:bg-slate-100 underline",
};

export interface ButtonProps extends ComponentProps<"button"> {
  variant?: ButtonVariant;
  size?: "sm" | "md";
  /** Shows "…" and disables the button while a request runs. */
  busy?: boolean;
}

export function Button({
  variant = "secondary",
  size = "md",
  busy = false,
  disabled,
  className,
  children,
  type,
  ...rest
}: ButtonProps): ReactElement {
  return (
    <button
      {...rest}
      type={type ?? "button"}
      disabled={disabled === true || busy}
      aria-busy={busy || undefined}
      className={cx(
        "inline-flex items-center justify-center gap-1.5 rounded border font-medium",
        "disabled:cursor-not-allowed disabled:opacity-55",
        size === "sm" ? "px-2 py-0.5 text-xs" : "px-3 py-1.5 text-sm",
        BUTTON_VARIANTS[variant],
        className,
      )}
    >
      {children}
      {busy ? <span aria-hidden="true">…</span> : null}
    </button>
  );
}

// ── badges and small text ──────────────────────────────────────────────────

export type Tone = "neutral" | "info" | "ok" | "warn" | "danger";

const TONES: Record<Tone, string> = {
  neutral: "bg-slate-100 text-slate-800 border-slate-400",
  info: "bg-blue-50 text-blue-900 border-blue-600",
  ok: "bg-emerald-50 text-emerald-900 border-emerald-700",
  warn: "bg-amber-50 text-amber-950 border-amber-700",
  danger: "bg-red-50 text-red-900 border-red-700",
};

/** Marks that go with a tone, so the tone is never colour alone. */
const TONE_MARKS: Record<Tone, string> = {
  neutral: "",
  info: "i",
  ok: "✓",
  warn: "!",
  danger: "✕",
};

export function Badge({
  tone = "neutral",
  mark = true,
  title,
  children,
}: {
  tone?: Tone;
  /** Set false when the text already says it all. */
  mark?: boolean;
  title?: string;
  children: ReactNode;
}): ReactElement {
  const symbol = TONE_MARKS[tone];
  return (
    <span
      title={title}
      className={cx(
        "inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-xs font-medium whitespace-nowrap",
        TONES[tone],
      )}
    >
      {mark && symbol.length > 0 ? <span aria-hidden="true">{symbol}</span> : null}
      {children}
    </span>
  );
}

export function Kbd({ children }: { children: ReactNode }): ReactElement {
  return <kbd className="bb-kbd">{children}</kbd>;
}

export function Muted({ children }: { children: ReactNode }): ReactElement {
  return <span className="text-slate-600">{children}</span>;
}

// ── layout blocks ──────────────────────────────────────────────────────────

export function PageHeader({
  title,
  description,
  actions,
}: {
  title: string;
  description?: ReactNode;
  actions?: ReactNode;
}): ReactElement {
  return (
    <header className="mb-4 flex items-start justify-between gap-4">
      <div>
        <h1 className="text-xl font-semibold">{title}</h1>
        {description ? <p className="mt-1 max-w-4xl text-slate-700">{description}</p> : null}
      </div>
      {actions ? <div className="flex shrink-0 items-center gap-2">{actions}</div> : null}
    </header>
  );
}

export function Panel({
  title,
  actions,
  children,
  className,
  headingLevel = 2,
}: {
  title?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
  headingLevel?: 2 | 3;
}): ReactElement {
  const headingClass = "text-sm font-semibold";
  return (
    <section className={cx("rounded border border-slate-300 bg-white", className)}>
      {title !== undefined || actions !== undefined ? (
        <div className="flex items-center justify-between gap-2 border-b border-slate-200 px-3 py-2">
          {headingLevel === 2 ? (
            <h2 className={headingClass}>{title}</h2>
          ) : (
            <h3 className={headingClass}>{title}</h3>
          )}
          {actions ? <div className="flex items-center gap-2">{actions}</div> : null}
        </div>
      ) : null}
      <div className="p-3">{children}</div>
    </section>
  );
}

/** A definition list row: label and value. */
export function Fact({ label, children }: { label: string; children: ReactNode }): ReactElement {
  return (
    <div className="flex gap-2 py-0.5">
      <dt className="w-40 shrink-0 text-slate-600">{label}</dt>
      <dd className="min-w-0 break-words">{children}</dd>
    </div>
  );
}

// ── states ─────────────────────────────────────────────────────────────────

export function Loading({ label = "Loading" }: { label?: string }): ReactElement {
  return (
    <p role="status" aria-live="polite" className="p-4 text-slate-600">
      {label}…
    </p>
  );
}

export function EmptyState({ children }: { children: ReactNode }): ReactElement {
  return (
    <p className="rounded border border-dashed border-slate-400 p-6 text-center text-slate-700">
      {children}
    </p>
  );
}

/**
 * A failed read or action. A 412 gets the reload prompt (optimistic
 * concurrency); validation problems list their field errors.
 */
export function ErrorNotice({
  error,
  onRetry,
  onReload,
}: {
  error: unknown;
  /** For failed reads. */
  onRetry?: () => void;
  /** For stale items: reload the item's data. */
  onReload?: () => void;
}): ReactElement {
  const view = describeError(error);
  return (
    <div role="alert" className="rounded border-2 border-red-700 bg-red-50 p-3 text-red-950">
      <p className="font-semibold">
        <span aria-hidden="true">✕ </span>
        {view.title}
      </p>
      <p className="mt-1">{view.message}</p>
      {view.fieldErrors.length > 0 ? (
        <ul className="mt-1 list-disc pl-5">
          {view.fieldErrors.map((fe) => (
            <li key={`${fe.field}:${fe.code}`}>
              <span className="font-mono">{fe.field}</span>: {fe.message}
            </li>
          ))}
        </ul>
      ) : null}
      <div className="mt-2 flex gap-2">
        {view.kind === "stale" && onReload ? (
          <Button variant="primary" size="sm" onClick={onReload}>
            Reload this item
          </Button>
        ) : null}
        {view.kind !== "stale" && onRetry ? (
          <Button size="sm" onClick={onRetry}>
            Try again
          </Button>
        ) : null}
      </div>
    </div>
  );
}

export function Notice({
  tone = "info",
  title,
  children,
  actions,
}: {
  tone?: Tone;
  title?: string;
  children: ReactNode;
  actions?: ReactNode;
}): ReactElement {
  const symbol = TONE_MARKS[tone];
  return (
    <div
      role={tone === "danger" || tone === "warn" ? "alert" : "status"}
      className={cx("flex items-start justify-between gap-3 rounded border-2 p-3", TONES[tone])}
    >
      <div>
        {title ? (
          <p className="font-semibold">
            {symbol.length > 0 ? <span aria-hidden="true">{symbol} </span> : null}
            {title}
          </p>
        ) : null}
        <div>{children}</div>
      </div>
      {actions ? <div className="flex shrink-0 items-center gap-2">{actions}</div> : null}
    </div>
  );
}

export function LoadMore({
  hasMore,
  loading,
  onClick,
}: {
  hasMore: boolean;
  loading: boolean;
  onClick: () => void;
}): ReactElement | null {
  if (!hasMore) return null;
  return (
    <div className="mt-3 text-center">
      <Button onClick={onClick} busy={loading}>
        Load more
      </Button>
    </div>
  );
}

// ── form fields ────────────────────────────────────────────────────────────

export function Field({
  label,
  hint,
  error,
  children,
  className,
}: {
  label: string;
  hint?: ReactNode;
  error?: string | null;
  /** Receives the IDs to put on the control. */
  children: (ids: { id: string; describedBy: string | undefined; invalid: boolean }) => ReactNode;
  className?: string;
}): ReactElement {
  const id = useId();
  const hintId = `${id}-hint`;
  const errorId = `${id}-error`;
  const hasError = typeof error === "string" && error.length > 0;
  const describedBy = cx(hint ? hintId : null, hasError ? errorId : null);
  return (
    <div className={cx("mb-3", className)}>
      <label htmlFor={id} className="mb-1 block font-medium">
        {label}
      </label>
      {children({
        id,
        describedBy: describedBy.length > 0 ? describedBy : undefined,
        invalid: hasError,
      })}
      {hint ? (
        <p id={hintId} className="mt-1 text-xs text-slate-600">
          {hint}
        </p>
      ) : null}
      {hasError ? (
        <p id={errorId} className="mt-1 text-xs font-medium text-red-800">
          <span aria-hidden="true">✕ </span>
          {error}
        </p>
      ) : null}
    </div>
  );
}

export function TextInput({ className, ...rest }: ComponentProps<"input">): ReactElement {
  return <input {...rest} className={cx("bb-input", className)} />;
}

export function TextArea({ className, ...rest }: ComponentProps<"textarea">): ReactElement {
  return <textarea {...rest} className={cx("bb-input", className)} />;
}

export function Select({ className, children, ...rest }: ComponentProps<"select">): ReactElement {
  return (
    <select {...rest} className={cx("bb-input", className)}>
      {children}
    </select>
  );
}

export function Checkbox({
  label,
  className,
  ...rest
}: Omit<ComponentProps<"input">, "type"> & { label: ReactNode }): ReactElement {
  return (
    <label className={cx("inline-flex items-center gap-2", className)}>
      <input {...rest} type="checkbox" className="h-4 w-4" />
      <span>{label}</span>
    </label>
  );
}

// ── progress ───────────────────────────────────────────────────────────────

/** A labelled progress bar with its numbers as text ("12 / 40"). */
export function Progress({
  value,
  max,
  label,
}: {
  value: number;
  max: number;
  label: string;
}): ReactElement {
  return (
    <div className="flex items-center gap-2">
      <progress
        className="h-2 w-28"
        value={max > 0 ? Math.min(value, max) : 0}
        max={max > 0 ? max : 1}
        aria-label={label}
      />
      <span className="tabular-nums text-slate-700">
        {value} / {max}
      </span>
    </div>
  );
}

// ── time ───────────────────────────────────────────────────────────────────

/** Current time, refreshed on an interval, for ages and SLA clocks. */
export function useNow(intervalMs = 30_000): number {
  const [now, setNow] = useState<number>(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => {
      setNow(Date.now());
    }, intervalMs);
    return () => {
      window.clearInterval(timer);
    };
  }, [intervalMs]);
  return now;
}
