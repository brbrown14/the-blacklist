import { useState, type ReactElement, type ReactNode } from "react";

import { reasonLength } from "../lib/validators";
import { Dialog } from "./Dialog";
import { Button, ErrorNotice, Field, TextArea } from "./ui";

/**
 * A dialog that asks for a written reason or note before an action
 * (withdraw, send back, undo merge, reveal contact, reject a model, …).
 */
export function ReasonDialog({
  open,
  title,
  label,
  hint,
  confirmLabel,
  minLength = 1,
  required = true,
  danger = false,
  busy = false,
  error,
  onReload,
  children,
  onConfirm,
  onClose,
}: {
  open: boolean;
  title: string;
  /** Label of the text field, e.g. "Reason". */
  label: string;
  hint?: ReactNode;
  confirmLabel: string;
  /** Minimum length in characters when a reason is given or required. */
  minLength?: number;
  /** False when the note is optional. */
  required?: boolean;
  danger?: boolean;
  busy?: boolean;
  /** The failed mutation's error, shown inside the dialog. */
  error?: unknown;
  /** For a 412: reload the item. */
  onReload?: () => void;
  /** Extra content above the field, e.g. a public-wording preview. */
  children?: ReactNode;
  onConfirm: (text: string) => void;
  onClose: () => void;
}): ReactElement | null {
  const [text, setText] = useState("");
  const [touched, setTouched] = useState(false);
  const length = reasonLength(text);
  const tooShort = required ? length < minLength : length > 0 && length < minLength;
  const message = tooShort
    ? minLength > 1
      ? `At least ${minLength} characters (${length} so far).`
      : "This field is required."
    : null;

  function close(): void {
    setText("");
    setTouched(false);
    onClose();
  }

  return (
    <Dialog
      open={open}
      onClose={close}
      title={title}
      footer={
        <>
          <Button onClick={close}>Cancel</Button>
          <Button
            variant={danger ? "danger" : "primary"}
            busy={busy}
            onClick={() => {
              setTouched(true);
              if (!tooShort) onConfirm(text.trim());
            }}
          >
            {confirmLabel}
          </Button>
        </>
      }
    >
      {children}
      <Field
        label={required ? label : `${label} (optional)`}
        hint={hint}
        error={touched ? message : null}
        className="mt-3"
      >
        {({ id, describedBy, invalid }) => (
          <TextArea
            id={id}
            rows={4}
            value={text}
            aria-describedby={describedBy}
            aria-invalid={invalid || undefined}
            aria-required={required || undefined}
            onChange={(event) => {
              setText(event.target.value);
            }}
          />
        )}
      </Field>
      {minLength > 1 ? (
        <p className="text-xs text-slate-600" aria-live="polite">
          {length} / {minLength} characters minimum
        </p>
      ) : null}
      {error !== undefined && error !== null ? (
        <div className="mt-3">
          <ErrorNotice error={error} onReload={onReload} />
        </div>
      ) : null}
    </Dialog>
  );
}
