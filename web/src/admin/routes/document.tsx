import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState, type ReactElement } from "react";

import { bulkRejectDocumentClaims, getDocument } from "../api/endpoints";
import { keys } from "../api/keys";
import type { RejectReasonCode } from "../api/types";
import { Dialog } from "../components/Dialog";
import { SnapshotViewer, type ViewerTab } from "../components/SnapshotViewer";
import {
  Badge,
  Button,
  cx,
  ErrorNotice,
  Field,
  Loading,
  Notice,
  PageHeader,
  Panel,
  Select,
  TextArea,
} from "../components/ui";
import { formatDateTime, shortId } from "../lib/format";
import { useCan } from "../lib/me";
import type { DocumentSearch } from "../lib/search";
import { REJECT_REASONS } from "../lib/validators";

/** Bulk action allowed by the workflow: reject all pending claims of one document with one reason. */
function BulkRejectDialog({
  docId,
  pending,
  onClose,
  onDone,
}: {
  docId: string;
  pending: number;
  onClose: () => void;
  onDone: (rejected: number) => void;
}): ReactElement {
  const [code, setCode] = useState<RejectReasonCode>("source_unreliable");
  const [note, setNote] = useState("");
  const [touched, setTouched] = useState(false);
  const reject = useMutation({
    mutationFn: () => bulkRejectDocumentClaims(docId, code, note.trim()),
    onSuccess: (result) => {
      onDone(result.rejected);
    },
  });
  const noteError = note.trim().length === 0 ? "A note is required." : null;
  return (
    <Dialog
      open
      onClose={onClose}
      title={`Reject all ${pending} pending claims from this document`}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            variant="danger"
            busy={reject.isPending}
            onClick={() => {
              setTouched(true);
              if (noteError === null) reject.mutate();
            }}
          >
            Reject all pending
          </Button>
        </>
      }
    >
      <Field
        label="Reason code"
        hint="One reason for all of them. Each rejection is also a label, depending on the code."
      >
        {({ id, describedBy }) => (
          <Select
            id={id}
            value={code}
            aria-describedby={describedBy}
            onChange={(event) => {
              setCode(event.target.value as RejectReasonCode);
            }}
          >
            {REJECT_REASONS.map((reason) => (
              <option key={reason.code} value={reason.code}>
                {reason.label}
                {reason.countsAsModelError ? "" : " — not a model error"}
              </option>
            ))}
          </Select>
        )}
      </Field>
      <Field label="Note" error={touched ? noteError : null}>
        {({ id, describedBy, invalid }) => (
          <TextArea
            id={id}
            rows={3}
            value={note}
            aria-describedby={describedBy}
            aria-invalid={invalid || undefined}
            onChange={(event) => {
              setNote(event.target.value);
            }}
          />
        )}
      </Field>
      {reject.isError ? <ErrorNotice error={reject.error} /> : null}
    </Dialog>
  );
}

/** Screen 9: the document viewer. */
export function DocumentScreen({
  docId,
  search,
  onSearchChange,
}: {
  docId: string;
  search: DocumentSearch;
  onSearchChange: (next: DocumentSearch) => void;
}): ReactElement {
  const queryClient = useQueryClient();
  const canReview = useCan("review_claim");
  const doc = useQuery({ queryKey: keys.document(docId), queryFn: () => getDocument(docId) });
  const [tab, setTab] = useState<ViewerTab>("text");
  const [bulkOpen, setBulkOpen] = useState(false);
  const [done, setDone] = useState<string | null>(null);

  if (doc.isPending) return <Loading />;
  if (doc.isError) {
    return (
      <ErrorNotice
        error={doc.error}
        onRetry={() => {
          void doc.refetch();
        }}
      />
    );
  }
  const d = doc.data;
  const chunkId = search.chunk ?? d.chunks[0]?.id ?? null;
  const entityForClaim =
    search.entity ?? (d.entities.length === 1 ? (d.entities[0]?.id ?? null) : null);

  return (
    <div className="flex h-[calc(100vh-5.5rem)] flex-col">
      <PageHeader
        title={d.title ?? d.domain}
        description={`${d.domain} · archived ${formatDateTime(d.fetched_at)} · ${d.access_basis.replaceAll("_", " ")}`}
        actions={
          canReview && d.pending_claims > 0 ? (
            <Button
              variant="danger"
              onClick={() => {
                setBulkOpen(true);
              }}
            >
              Reject {d.pending_claims} pending claims
            </Button>
          ) : undefined
        }
      />
      {done ? (
        <div className="mb-2">
          <Notice tone="ok" title={done}>
            {null}
          </Notice>
        </div>
      ) : null}
      <div className="flex min-h-0 flex-1 gap-3">
        <div className="w-72 shrink-0 space-y-3 overflow-y-auto">
          <Panel title={`Chunks (${d.chunks.length})`}>
            {d.chunks.length === 0 ? <p className="text-slate-700">No extracted text.</p> : null}
            <ul className="space-y-1">
              {d.chunks.map((chunk) => (
                <li key={chunk.id}>
                  <button
                    type="button"
                    aria-current={chunk.id === chunkId ? "true" : undefined}
                    className={cx(
                      "w-full rounded border px-2 py-1 text-left",
                      chunk.id === chunkId
                        ? "border-2 border-blue-700 bg-blue-50 font-semibold"
                        : "border-slate-300 bg-white",
                    )}
                    onClick={() => {
                      setTab("text");
                      onSearchChange({ ...search, chunk: chunk.id, claim: undefined });
                    }}
                  >
                    #{chunk.seq + 1} {chunk.heading_path ?? ""}
                    <span className="block text-xs font-normal text-slate-600">
                      {chunk.lang}
                      {chunk.token_count !== null ? ` · ${chunk.token_count} tokens` : ""} ·{" "}
                      {chunk.claims} claims
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          </Panel>
          <Panel title="Versions">
            <ul className="space-y-1">
              {d.versions.map((version) => (
                <li key={version.id}>
                  {version.id === d.id ? (
                    <span className="font-semibold">
                      {formatDateTime(version.fetched_at)} (this one)
                    </span>
                  ) : (
                    <Link
                      to="/documents/$id"
                      params={{ id: version.id }}
                      className="text-blue-800 underline"
                    >
                      {formatDateTime(version.fetched_at)}
                    </Link>
                  )}{" "}
                  {version.is_latest ? <Badge tone="ok">current</Badge> : null}
                  <div className="font-mono text-xs text-slate-600" title={version.content_hash}>
                    sha256 {shortId(version.content_hash, 12)}
                    {version.supersedes ? ` · supersedes ${shortId(version.supersedes)}` : ""}
                  </div>
                </li>
              ))}
            </ul>
          </Panel>
          <Panel title="Entities mentioned">
            {d.entities.length === 0 ? <p className="text-slate-700">None linked.</p> : null}
            <ul>
              {d.entities.map((entity) => (
                <li key={entity.id}>
                  <Link
                    to="/review/$entityId"
                    params={{ entityId: entity.id }}
                    className="text-blue-800 underline"
                  >
                    {entity.name}
                  </Link>{" "}
                  <span className="text-xs text-slate-600">
                    ({entity.kind}, {entity.relation.replaceAll("_", " ")})
                  </span>
                </li>
              ))}
            </ul>
          </Panel>
        </div>
        <div className="flex min-w-0 flex-1 flex-col rounded border border-slate-300 bg-white p-2">
          <SnapshotViewer
            docId={docId}
            chunkId={chunkId}
            claimId={search.claim ?? null}
            tab={tab}
            onTabChange={setTab}
            manualClaim={
              canReview
                ? {
                    entityId: entityForClaim,
                    onCreated: (claim) => {
                      setDone("Manual claim created.");
                      onSearchChange({ ...search, chunk: claim.chunk_id, claim: claim.id });
                      void queryClient.invalidateQueries({ queryKey: keys.document(docId) });
                    },
                  }
                : undefined
            }
          />
        </div>
      </div>
      {bulkOpen ? (
        <BulkRejectDialog
          docId={docId}
          pending={d.pending_claims}
          onClose={() => {
            setBulkOpen(false);
          }}
          onDone={(rejected) => {
            setBulkOpen(false);
            setDone(`${rejected} claims rejected.`);
            void queryClient.invalidateQueries({ queryKey: keys.document(docId) });
            void queryClient.invalidateQueries({ queryKey: ["review"] });
          }}
        />
      ) : null}
    </div>
  );
}
