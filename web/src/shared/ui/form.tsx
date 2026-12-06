/**
 * Form primitives: a labelled field with hint and inline error tied together
 * by `aria-describedby`, and the error summary shown on a failed submit.
 */
import type { MouseEvent, ReactElement, ReactNode, Ref } from "react";

import { t } from "../i18n";
import { LINK_CLASS } from "./basics";

export const INPUT_CLASS =
  "block w-full rounded-sm border border-line-strong bg-panel px-3 py-2 text-base text-ink placeholder:text-muted aria-[invalid=true]:border-2 aria-[invalid=true]:border-attention-line";

export const CHECK_CLASS = "mt-1 h-4 w-4 shrink-0 accent-ink";

/** Attributes to spread onto the control of a `Field`. */
export interface FieldControlProps {
  id: string;
  "aria-describedby"?: string;
  "aria-invalid"?: boolean;
  "aria-required"?: boolean;
}

export interface FieldProps {
  id: string;
  label: string;
  hint?: ReactNode;
  error?: string | null;
  required?: boolean;
  /** Marks the label "(optional)". */
  optional?: boolean;
  children: (control: FieldControlProps) => ReactNode;
}

export function fieldErrorId(id: string): string {
  return `${id}-error`;
}

export function fieldHintId(id: string): string {
  return `${id}-hint`;
}

export function Field({
  id,
  label,
  hint,
  error,
  required = false,
  optional = false,
  children,
}: FieldProps): ReactElement {
  const describedBy = [hint ? fieldHintId(id) : null, error ? fieldErrorId(id) : null]
    .filter((value): value is string => value !== null)
    .join(" ");
  const control: FieldControlProps = {
    id,
    "aria-describedby": describedBy.length > 0 ? describedBy : undefined,
    "aria-invalid": error ? true : undefined,
    "aria-required": required ? true : undefined,
  };
  return (
    <div className="mb-5">
      <label htmlFor={id} className="mb-1 block text-sm font-semibold text-ink">
        {label}
        {optional ? (
          <span className="font-normal text-muted"> {t("form.optional")}</span>
        ) : null}
      </label>
      {hint ? (
        <p id={fieldHintId(id)} className="mb-1 text-sm text-muted">
          {hint}
        </p>
      ) : null}
      {children(control)}
      {error ? (
        <p id={fieldErrorId(id)} className="mt-1 text-sm font-semibold text-attention-ink">
          {error}
        </p>
      ) : null}
    </div>
  );
}

export interface ErrorSummaryItem {
  /** DOM id of the control the message belongs to. */
  fieldId: string;
  message: string;
}

export interface ErrorSummaryProps {
  items: readonly ErrorSummaryItem[];
  /** Receives focus after a failed submit. */
  summaryRef?: Ref<HTMLDivElement>;
}

/** List of problems with links that move focus to the fields. Renders nothing when empty. */
export function ErrorSummary({ items, summaryRef }: ErrorSummaryProps): ReactElement | null {
  if (items.length === 0) return null;
  const focusField = (event: MouseEvent<HTMLAnchorElement>, fieldId: string): void => {
    const target = document.getElementById(fieldId);
    if (target) {
      event.preventDefault();
      target.focus();
    }
  };
  return (
    <div
      ref={summaryRef}
      tabIndex={-1}
      role="alert"
      className="mb-6 rounded-sm border-2 border-attention-line bg-attention-bg px-4 py-3"
    >
      <h2 className="text-base font-semibold text-ink">{t("form.errorSummaryTitle")}</h2>
      <ul className="mt-2 list-disc pl-5 text-sm">
        {items.map((item) => (
          <li key={`${item.fieldId}:${item.message}`}>
            <a
              href={`#${item.fieldId}`}
              className={LINK_CLASS}
              onClick={(event) => focusField(event, item.fieldId)}
            >
              {item.message}
            </a>
          </li>
        ))}
      </ul>
    </div>
  );
}

export interface HoneypotProps {
  id: string;
  value: string;
  onChange: (value: string) => void;
}

/**
 * Hidden field that people never see or reach. A filled value marks an
 * automated submission, which the form then drops (abuse-protection.md).
 */
export function Honeypot({ id, value, onChange }: HoneypotProps): ReactElement {
  return (
    <div className="hidden" aria-hidden="true">
      <label htmlFor={id}>{t("form.honeypotLabel")}</label>
      <input
        id={id}
        name="website"
        type="text"
        tabIndex={-1}
        autoComplete="off"
        value={value}
        onChange={(event) => onChange(event.target.value)}
      />
    </div>
  );
}
