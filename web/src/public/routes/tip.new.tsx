import { useEffect, useRef, useState, type ReactElement } from "react";
import { useForm } from "react-hook-form";

import { ProblemError } from "@/shared/api/client";
import { submitTip } from "@/shared/api/public-queries";
import { formatList, t } from "@/shared/i18n";
import { ROBOTS_NONE, pageTitle } from "@/shared/lib/seo";
import {
  DEFAULT_EXCLUDED_SOURCES,
  LIMITS,
  buildTipBody,
  validateEntityName,
  validateTipNote,
  validateTipUrl,
} from "@/shared/lib/validation";
import { BUTTON_CLASS, ErrorNotice, Notice, Page, PageHeading } from "@/shared/ui/basics";
import {
  ErrorSummary,
  Field,
  Honeypot,
  INPUT_CLASS,
  type ErrorSummaryItem,
} from "@/shared/ui/form";

import { ContactAlternative, PowStatus, rule } from "../features/forms/shared";
import { useChallenge, withChallenge } from "../features/forms/useChallenge";
import { sourceName, useBand, useMeta } from "../hooks";
import { useDocumentHead } from "../layout/useDocumentHead";
import { AppLink, bandRoute, parseTipNewSearch, usePageSearch } from "../nav";

interface TipValues {
  entity_name: string;
  url: string;
  note: string;
}

const FIELD_IDS = { entity_name: "tip-name", url: "tip-url", note: "tip-note" } as const;

function Received(): ReactElement {
  const ref = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    ref.current?.focus();
  }, []);
  return (
    <Notice tone="info">
      <h2 ref={ref} tabIndex={-1} className="text-lg font-semibold">
        {t("tip.doneTitle")}
      </h2>
      <p className="mt-2">{t("tip.doneBody")}</p>
    </Notice>
  );
}

/** Tip form: a URL and a note. Tips are leads for research and are never published. */
export function TipNewPage(): ReactElement {
  const search = usePageSearch(parseTipNewSearch);
  const bandId = search.band ?? null;
  const band = useBand(bandId).data;
  const meta = useMeta();
  const excluded = meta.data?.excluded_sources ?? DEFAULT_EXCLUDED_SOURCES;
  const challenge = useChallenge();
  const summaryRef = useRef<HTMLDivElement>(null);
  const [honeypot, setHoneypot] = useState("");
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const [submitError, setSubmitError] = useState<unknown>(null);
  const {
    register,
    handleSubmit,
    setError,
    formState: { errors },
  } = useForm<TipValues>({
    defaultValues: { entity_name: search.name ?? "", url: "", note: "" },
    shouldFocusError: false,
  });

  useDocumentHead({
    title: pageTitle(t("tip.title")),
    description: t("tip.metaDescription"),
    robots: ROBOTS_NONE,
    canonicalPath: null,
  });

  const focusSummary = (): void => {
    window.setTimeout(() => summaryRef.current?.focus(), 0);
  };

  const onValid = async (values: TipValues): Promise<void> => {
    setBusy(true);
    setSubmitError(null);
    try {
      if (honeypot.length === 0) {
        const body = buildTipBody({
          entityId: bandId,
          entityName: values.entity_name,
          url: values.url,
          note: values.note,
        });
        await withChallenge(challenge, (token) => submitTip(body, token));
      }
      setDone(true);
    } catch (cause) {
      let mapped = false;
      if (cause instanceof ProblemError) {
        for (const fieldError of cause.fieldErrors) {
          if (
            fieldError.field === "entity_name" ||
            fieldError.field === "url" ||
            fieldError.field === "note"
          ) {
            setError(fieldError.field, { type: "server", message: fieldError.message });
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

  const summaryItems: ErrorSummaryItem[] = [];
  for (const name of ["entity_name", "url", "note"] as const) {
    const message = errors[name]?.message;
    if (message) summaryItems.push({ fieldId: FIELD_IDS[name], message });
  }

  return (
    <Page narrow>
      <PageHeading>{t("tip.title")}</PageHeading>
      <div className="mb-6 space-y-3 leading-relaxed">
        <p>{t("tip.intro1")}</p>
        <p>{t("tip.intro2")}</p>
        <p>
          {t("tip.intro3", {
            platforms: formatList(
              excluded.map((code) => sourceName(code)),
              "disjunction",
            ),
          })}
        </p>
      </div>
      <ContactAlternative />

      {done ? (
        <Received />
      ) : (
        <form
          noValidate
          className="mt-6"
          onFocus={challenge.prepare}
          onSubmit={(event) => void handleSubmit(onValid, focusSummary)(event)}
        >
          <ErrorSummary items={summaryItems} summaryRef={summaryRef} />

          {bandId !== null ? (
            <p className="mb-5">
              {t("tip.aboutBand")}{" "}
              {band ? (
                <AppLink route={bandRoute(band)}>
                  <span dir="auto">{band.name}</span>
                </AppLink>
              ) : (
                <span className="font-mono text-sm">{bandId}</span>
              )}
            </p>
          ) : (
            <Field
              id={FIELD_IDS.entity_name}
              label={t("tip.nameLabel")}
              hint={t("tip.nameHint")}
              error={errors.entity_name?.message}
              required
            >
              {(control) => (
                <input
                  {...control}
                  type="text"
                  autoComplete="off"
                  className={INPUT_CLASS}
                  {...register("entity_name", { validate: rule(validateEntityName) })}
                />
              )}
            </Field>
          )}

          <Field
            id={FIELD_IDS.url}
            label={t("tip.urlLabel")}
            hint={t("tip.urlHint")}
            error={errors.url?.message}
            required
          >
            {(control) => (
              <input
                {...control}
                type="url"
                inputMode="url"
                autoComplete="off"
                className={INPUT_CLASS}
                {...register("url", {
                  validate: rule((value: string) => validateTipUrl(value, excluded)),
                })}
              />
            )}
          </Field>

          <Field
            id={FIELD_IDS.note}
            label={t("tip.noteLabel")}
            hint={t("tip.noteHint", { max: LIMITS.tipNoteMax })}
            error={errors.note?.message}
            optional
          >
            {(control) => (
              <textarea
                {...control}
                rows={5}
                className={INPUT_CLASS}
                {...register("note", { validate: rule(validateTipNote) })}
              />
            )}
          </Field>

          <Honeypot id="tip-website" value={honeypot} onChange={setHoneypot} />

          {submitError !== null ? <ErrorNotice error={submitError} className="mb-4" /> : null}
          <button type="submit" className={BUTTON_CLASS} disabled={busy}>
            {busy ? t("form.sending") : t("tip.submit")}
          </button>
          <PowStatus status={challenge.status} waiting={busy} />
        </form>
      )}
    </Page>
  );
}
