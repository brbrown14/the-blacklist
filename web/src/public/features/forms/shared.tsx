/** Pieces shared by the dispute, tip and request-analysis forms. */
import type { ReactElement } from "react";

import { t, type MessageKey } from "@/shared/i18n";
import { CONTACT_EMAIL } from "@/shared/lib/site";
import type { IssueCode, ValidationIssue } from "@/shared/lib/validation";

import type { ChallengeStatus } from "./useChallenge";

const ISSUE_KEYS: Record<IssueCode, MessageKey> = {
  required: "validation.required",
  too_short: "validation.tooShort",
  too_long: "validation.tooLong",
  too_many: "validation.tooMany",
  email_invalid: "validation.emailInvalid",
  url_invalid: "validation.urlInvalid",
  url_scheme: "validation.urlScheme",
  url_host: "validation.urlHost",
  url_excluded: "validation.urlExcluded",
  role_invalid: "validation.required",
  consent_required: "validation.consentRequired",
};

/** Catalogue message for a validation issue. */
export function issueMessage(issue: ValidationIssue): string {
  const message = t(ISSUE_KEYS[issue.code], { limit: issue.limit ?? 0 });
  return issue.line !== undefined ? t("validation.onLine", { line: issue.line, message }) : message;
}

/** Adapter for react-hook-form `validate`: true when valid, else the message. */
export function rule<V>(check: (value: V) => ValidationIssue | null): (value: V) => true | string {
  return (value: V) => {
    const issue = check(value);
    return issue === null ? true : issueMessage(issue);
  };
}

export interface PowStatusProps {
  status: ChallengeStatus;
  /** True while the form is waiting for the check before sending. */
  waiting: boolean;
}

/** Polite announcement of the spam-protection check; silent unless it matters. */
export function PowStatus({ status, waiting }: PowStatusProps): ReactElement {
  let text = "";
  if (status === "error") text = t("pow.error");
  else if (waiting && status === "working") text = t("pow.working");
  else if (waiting) text = t("pow.sending");
  return (
    <p role="status" className="mt-2 min-h-5 text-sm text-muted">
      {text}
    </p>
  );
}

/** The forms need JavaScript; this names the alternative. */
export function ContactAlternative(): ReactElement {
  return (
    <p className="text-sm text-muted">
      {CONTACT_EMAIL
        ? t("form.contactAlternative", { email: CONTACT_EMAIL })
        : t("form.contactAlternativePending")}
    </p>
  );
}
