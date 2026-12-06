import { useQuery } from "@tanstack/react-query";
import { useEffect, useRef, useState, type ReactElement } from "react";
import { useForm } from "react-hook-form";

import { ProblemError } from "@/shared/api/client";
import { fetchEvidence, queryKeys, submitDispute } from "@/shared/api/public-queries";
import type { Assessment, Band, DisputeCreated } from "@/shared/api/types";
import { t } from "@/shared/i18n";
import { formatTimestampDate } from "@/shared/lib/dates";
import { list } from "@/shared/lib/misc";
import { ROBOTS_NONE, pageTitle } from "@/shared/lib/seo";
import { DISPUTE_SLA_DAYS } from "@/shared/lib/site";
import {
  CLAIMANT_ROLES,
  LIMITS,
  buildDisputeBody,
  validateClaimIds,
  validateClaimantRole,
  validateConsent,
  validateDisputeBody,
  validateEvidenceUrls,
  validateOptionalEmail,
} from "@/shared/lib/validation";
import { BUTTON_CLASS, ErrorNotice, Loading, Notice, Page, PageHeading } from "@/shared/ui/basics";
import { Disambiguation } from "@/shared/ui/Disambiguation";
import {
  CHECK_CLASS,
  ErrorSummary,
  Field,
  Honeypot,
  INPUT_CLASS,
  type ErrorSummaryItem,
} from "@/shared/ui/form";
import { TierBadge } from "@/shared/ui/TierBadge";

import { ContactAlternative, PowStatus, issueMessage, rule } from "../features/forms/shared";
import { useChallenge, withChallenge } from "../features/forms/useChallenge";
import { SearchBox } from "../features/search/SearchBox";
import { claimTypeLabel, useBand, useMeta } from "../hooks";
import { useDocumentHead } from "../layout/useDocumentHead";
import { AppLink, bandRoute, parseDisputeNewSearch, useAppNavigate, usePageSearch } from "../nav";

interface DisputeValues {
  claimant_role: string;
  contact_email: string;
  body: string;
  evidence_urls: string;
  consent: boolean;
}

const ROLE_LABELS = {
  band_member: "dispute.role.band_member",
  representative: "dispute.role.representative",
  third_party: "dispute.role.third_party",
} as const;

/** API field name → DOM id of the control. */
const FIELD_IDS: Record<string, string> = {
  claimant_role: "dispute-role-band_member",
  contact_email: "dispute-email",
  body: "dispute-body",
  evidence_urls: "dispute-urls",
  consent: "dispute-consent",
  claim_ids: "dispute-claims",
};

function Intro(): ReactElement {
  return (
    <div className="mb-6 space-y-3 leading-relaxed">
      <p>{t("dispute.intro1")}</p>
      <p>{t("dispute.intro2", { days: DISPUTE_SLA_DAYS })}</p>
      <p>{t("dispute.intro3")}</p>
      <p>{t("dispute.intro4")}</p>
    </div>
  );
}

function Confirmation({ created }: { created: DisputeCreated }): ReactElement {
  const headingRef = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    headingRef.current?.focus();
  }, []);
  return (
    <Notice tone="info">
      <h2 ref={headingRef} tabIndex={-1} className="text-lg font-semibold">
        {t("dispute.doneTitle")}
      </h2>
      <p className="mt-2">{t("dispute.doneRef")}</p>
      <p className="my-2 font-mono text-2xl font-semibold tracking-wide">{created.public_ref}</p>
      <p className="font-semibold">{t("dispute.doneSave")}</p>
      <p className="mt-2">
        {t("dispute.doneDue", {
          date: formatTimestampDate(created.sla_due_at) ?? t("date.unknown"),
        })}
      </p>
      <p className="mt-2">
        <AppLink route={{ to: "/dispute/$ref", params: { ref: created.public_ref } }}>
          {t("dispute.doneStatusLink")}
        </AppLink>
      </p>
    </Notice>
  );
}

interface FormProps {
  band: Band;
  assessment: Assessment;
  initialClaim: string | null;
}

function DisputeForm({ band, assessment, initialClaim }: FormProps): ReactElement {
  const meta = useMeta();
  const challenge = useChallenge();
  const summaryRef = useRef<HTMLDivElement>(null);
  const [claimIds, setClaimIds] = useState<string[]>(initialClaim ? [initialClaim] : []);
  const [honeypot, setHoneypot] = useState("");
  const [busy, setBusy] = useState(false);
  const [submitError, setSubmitError] = useState<unknown>(null);
  const [created, setCreated] = useState<DisputeCreated | null>(null);
  const {
    register,
    handleSubmit,
    setError,
    watch,
    formState: { errors },
  } = useForm<DisputeValues>({
    defaultValues: {
      claimant_role: "",
      contact_email: "",
      body: "",
      evidence_urls: "",
      consent: false,
    },
    shouldFocusError: false,
  });

  const evidence = useQuery({
    queryKey: [...queryKeys.evidence(band.id, []), "dispute"],
    queryFn: ({ signal }) => fetchEvidence({ id: band.id, types: [], limit: 50 }, signal),
    staleTime: 60_000,
  });
  const claims = list(evidence.data?.items);
  const claimsIssue = validateClaimIds(claimIds);

  const focusSummary = (): void => {
    window.setTimeout(() => summaryRef.current?.focus(), 0);
  };

  const onValid = async (values: DisputeValues): Promise<void> => {
    if (claimsIssue !== null) {
      focusSummary();
      return;
    }
    const body = buildDisputeBody({
      entityId: band.id,
      assessmentId: assessment.id,
      claimIds,
      claimantRole: values.claimant_role,
      contactEmail: values.contact_email,
      body: values.body,
      evidenceUrls: values.evidence_urls,
      consent: values.consent,
    });
    if (body === null) return;
    setBusy(true);
    setSubmitError(null);
    try {
      if (honeypot.length > 0) {
        // Automated submission: dropped without telling the sender.
        setCreated({
          public_ref: "D-0000-0000-0000",
          status: "open",
          sla_due_at: "",
          status_url: "",
        });
        return;
      }
      setCreated(await withChallenge(challenge, (token) => submitDispute(body, token)));
    } catch (cause) {
      let mapped = false;
      if (cause instanceof ProblemError) {
        for (const fieldError of cause.fieldErrors) {
          const name = fieldError.field.replace(/\[\d+\]$/, "");
          if (
            name === "claimant_role" ||
            name === "contact_email" ||
            name === "body" ||
            name === "evidence_urls" ||
            name === "consent"
          ) {
            setError(name, { type: "server", message: fieldError.message });
            mapped = true;
          }
        }
      }
      if (!mapped) setSubmitError(cause);
      focusSummary();
    } finally {
      setBusy(false);
    }
  };

  if (created !== null) return <Confirmation created={created} />;

  const summaryItems: ErrorSummaryItem[] = [];
  if (claimsIssue !== null) {
    summaryItems.push({ fieldId: FIELD_IDS.claim_ids ?? "", message: issueMessage(claimsIssue) });
  }
  for (const name of [
    "claimant_role",
    "contact_email",
    "body",
    "evidence_urls",
    "consent",
  ] as const) {
    const message = errors[name]?.message;
    if (message) summaryItems.push({ fieldId: FIELD_IDS[name] ?? "", message });
  }
  const bodyLength = watch("body").trim().length;

  return (
    <form
      noValidate
      onFocus={challenge.prepare}
      onSubmit={(event) => void handleSubmit(onValid, focusSummary)(event)}
    >
      <ErrorSummary items={summaryItems} summaryRef={summaryRef} />

      <fieldset id="dispute-claims" tabIndex={-1} className="mb-6">
        <legend className="mb-1 text-sm font-semibold">
          {t("dispute.claimsLegend")}{" "}
          <span className="font-normal text-muted">{t("form.optional")}</span>
        </legend>
        <p className="mb-2 text-sm text-muted">
          {t("dispute.claimsHint", { max: LIMITS.claimIdsMax })}
        </p>
        {evidence.isPending ? <Loading /> : null}
        {evidence.isError ? (
          <p className="text-sm text-muted">{t("dispute.claimsUnavailable")}</p>
        ) : null}
        <ul className="space-y-2">
          {claims.map((claim) => {
            const id = `dispute-claim-${claim.claim_id}`;
            return (
              <li key={claim.claim_id} className="flex items-start gap-2 text-sm">
                <input
                  id={id}
                  type="checkbox"
                  className={CHECK_CLASS}
                  checked={claimIds.includes(claim.claim_id)}
                  onChange={(event) =>
                    setClaimIds((current) =>
                      event.target.checked
                        ? [...current, claim.claim_id]
                        : current.filter((entry) => entry !== claim.claim_id),
                    )
                  }
                />
                <label htmlFor={id}>
                  <span className="font-semibold">
                    {claimTypeLabel(meta.data, claim.claim_type)}
                  </span>
                  {" — "}
                  <span className="text-muted">{claim.source.domain}</span>
                  <span className="block" lang={claim.quote_lang ?? undefined} dir="auto">
                    {claim.quote.length > 200 ? `${claim.quote.slice(0, 200)}…` : claim.quote}
                  </span>
                </label>
              </li>
            );
          })}
        </ul>
        {claimsIssue !== null ? (
          <p className="mt-1 text-sm font-semibold text-attention-ink">
            {issueMessage(claimsIssue)}
          </p>
        ) : null}
      </fieldset>

      <fieldset
        className="mb-5"
        aria-describedby={errors.claimant_role ? "dispute-role-error" : undefined}
      >
        <legend className="mb-1 text-sm font-semibold">{t("dispute.roleLegend")}</legend>
        <ul className="space-y-1">
          {CLAIMANT_ROLES.map((role) => (
            <li key={role} className="flex items-start gap-2 text-sm">
              <input
                id={`dispute-role-${role}`}
                type="radio"
                value={role}
                className={CHECK_CLASS}
                {...register("claimant_role", { validate: rule(validateClaimantRole) })}
              />
              <label htmlFor={`dispute-role-${role}`}>{t(ROLE_LABELS[role])}</label>
            </li>
          ))}
        </ul>
        {errors.claimant_role?.message ? (
          <p id="dispute-role-error" className="mt-1 text-sm font-semibold text-attention-ink">
            {errors.claimant_role.message}
          </p>
        ) : null}
      </fieldset>

      <Field
        id="dispute-body"
        label={t("dispute.bodyLabel")}
        hint={t("dispute.bodyHint", { min: LIMITS.disputeBodyMin, max: LIMITS.disputeBodyMax })}
        error={errors.body?.message}
        required
      >
        {(control) => (
          <textarea
            {...control}
            rows={8}
            className={INPUT_CLASS}
            {...register("body", { validate: rule(validateDisputeBody) })}
          />
        )}
      </Field>
      <p className="-mt-4 mb-5 text-xs text-muted">
        {t("dispute.bodyCount", { count: bodyLength, max: LIMITS.disputeBodyMax })}
      </p>

      <Field
        id="dispute-urls"
        label={t("dispute.urlsLabel")}
        hint={t("dispute.urlsHint", { max: LIMITS.evidenceUrlsMax })}
        error={errors.evidence_urls?.message}
        optional
      >
        {(control) => (
          <textarea
            {...control}
            rows={3}
            inputMode="url"
            className={INPUT_CLASS}
            {...register("evidence_urls", { validate: rule(validateEvidenceUrls) })}
          />
        )}
      </Field>

      <Field
        id="dispute-email"
        label={t("dispute.emailLabel")}
        hint={t("dispute.emailHint")}
        error={errors.contact_email?.message}
        optional
      >
        {(control) => (
          <input
            {...control}
            type="email"
            autoComplete="email"
            className={INPUT_CLASS}
            {...register("contact_email", { validate: rule(validateOptionalEmail) })}
          />
        )}
      </Field>

      <div className="mb-5">
        <div className="flex items-start gap-2 text-sm">
          <input
            id="dispute-consent"
            type="checkbox"
            className={CHECK_CLASS}
            aria-describedby={errors.consent ? "dispute-consent-error" : undefined}
            aria-invalid={errors.consent ? true : undefined}
            {...register("consent", { validate: rule(validateConsent) })}
          />
          <label htmlFor="dispute-consent">
            {t("dispute.consentLabel")}{" "}
            <AppLink route={{ to: "/privacy" }}>{t("nav.privacy")}</AppLink>
          </label>
        </div>
        {errors.consent?.message ? (
          <p id="dispute-consent-error" className="mt-1 text-sm font-semibold text-attention-ink">
            {errors.consent.message}
          </p>
        ) : null}
      </div>

      <Honeypot id="dispute-website" value={honeypot} onChange={setHoneypot} />

      {submitError !== null ? <ErrorNotice error={submitError} className="mb-4" /> : null}
      <button type="submit" className={BUTTON_CLASS} disabled={busy}>
        {busy ? t("form.sending") : t("dispute.submit")}
      </button>
      <PowStatus status={challenge.status} waiting={busy} />
    </form>
  );
}

export function DisputeNewPage(): ReactElement {
  const search = usePageSearch(parseDisputeNewSearch);
  const navigate = useAppNavigate();
  const bandId = search.band ?? null;
  const query = useBand(bandId);
  const band = query.data;
  const assessment = band?.analysis_state === "published" ? (band.assessment ?? null) : null;

  useDocumentHead({
    title: pageTitle(t("dispute.title")),
    description: t("dispute.metaDescription"),
    robots: ROBOTS_NONE,
    canonicalPath: null,
  });

  return (
    <Page narrow>
      <PageHeading>{t("dispute.title")}</PageHeading>
      <Intro />
      <ContactAlternative />

      {bandId === null ? (
        <section aria-labelledby="pick-band" className="mt-6">
          <h2 id="pick-band" className="mb-2 font-serif text-xl font-semibold">
            {t("dispute.pickBand")}
          </h2>
          <SearchBox
            label={t("home.searchLabel")}
            onSubmitQuery={(q) => navigate({ to: "/search", search: { q } })}
            onSelectBand={(picked) => navigate({ to: "/dispute/new", search: { band: picked.id } })}
          />
        </section>
      ) : null}

      {bandId !== null && query.isPending ? <Loading /> : null}
      {bandId !== null && query.isError ? (
        <ErrorNotice error={query.error} onRetry={() => void query.refetch()} className="mt-6" />
      ) : null}

      {band ? (
        <section aria-labelledby="dispute-band" className="mt-6">
          <h2 id="dispute-band" className="mb-2 font-serif text-xl font-semibold">
            {t("dispute.aboutBand")}
          </h2>
          <div className="mb-6 rounded-sm border border-line bg-panel p-4">
            <p className="text-lg font-semibold">
              <AppLink route={bandRoute(band)}>
                <span dir="auto">{band.name}</span>
              </AppLink>
            </p>
            <Disambiguation
              aliases={list(band.aliases).map((alias) => alias.alias)}
              country={band.country}
              beginYear={band.begin_year}
              endYear={band.end_year}
              descriptor={band.disambiguation}
            />
            <p className="mt-2">
              <TierBadge state={band.analysis_state} tier={band.assessment?.tier} size="sm" />
            </p>
          </div>
          {assessment ? (
            <DisputeForm
              key={assessment.id}
              band={band}
              assessment={assessment}
              initialClaim={search.claim ?? null}
            />
          ) : (
            <Notice tone="neutral">
              <p>{t("dispute.noRating")}</p>
            </Notice>
          )}
        </section>
      ) : null}
    </Page>
  );
}
