/**
 * Manual source upload: a saved copy of a page (HTML, PDF or text) that the
 * crawler cannot or may not fetch. It enters the normal pipeline as a
 * document with access basis "manual upload"; it is never a claim by itself.
 *
 * `POST /documents` takes JSON: the URL the page came from, the file as
 * base64, a required note, and optionally title, language, publication date
 * and entity. The domain is derived from the URL by the server.
 */
import { useMutation } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState, type ReactElement } from "react";
import { useForm } from "react-hook-form";

import { uploadManualSource } from "../api/endpoints";
import type { ManualUploadResult } from "../api/types";
import {
  Button,
  EmptyState,
  ErrorNotice,
  Field,
  Notice,
  PageHeader,
  TextArea,
  TextInput,
} from "../components/ui";
import { formatBytes } from "../lib/format";
import { useCan } from "../lib/me";
import { reasonLength, uploadFileError } from "../lib/validators";

/** The server requires a note of at least this many characters. */
const UPLOAD_NOTE_MIN = 5;

interface UploadForm {
  url: string;
  title: string;
  language: string;
  publishedAt: string;
  entityId: string;
  note: string;
}

function isHttpUrl(value: string): boolean {
  try {
    const url = new URL(value.trim());
    return url.protocol === "http:" || url.protocol === "https:";
  } catch {
    return false;
  }
}

function optional(value: string): string | undefined {
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

export function UploadScreen(): ReactElement {
  // The upload route asks for the `review_claim` permission.
  const canUpload = useCan("review_claim");
  const [file, setFile] = useState<File | null>(null);
  const [fileTouched, setFileTouched] = useState(false);
  const [result, setResult] = useState<ManualUploadResult | null>(null);
  const {
    register,
    handleSubmit,
    reset,
    formState: { errors },
  } = useForm<UploadForm>({
    defaultValues: { url: "", title: "", language: "", publishedAt: "", entityId: "", note: "" },
  });
  const fileError = file === null ? "Choose a file." : uploadFileError(file);

  const upload = useMutation({
    mutationFn: (form: UploadForm) => {
      if (file === null) throw new Error("Choose a file.");
      return uploadManualSource({
        file,
        url: form.url.trim(),
        note: form.note.trim(),
        title: optional(form.title),
        language: optional(form.language),
        publishedAt: optional(form.publishedAt),
        entityId: optional(form.entityId),
      });
    },
    onSuccess: (uploaded) => {
      setResult(uploaded);
      setFile(null);
      setFileTouched(false);
      reset();
    },
  });

  if (!canUpload) {
    return (
      <div>
        <PageHeader title="Manual source upload" />
        <EmptyState>Your role cannot upload sources.</EmptyState>
      </div>
    );
  }

  return (
    <div className="max-w-2xl">
      <PageHeader
        title="Manual source upload"
        description="Add a saved copy of a page, for example an archived article or a scan. It is stored unchanged with its hash and analysed like any fetched page."
      />
      {result ? (
        <div className="mb-3">
          <Notice tone="ok" title="Uploaded">
            {result.job_id !== null
              ? "The document was stored and queued for analysis. "
              : "The document was stored. "}
            <Link to="/documents/$id" params={{ id: result.doc_id }} className="underline">
              Open the document
            </Link>
            <span className="block font-mono text-xs break-all">sha256 {result.content_hash}</span>
          </Notice>
        </div>
      ) : null}
      <form
        noValidate
        onSubmit={(event) => {
          setFileTouched(true);
          void handleSubmit((form) => {
            if (fileError === null) upload.mutate(form);
          })(event);
        }}
      >
        <Field
          label="File"
          hint="HTML, PDF or plain text, at most 25 MiB."
          error={fileTouched ? fileError : null}
        >
          {({ id, describedBy, invalid }) => (
            <input
              id={id}
              key={result ? result.doc_id : "file"}
              type="file"
              accept=".html,.htm,.pdf,.txt,text/html,application/pdf,text/plain"
              aria-describedby={describedBy}
              aria-invalid={invalid || undefined}
              onChange={(event) => {
                setFile(event.target.files?.[0] ?? null);
                setFileTouched(true);
              }}
            />
          )}
        </Field>
        {file ? (
          <p className="mb-3 text-sm text-slate-700">
            {file.name} · {formatBytes(file.size)}
          </p>
        ) : null}
        <Field
          label="Original address"
          error={errors.url?.message}
          hint="The http(s) address this page was published at. Its domain decides the source's reputation and weight."
        >
          {({ id, describedBy, invalid }) => (
            <TextInput
              id={id}
              type="url"
              aria-describedby={describedBy}
              aria-invalid={invalid || undefined}
              {...register("url", {
                validate: (v) =>
                  isHttpUrl(v)
                    ? true
                    : "Enter the full address, starting with http:// or https://.",
              })}
            />
          )}
        </Field>
        <Field label="Title (optional)">
          {({ id, describedBy }) => (
            <TextInput id={id} aria-describedby={describedBy} {...register("title")} />
          )}
        </Field>
        <div className="grid grid-cols-2 gap-3">
          <Field label="Published on (optional)">
            {({ id, describedBy }) => (
              <TextInput
                id={id}
                type="date"
                aria-describedby={describedBy}
                {...register("publishedAt")}
              />
            )}
          </Field>
          <Field
            label="Language (optional)"
            error={errors.language?.message}
            hint="A language tag such as en, de or pt-BR."
          >
            {({ id, describedBy, invalid }) => (
              <TextInput
                id={id}
                aria-describedby={describedBy}
                aria-invalid={invalid || undefined}
                {...register("language", {
                  validate: (v) => (v.trim().length <= 16 ? true : "At most 16 characters."),
                })}
              />
            )}
          </Field>
        </div>
        <Field
          label="Entity ID (optional)"
          hint="Links the document to an entity so it is analysed for it first."
        >
          {({ id, describedBy }) => (
            <TextInput id={id} aria-describedby={describedBy} {...register("entityId")} />
          )}
        </Field>
        <Field
          label="Note"
          error={errors.note?.message}
          hint="Why this document is uploaded by hand. Internal; recorded in the audit log."
        >
          {({ id, describedBy, invalid }) => (
            <TextArea
              id={id}
              rows={2}
              aria-describedby={describedBy}
              aria-invalid={invalid || undefined}
              {...register("note", {
                validate: (v) =>
                  reasonLength(v) >= UPLOAD_NOTE_MIN
                    ? true
                    : `Enter a note of at least ${UPLOAD_NOTE_MIN} characters.`,
              })}
            />
          )}
        </Field>
        {upload.isError ? (
          <div className="mb-3">
            {/* 409: the same body is already stored for this address. */}
            <ErrorNotice error={upload.error} />
          </div>
        ) : null}
        <Button type="submit" variant="primary" busy={upload.isPending}>
          Upload
        </Button>
      </form>
    </div>
  );
}
