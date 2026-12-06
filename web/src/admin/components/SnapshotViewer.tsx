/**
 * The snapshot viewer (console-ux.md): extracted text (authoritative, R-07),
 * rendered snapshot (sanitised, sandboxed, opt-in), raw download, source info.
 * Used as the right column of the review workspace and as the document screen.
 */
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState, type ReactElement } from "react";

import { createManualClaim, getChunkSegments, getDocument, verifySnapshot } from "../api/endpoints";
import { keys } from "../api/keys";
import { CLAIM_TYPES, POLARITIES, staffLabel } from "../api/types";
import type { Claim, ClaimType, DatePrecision, Polarity } from "../api/types";
import { rawSnapshotUrl, renderedSnapshotUrl } from "../api/urls";
import {
  CLAIM_TYPE_LABELS,
  formatBytes,
  formatDateTime,
  POLARITY_LABELS,
  REPUTATION_LABELS,
} from "../lib/format";
import { selectionToByteOffsets } from "../lib/reviewState";
import { Dialog } from "./Dialog";
import { Tabs, type TabDef } from "./Tabs";
import {
  Badge,
  Button,
  ErrorNotice,
  Fact,
  Field,
  Loading,
  Notice,
  Select,
  TextArea,
  TextInput,
} from "./ui";

export type ViewerTab = "text" | "rendered" | "raw" | "info";

export const VIEWER_TABS: readonly TabDef<ViewerTab>[] = [
  { key: "text", label: "Extracted text", shortcut: "1" },
  { key: "rendered", label: "Rendered snapshot", shortcut: "2" },
  { key: "raw", label: "Raw", shortcut: "3" },
  { key: "info", label: "Source info", shortcut: "4" },
];

export interface TextSelection {
  quote_start: number;
  quote_end: number;
  quote: string;
}

// ── extracted text ─────────────────────────────────────────────────────────

/**
 * The chunk text with the selected claim's quote highlighted. The highlight
 * comes from the server-cut `segments`; the client does no offset arithmetic
 * for it. Text is rendered as text nodes only.
 */
function ChunkText({
  docId,
  chunkId,
  claimId,
  onSelection,
}: {
  docId: string;
  chunkId: string;
  claimId: string | null;
  /** When given, selecting text offers "add manual claim". */
  onSelection?: (selection: TextSelection) => void;
}): ReactElement {
  const chunk = useQuery({
    queryKey: keys.chunk(docId, chunkId, claimId),
    queryFn: () => getChunkSegments(docId, chunkId, claimId ?? undefined),
  });
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [selection, setSelection] = useState<TextSelection | null>(null);
  const segments = chunk.data?.segments;

  useEffect(() => {
    if (segments === undefined) return;
    const mark = containerRef.current?.querySelector(".bb-mark");
    if (mark && typeof mark.scrollIntoView === "function") {
      mark.scrollIntoView({ block: "center" });
    }
  }, [segments, claimId]);

  function readSelection(): void {
    const container = containerRef.current;
    const picked = window.getSelection();
    if (container === null || segments === undefined || picked === null) return;
    if (picked.rangeCount === 0 || picked.isCollapsed) {
      setSelection(null);
      return;
    }
    const range = picked.getRangeAt(0);
    if (!container.contains(range.startContainer) || !container.contains(range.endContainer)) {
      setSelection(null);
      return;
    }
    // The container holds only the segments' text nodes, so the length of the
    // text before the selection is its offset in the chunk text.
    const before = document.createRange();
    before.selectNodeContents(container);
    before.setEnd(range.startContainer, range.startOffset);
    const start = before.toString().length;
    const fullText = segments.map((s) => s.text).join("");
    setSelection(selectionToByteOffsets(fullText, start, start + range.toString().length));
  }

  if (chunk.isPending) return <Loading label="Loading text" />;
  if (chunk.isError) {
    return (
      <ErrorNotice
        error={chunk.error}
        onRetry={() => {
          void chunk.refetch();
        }}
      />
    );
  }
  const hasMark = claimId !== null && chunk.data.segments.some((s) => s.claim_id === claimId);

  return (
    <div>
      {chunk.data.heading_path !== null && chunk.data.heading_path.length > 0 ? (
        <p className="mb-2 text-xs text-slate-600">{chunk.data.heading_path}</p>
      ) : null}
      {claimId !== null && !hasMark ? (
        <div className="mb-2">
          <Notice tone="warn" title="Quote not located in this chunk">
            The server returned no segment for the selected claim.
          </Notice>
        </div>
      ) : null}
      {onSelection ? (
        <div className="mb-2 flex items-center gap-2 text-xs text-slate-700">
          <Button
            size="sm"
            disabled={selection === null}
            onClick={() => {
              if (selection !== null) onSelection(selection);
            }}
          >
            Add manual claim from selection
          </Button>
          <span aria-live="polite">
            {selection === null
              ? "Select text in the passage to quote it."
              : `${Array.from(selection.quote).length} characters selected.`}
          </span>
        </div>
      ) : null}
      <div
        ref={containerRef}
        className="bb-evidence whitespace-pre-wrap break-words leading-relaxed"
        dir="auto"
        onMouseUp={readSelection}
        onKeyUp={readSelection}
      >
        {chunk.data.segments.map((segment, index) =>
          segment.claim_id === undefined ? (
            <span key={index}>{segment.text}</span>
          ) : (
            <mark
              key={index}
              className={segment.claim_id === claimId ? "bb-mark" : "bb-mark-other"}
              title={
                segment.claim_id === claimId
                  ? "Quote of the selected claim"
                  : "Quote of another claim"
              }
            >
              {segment.text}
            </mark>
          ),
        )}
      </div>
    </div>
  );
}

// ── manual claim ───────────────────────────────────────────────────────────

/**
 * Manual claim from selected text. The quote is the selection, verbatim; it
 * goes through the same offset check as model claims and cannot be edited.
 */
function ManualClaimDialog({
  selection,
  chunkId,
  entityId,
  onClose,
  onCreated,
}: {
  selection: TextSelection;
  chunkId: string;
  /** Subject entity when known (opened from a review workspace). */
  entityId: string | null;
  onClose: () => void;
  onCreated: (claim: Claim) => void;
}): ReactElement {
  const [subject, setSubject] = useState(entityId ?? "");
  const [claimType, setClaimType] = useState<ClaimType>("statement");
  const [polarity, setPolarity] = useState<Polarity>("supports");
  const [eventDate, setEventDate] = useState("");
  const [precision, setPrecision] = useState<DatePrecision>("year");
  const [attributedTo, setAttributedTo] = useState("");
  const [note, setNote] = useState("");
  const [touched, setTouched] = useState(false);

  const create = useMutation({
    mutationFn: () =>
      createManualClaim({
        subject_entity_id: subject.trim(),
        chunk_id: chunkId,
        quote_start: selection.quote_start,
        quote_end: selection.quote_end,
        claim_type: claimType,
        polarity,
        event_date: eventDate.length > 0 ? eventDate : undefined,
        event_precision: eventDate.length > 0 ? precision : undefined,
        attributed_to: attributedTo.trim().length > 0 ? attributedTo.trim() : undefined,
        note: note.trim(),
      }),
    onSuccess: onCreated,
  });

  const subjectError = subject.trim().length === 0 ? "The subject entity ID is required." : null;
  const noteError = note.trim().length === 0 ? "A note is required." : null;

  return (
    <Dialog
      open
      onClose={onClose}
      title="Add manual claim"
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            variant="primary"
            busy={create.isPending}
            onClick={() => {
              setTouched(true);
              if (subjectError === null && noteError === null) create.mutate();
            }}
          >
            Create claim
          </Button>
        </>
      }
    >
      <p className="text-xs text-slate-600">Quote (verbatim from the extracted text)</p>
      <blockquote
        className="bb-evidence mb-3 border-l-4 border-slate-500 pl-3 whitespace-pre-wrap"
        dir="auto"
      >
        {selection.quote}
      </blockquote>
      {entityId === null ? (
        <Field label="Subject entity ID" error={touched ? subjectError : null}>
          {({ id, describedBy, invalid }) => (
            <TextInput
              id={id}
              value={subject}
              aria-describedby={describedBy}
              aria-invalid={invalid || undefined}
              onChange={(event) => {
                setSubject(event.target.value);
              }}
            />
          )}
        </Field>
      ) : null}
      <div className="grid grid-cols-2 gap-3">
        <Field label="Claim type">
          {({ id }) => (
            <Select
              id={id}
              value={claimType}
              onChange={(event) => {
                setClaimType(event.target.value as ClaimType);
              }}
            >
              {CLAIM_TYPES.map((type) => (
                <option key={type} value={type}>
                  {CLAIM_TYPE_LABELS[type]}
                </option>
              ))}
            </Select>
          )}
        </Field>
        <Field label="Polarity">
          {({ id }) => (
            <Select
              id={id}
              value={polarity}
              onChange={(event) => {
                setPolarity(event.target.value as Polarity);
              }}
            >
              {POLARITIES.map((p) => (
                <option key={p} value={p}>
                  {POLARITY_LABELS[p]}
                </option>
              ))}
            </Select>
          )}
        </Field>
        <Field label="Event date (optional)" hint="When what the quote describes happened.">
          {({ id, describedBy }) => (
            <TextInput
              id={id}
              type="date"
              value={eventDate}
              aria-describedby={describedBy}
              onChange={(event) => {
                setEventDate(event.target.value);
              }}
            />
          )}
        </Field>
        <Field label="Date precision">
          {({ id }) => (
            <Select
              id={id}
              value={precision}
              disabled={eventDate.length === 0}
              onChange={(event) => {
                setPrecision(event.target.value as DatePrecision);
              }}
            >
              <option value="year">Year</option>
              <option value="month">Month</option>
              <option value="day">Day</option>
            </Select>
          )}
        </Field>
      </div>
      <Field label="Attributed to (optional)" hint="Who the source says made the statement.">
        {({ id, describedBy }) => (
          <TextInput
            id={id}
            value={attributedTo}
            aria-describedby={describedBy}
            onChange={(event) => {
              setAttributedTo(event.target.value);
            }}
          />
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
      <p className="text-xs text-slate-600">
        A manual claim is stored as approved and human-authored. It is also a label: a span the
        models missed.
      </p>
      {create.isError ? (
        <div className="mt-3">
          <ErrorNotice error={create.error} />
        </div>
      ) : null}
    </Dialog>
  );
}

// ── rendered snapshot ──────────────────────────────────────────────────────

const RENDER_OPT_IN_KEY = "bb_admin_rendered_opt_in";

function readOptIn(): boolean {
  try {
    return window.sessionStorage.getItem(RENDER_OPT_IN_KEY) === "1";
  } catch {
    return false;
  }
}

/**
 * The sanitised snapshot in a sandboxed frame. Opt-in per session. The frame
 * has an empty `sandbox` attribute: no scripts, no same-origin, no forms, no
 * navigation; the response's own CSP blocks every network load.
 *
 * The route takes no parameters: it cannot mark a claim's quote, and it
 * serves every document (a body that is not HTML as preformatted text, a
 * large one cut off with a note), so there is no "not renderable" state.
 */
function RenderedSnapshot({ docId }: { docId: string }): ReactElement {
  const [optedIn, setOptedIn] = useState<boolean>(readOptIn);

  if (!optedIn) {
    return (
      <Notice
        tone="info"
        title="Rendered snapshots are off until you turn them on"
        actions={
          <Button
            onClick={() => {
              try {
                window.sessionStorage.setItem(RENDER_OPT_IN_KEY, "1");
              } catch {
                // Opt-in then lasts for this view only.
              }
              setOptedIn(true);
            }}
          >
            Show rendered snapshots this session
          </Button>
        }
      >
        The rendered view shows the archived page for context (layout, whether the text is a
        comment, a caption or article body). It is sanitised and sandboxed; images are never loaded.
        The extracted text stays the authoritative view.
      </Notice>
    );
  }
  return (
    <div className="flex h-full flex-col gap-2">
      <p className="text-xs text-slate-700">
        Context only. The quote is not marked in this view: the extracted text tab shows where it
        is. Images are never loaded.
      </p>
      <iframe
        title="Rendered snapshot (sanitised, sandboxed)"
        className="bb-snapshot-frame"
        sandbox=""
        referrerPolicy="no-referrer"
        loading="lazy"
        src={renderedSnapshotUrl(docId)}
      />
    </div>
  );
}

// ── source info ────────────────────────────────────────────────────────────

function SourceInfo({ docId }: { docId: string }): ReactElement {
  const doc = useQuery({ queryKey: keys.document(docId), queryFn: () => getDocument(docId) });
  const verify = useMutation({ mutationFn: () => verifySnapshot(docId) });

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
  return (
    <div>
      <dl>
        <Fact label="Title">{d.title ?? "—"}</Fact>
        <Fact label="Original address">
          {/* Shown as text, not as a link: opening the original is a separate, deliberate step. */}
          <span className="font-mono break-all">{d.url}</span>
        </Fact>
        {d.url_canonical !== d.url ? (
          <Fact label="Canonical address">
            <span className="font-mono break-all">{d.url_canonical}</span>
          </Fact>
        ) : null}
        <Fact label="Domain">
          {d.domain}
          {d.domain_info !== null ? (
            <>
              {" "}
              · {REPUTATION_LABELS[d.domain_info.reputation]} · weight{" "}
              {d.domain_info.weight.toFixed(2)} · group{" "}
              <span className="font-mono">{d.domain_info.independence_group}</span>{" "}
              {d.domain_info.enabled ? null : <Badge tone="warn">domain disabled</Badge>}
            </>
          ) : (
            " · not in the source list"
          )}
        </Fact>
        <Fact label="Language">{d.language ?? "unknown"}</Fact>
        <Fact label="Content type">
          {d.content_type ?? "unknown"}
          {d.snapshot_bytes !== null
            ? ` · ${formatBytes(d.snapshot_bytes)} stored (compressed)`
            : ""}
          {d.http_status !== null ? ` · HTTP ${d.http_status}` : ""}
        </Fact>
        <Fact label="Published">{d.published_at ? formatDateTime(d.published_at) : "no date"}</Fact>
        <Fact label="Archived">{formatDateTime(d.fetched_at)}</Fact>
        <Fact label="First seen">{formatDateTime(d.first_seen_at)}</Fact>
        <Fact label="Access basis">
          {d.access_basis}
          {d.uploaded_by !== null ? ` · uploaded by ${staffLabel(d.uploaded_by)}` : ""}
        </Fact>
        <Fact label="SHA-256">
          <span className="font-mono break-all">{d.content_hash}</span>
        </Fact>
      </dl>
      <div className="mt-3 flex items-center gap-3">
        <Button
          busy={verify.isPending}
          onClick={() => {
            verify.mutate();
          }}
        >
          Verify hash
        </Button>
        <span role="status" aria-live="polite">
          {verify.data ? (
            verify.data.match ? (
              <Badge tone="ok">Stored body matches its hash</Badge>
            ) : (
              <Badge tone="danger">
                Mismatch: stored {verify.data.stored_hash.slice(0, 12)}…, computed{" "}
                {verify.data.computed_hash.slice(0, 12)}…
              </Badge>
            )
          ) : null}
        </span>
      </div>
      {verify.isError ? (
        <div className="mt-2">
          <ErrorNotice error={verify.error} />
        </div>
      ) : null}
    </div>
  );
}

// ── the viewer ─────────────────────────────────────────────────────────────

export function SnapshotViewer({
  docId,
  chunkId,
  claimId,
  tab,
  onTabChange,
  manualClaim,
}: {
  docId: string;
  /** Chunk shown in the text tab; null when none is selected. */
  chunkId: string | null;
  /** Claim whose quote is highlighted. */
  claimId: string | null;
  tab: ViewerTab;
  onTabChange: (tab: ViewerTab) => void;
  /** Present when the user may add manual claims. */
  manualClaim?: { entityId: string | null; onCreated: (claim: Claim) => void };
}): ReactElement {
  const queryClient = useQueryClient();
  const [selection, setSelection] = useState<TextSelection | null>(null);

  return (
    <>
      <Tabs tabs={VIEWER_TABS} selected={tab} onSelect={onTabChange} label="Source views">
        {tab === "text" ? (
          chunkId === null ? (
            <p className="text-slate-700">Select a claim or a chunk to see its text.</p>
          ) : (
            <ChunkText
              docId={docId}
              chunkId={chunkId}
              claimId={claimId}
              onSelection={manualClaim ? setSelection : undefined}
            />
          )
        ) : null}
        {tab === "rendered" ? <RenderedSnapshot docId={docId} /> : null}
        {tab === "raw" ? (
          <div>
            <p>
              The stored body is served as plain text for download and is never rendered in the
              console.
            </p>
            <p className="mt-2">
              <a
                className="font-medium text-blue-800 underline"
                href={rawSnapshotUrl(docId)}
                download
                rel="noopener noreferrer"
              >
                Download the raw snapshot
              </a>
            </p>
          </div>
        ) : null}
        {tab === "info" ? <SourceInfo docId={docId} /> : null}
      </Tabs>
      {selection !== null && chunkId !== null && manualClaim ? (
        <ManualClaimDialog
          selection={selection}
          chunkId={chunkId}
          entityId={manualClaim.entityId}
          onClose={() => {
            setSelection(null);
          }}
          onCreated={(claim) => {
            setSelection(null);
            void queryClient.invalidateQueries({ queryKey: ["chunk", docId] });
            manualClaim.onCreated(claim);
          }}
        />
      ) : null}
    </>
  );
}
