import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState, type ReactElement } from "react";

import {
  getDispute,
  listDisputes,
  revealDisputeContact,
  transitionDispute,
} from "../api/endpoints";
import { keys } from "../api/keys";
import { needsStepUp } from "../api/session";
import { staffLabel } from "../api/types";
import type { DisputeClaim, DisputeDetail, DisputeListItem, DisputeStatus } from "../api/types";
import { EntityCell } from "../components/ClaimSummary";
import { PagedBody, usePaged } from "../components/Paged";
import { ReasonDialog } from "../components/ReasonDialog";
import { StepUpHint } from "../components/SessionDialog";
import { MaybeTier } from "../components/TierBadge";
import {
  Badge,
  Button,
  Checkbox,
  ErrorNotice,
  Fact,
  Field,
  Loading,
  Notice,
  PageHeader,
  Panel,
  Select,
  TextArea,
  useNow,
  type Tone,
} from "../components/ui";
import {
  allowedTransitions,
  CLAIMANT_ROLE_LABELS,
  DISPUTE_STATUS_LABELS,
  hasLinkedAction,
  RESOLUTION_MIN,
  REVEAL_REASON_MIN,
  slaClock,
  slaLevel,
  TRANSITION_HINTS,
  UNRESOLVED_STATUSES,
  type SlaLevel,
} from "../lib/disputes";
import { CLAIM_TYPE_LABELS, formatDate, formatDateTime, POLARITY_LABELS } from "../lib/format";
import { useCan, useMe } from "../lib/me";
import type { DisputesSearch } from "../lib/search";
import { disputeTransitionError } from "../lib/validators";

const SLA_TONE: Record<SlaLevel, Tone> = {
  ok: "neutral",
  amber: "warn",
  red: "danger",
  done: "ok",
};

const STATUSES: readonly DisputeStatus[] = [
  "open",
  "investigating",
  "upheld",
  "partially_upheld",
  "rejected",
  "closed",
];

function SlaBadge({
  dispute,
  now,
}: {
  dispute: Pick<DisputeListItem, "status" | "created_at" | "sla_due_at" | "sla_state" | "overdue">;
  now: number;
}): ReactElement {
  const clock = slaClock(dispute, now);
  // The level is the server's (`sla_state`); the clock only words it.
  const level = slaLevel(dispute.sla_state);
  const label = dispute.overdue && clock.level !== "red" ? "Overdue" : clock.label;
  return (
    <Badge
      tone={SLA_TONE[level]}
      title={`Opened ${clock.ageDays} days ago; amber at 10 days, red at 14`}
    >
      {label} · day {clock.ageDays}
    </Badge>
  );
}

/** One disputed claim, as the dispute detail carries it (a short form of a claim). */
function DisputedClaim({ claim }: { claim: DisputeClaim }): ReactElement {
  return (
    <div className="rounded border border-slate-300 p-2">
      <p className="text-sm">
        <span className="font-medium">{CLAIM_TYPE_LABELS[claim.claim_type]}</span> ·{" "}
        {POLARITY_LABELS[claim.polarity]} · review: {claim.review_status}
      </p>
      <blockquote className="bb-evidence my-1 border-l-4 border-slate-400 pl-2 whitespace-pre-wrap break-words">
        {claim.quote}
      </blockquote>
      <Link
        to="/documents/$id"
        params={{ id: claim.doc_id }}
        search={{ chunk: claim.chunk_id, claim: claim.id }}
        className="font-medium text-blue-800 underline"
      >
        Open in the source document
      </Link>
    </div>
  );
}

/** Screen 7 (list): disputes by SLA. Contact data is never part of this list. */
export function DisputesScreen({
  search,
  onSearchChange,
}: {
  search: DisputesSearch;
  onSearchChange: (next: DisputesSearch) => void;
}): ReactElement {
  const now = useNow();
  // Without `status` the API lists every status; the default view is the unresolved ones.
  const filters = { status: search.status ?? UNRESOLVED_STATUSES, overdue: search.overdue };
  const list = usePaged(keys.disputes(filters), (cursor) => listDisputes({ ...filters, cursor }));

  return (
    <div>
      <PageHeader
        title="Disputes"
        description="Ordered by SLA due date (14 days from submission; amber at 10 days, red at 14). Opening a dispute does not mark the public page; moving it to “investigating” does."
      />
      <form
        className="mb-3 flex items-end gap-4"
        aria-label="Filters"
        onSubmit={(event) => {
          event.preventDefault();
        }}
      >
        <label className="block">
          <span className="mb-1 block font-medium">Status</span>
          <Select
            value={search.status ?? ""}
            onChange={(event) => {
              const status = STATUSES.find((s) => s === event.target.value);
              onSearchChange({ ...search, status });
            }}
          >
            <option value="">Open and investigating</option>
            {STATUSES.map((status) => (
              <option key={status} value={status}>
                {DISPUTE_STATUS_LABELS[status]}
              </option>
            ))}
          </Select>
        </label>
        <Checkbox
          label="Overdue only"
          checked={search.overdue === true}
          onChange={(event) => {
            onSearchChange({ ...search, overdue: event.target.checked ? true : undefined });
          }}
        />
      </form>
      <PagedBody list={list} empty="No disputes with these filters.">
        <table className="bb-table bg-white">
          <caption className="sr-only">Disputes</caption>
          <thead>
            <tr>
              <th scope="col">Reference</th>
              <th scope="col">Entity</th>
              <th scope="col">Status</th>
              <th scope="col">SLA</th>
              <th scope="col">Opened</th>
              <th scope="col">Handled by</th>
            </tr>
          </thead>
          <tbody>
            {list.items.map((dispute) => (
              <tr key={dispute.id}>
                <td>
                  <Link
                    to="/disputes/$id"
                    params={{ id: dispute.id }}
                    className="font-mono font-medium text-blue-800 underline"
                  >
                    {dispute.public_ref}
                  </Link>
                  {dispute.category ? (
                    <div className="text-xs text-slate-600">
                      {dispute.category.replaceAll("_", " ")}
                    </div>
                  ) : null}
                </td>
                <td>
                  <EntityCell entity={dispute.entity} />
                </td>
                <td>{DISPUTE_STATUS_LABELS[dispute.status]}</td>
                <td>
                  <SlaBadge dispute={dispute} now={now} />
                </td>
                <td>{formatDate(dispute.created_at)}</td>
                <td>{staffLabel(dispute.handled_by)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </PagedBody>
    </div>
  );
}

/** Reveal contact: a POST (it is the one audited read), step-up, shown once, never cached. */
function ContactReveal({ dispute }: { dispute: DisputeDetail }): ReactElement {
  const me = useMe();
  const now = useNow();
  const canReveal = useCan("reveal_contact");
  const [open, setOpen] = useState(false);
  const [email, setEmail] = useState<string | null>(null);
  const reveal = useMutation({
    mutationFn: (reason: string) => revealDisputeContact(dispute.id, reason),
    onSuccess: (result) => {
      setEmail(result.email);
      setOpen(false);
    },
  });
  // Reviewers may reveal only for disputes they handle (403 `not_handler` otherwise).
  const handlesIt = me.role === "admin" || dispute.handled_by === me.id;

  if (!dispute.has_contact) {
    return (
      <p className="text-slate-700">
        No contact address was given (or it was deleted 90 days after closing).
      </p>
    );
  }
  return (
    <div>
      {email !== null ? (
        <p>
          <span className="font-mono">{email}</span>{" "}
          <Button
            size="sm"
            onClick={() => {
              setEmail(null);
            }}
          >
            Hide
          </Button>
        </p>
      ) : (
        <p className="text-slate-700">
          The contact address is encrypted and shown only on request.
        </p>
      )}
      {canReveal && email === null ? (
        handlesIt ? (
          needsStepUp(me.login_at, now) ? (
            <StepUpHint what="Revealing a contact address" />
          ) : (
            <Button
              className="mt-2"
              onClick={() => {
                reveal.reset();
                setOpen(true);
              }}
            >
              Reveal contact (audited)
            </Button>
          )
        ) : (
          <p className="mt-1 text-xs text-slate-700">
            Only the reviewer handling this dispute can reveal the contact. Moving the dispute to
            “investigating” makes you its handler.
          </p>
        )
      ) : null}
      <p className="mt-2 text-xs text-slate-700">
        Replies are sent by hand from the project mailbox; the system sends no mail. Use the address
        only to reply to this dispute.
      </p>
      <ReasonDialog
        open={open}
        title="Reveal the contact address"
        label="Reason"
        hint="Recorded in the audit log with your name."
        minLength={REVEAL_REASON_MIN}
        confirmLabel="Reveal"
        busy={reveal.isPending}
        error={reveal.error}
        onClose={() => {
          setOpen(false);
        }}
        onConfirm={(reason) => {
          reveal.mutate(reason);
        }}
      />
    </div>
  );
}

function Transitions({
  dispute,
  onChanged,
}: {
  dispute: DisputeDetail;
  onChanged: () => void;
}): ReactElement | null {
  const canResolve = useCan("resolve_dispute");
  const options = allowedTransitions(dispute.status);
  const [to, setTo] = useState<DisputeStatus | "">("");
  const [resolution, setResolution] = useState(dispute.resolution ?? "");
  const [resolutionPublic, setResolutionPublic] = useState(dispute.resolution_public ?? "");
  const [replySent, setReplySent] = useState(false);
  const [touched, setTouched] = useState(false);
  const linked = hasLinkedAction(dispute.timeline);

  const transition = useMutation({
    mutationFn: (target: DisputeStatus) => {
      const resolves =
        target === "upheld" || target === "partially_upheld" || target === "rejected";
      return transitionDispute(dispute.id, dispute.etag, {
        to: target,
        resolution: resolves ? resolution.trim() : undefined,
        resolution_public:
          resolves && resolutionPublic.trim().length > 0 ? resolutionPublic.trim() : undefined,
        reply_sent: target === "closed" ? replySent : undefined,
      });
    },
    onSuccess: () => {
      setTo("");
      setTouched(false);
      onChanged();
    },
  });

  if (!canResolve || options.length === 0) return null;
  const closing = to === "closed";
  const resolving = to === "upheld" || to === "partially_upheld" || to === "rejected";
  const problem =
    to === ""
      ? "Choose the next state."
      : closing && dispute.has_contact && !replySent
        ? "Tick “reply sent” once the reply went out from the project mailbox."
        : (disputeTransitionError(to, resolution, linked) ??
          (resolving && resolution.trim().length < RESOLUTION_MIN
            ? `The resolution needs at least ${RESOLUTION_MIN} characters.`
            : null));

  return (
    <Panel title="Move the dispute">
      <fieldset className="mb-3">
        <legend className="mb-1 font-medium">Next state</legend>
        {options.map((option) => {
          const needsAction = option === "upheld" || option === "partially_upheld";
          const disabled = needsAction && !linked;
          return (
            <label key={option} className="mb-1 flex items-start gap-2">
              <input
                type="radio"
                name="to"
                className="mt-1 h-4 w-4"
                disabled={disabled}
                checked={to === option}
                onChange={() => {
                  setTo(option);
                }}
              />
              <span>
                <strong>{DISPUTE_STATUS_LABELS[option]}</strong>: {TRANSITION_HINTS[option]}
                {disabled ? (
                  <span className="block text-xs text-slate-700">
                    Offered once an action was taken on this band since the dispute was opened
                    (claim rejected or reclassified, override, unpublish or merge undone).
                  </span>
                ) : null}
              </span>
            </label>
          );
        })}
      </fieldset>
      {resolving ? (
        <>
          <Field
            label="Resolution"
            hint={`What was decided and why, for the record (at least ${RESOLUTION_MIN} characters). Not shown to the submitter.`}
          >
            {({ id, describedBy }) => (
              <TextArea
                id={id}
                rows={4}
                value={resolution}
                aria-describedby={describedBy}
                onChange={(event) => {
                  setResolution(event.target.value);
                }}
              />
            )}
          </Field>
          <Field
            label="Public summary (optional)"
            hint="Shown to the submitter on the dispute's status page."
          >
            {({ id, describedBy }) => (
              <TextArea
                id={id}
                rows={3}
                value={resolutionPublic}
                aria-describedby={describedBy}
                onChange={(event) => {
                  setResolutionPublic(event.target.value);
                }}
              />
            )}
          </Field>
        </>
      ) : null}
      {closing ? (
        <Checkbox
          className="mb-3"
          label={
            dispute.has_contact
              ? "Reply sent from the project mailbox"
              : "Reply sent (no contact was given)"
          }
          checked={replySent}
          onChange={(event) => {
            setReplySent(event.target.checked);
          }}
        />
      ) : null}
      {touched && problem !== null ? (
        <p role="alert" className="mb-2 font-medium text-red-800">
          <span aria-hidden="true">✕ </span>
          {problem}
        </p>
      ) : null}
      {transition.isError ? (
        <div className="mb-2">
          <ErrorNotice error={transition.error} onReload={onChanged} />
        </div>
      ) : null}
      <Button
        variant="primary"
        busy={transition.isPending}
        onClick={() => {
          setTouched(true);
          if (problem === null && to !== "") transition.mutate(to);
        }}
      >
        Apply
      </Button>
    </Panel>
  );
}

/** Screen 7 (detail): the disputed assessment and claims, actions since opening, transitions. */
export function DisputeDetailScreen({ disputeId }: { disputeId: string }): ReactElement {
  const now = useNow();
  const queryClient = useQueryClient();
  const query = useQuery({
    queryKey: keys.dispute(disputeId),
    queryFn: () => getDispute(disputeId),
  });

  if (query.isPending) return <Loading />;
  if (query.isError) {
    return (
      <ErrorNotice
        error={query.error}
        onRetry={() => {
          void query.refetch();
        }}
      />
    );
  }
  const dispute = query.data;
  const reload = (): void => {
    void queryClient.invalidateQueries({ queryKey: keys.dispute(disputeId) });
    void queryClient.invalidateQueries({ queryKey: keys.disputesAll });
    void queryClient.invalidateQueries({ queryKey: keys.dashboard });
  };

  return (
    <div>
      <PageHeader
        title={`Dispute ${dispute.public_ref}`}
        actions={
          <Link to="/disputes" className="text-blue-800 underline">
            Back to disputes
          </Link>
        }
      />
      {dispute.status === "investigating" ? (
        <div className="mb-3">
          <Notice tone="info" title="Public notice is showing">
            The band’s public page says “This rating is under review following a dispute.”
          </Notice>
        </div>
      ) : null}
      <div className="grid grid-cols-2 gap-4">
        <Panel title="Dispute">
          <dl>
            <Fact label="Entity">
              <EntityCell entity={dispute.entity} />
            </Fact>
            <Fact label="Status">{DISPUTE_STATUS_LABELS[dispute.status]}</Fact>
            <Fact label="SLA">
              <SlaBadge dispute={dispute} now={now} />
              {dispute.sla_due_at ? ` due ${formatDate(dispute.sla_due_at)}` : ""}
            </Fact>
            <Fact label="Opened">{formatDateTime(dispute.created_at)}</Fact>
            <Fact label="Submitted by">{CLAIMANT_ROLE_LABELS[dispute.claimant_role]}</Fact>
            <Fact label="Category">
              {dispute.category ? dispute.category.replaceAll("_", " ") : "—"}
            </Fact>
            <Fact label="Handled by">
              {dispute.handled_by ? staffLabel(dispute.handled_by) : "nobody yet"}
            </Fact>
            <Fact label="Disputed rating">
              {dispute.assessment ? (
                <MaybeTier tier={dispute.assessment.effective_tier} />
              ) : (
                "no assessment linked"
              )}
            </Fact>
            {dispute.resolution ? <Fact label="Resolution">{dispute.resolution}</Fact> : null}
            {dispute.resolution_public ? (
              <Fact label="Public summary">{dispute.resolution_public}</Fact>
            ) : null}
            {dispute.resolved_by ? (
              <Fact label="Resolved by">
                {staffLabel(dispute.resolved_by)}
                {dispute.resolved_at ? ` on ${formatDate(dispute.resolved_at)}` : ""}
              </Fact>
            ) : null}
            {dispute.reply_sent_at ? (
              <Fact label="Reply sent">{formatDateTime(dispute.reply_sent_at)}</Fact>
            ) : null}
          </dl>
          <h3 className="mt-3 mb-1 text-sm font-semibold">
            Objection (from the public; untrusted text)
          </h3>
          <p className="bb-evidence whitespace-pre-wrap break-words rounded border border-slate-300 bg-slate-50 p-2">
            {dispute.body}
          </p>
          {dispute.evidence_urls.length > 0 ? (
            <>
              <h3 className="mt-3 mb-1 text-sm font-semibold">Addresses supplied</h3>
              <ul>
                {dispute.evidence_urls.map((url) => (
                  <li key={url} className="font-mono text-xs break-all">
                    {url}
                  </li>
                ))}
              </ul>
              <p className="mt-1 text-xs text-slate-700">
                Shown as text. A disavowal supplied here is not evidence by itself: submit the
                address on the Tips screen flow so it is fetched and analysed like any source.
              </p>
            </>
          ) : null}
        </Panel>

        <div className="space-y-4">
          <Panel title="Contact">
            <ContactReveal dispute={dispute} />
          </Panel>
          <Transitions key={dispute.etag} dispute={dispute} onChanged={reload} />
        </div>

        <Panel title={`Disputed claims (${dispute.claims.length})`} className="col-span-2">
          {dispute.claims.length === 0 ? (
            <p className="text-slate-700">The submitter did not point at specific claims.</p>
          ) : (
            <div className="space-y-2">
              {dispute.claims.map((claim) => (
                <DisputedClaim key={claim.id} claim={claim} />
              ))}
            </div>
          )}
          <p className="mt-3">
            <Link
              to="/review/$entityId"
              params={{ entityId: dispute.entity.id }}
              className="font-medium text-blue-800 underline"
            >
              Open the band in the review workspace
            </Link>{" "}
            to reject claims, override or unpublish. Actions on this band taken after the dispute
            was opened count for it and appear below.
          </p>
        </Panel>

        <Panel title="Actions since the dispute was opened" className="col-span-2">
          {dispute.timeline.length === 0 ? (
            <p className="text-slate-700">None yet.</p>
          ) : (
            <table className="bb-table">
              <thead>
                <tr>
                  <th scope="col">When</th>
                  <th scope="col">Who</th>
                  <th scope="col">Action</th>
                  <th scope="col">Note</th>
                </tr>
              </thead>
              <tbody>
                {dispute.timeline.map((entry) => (
                  <tr key={entry.id}>
                    <td>{formatDateTime(entry.at)}</td>
                    <td>{staffLabel(entry.actor_id)}</td>
                    <td className="font-mono text-xs">
                      {entry.action}
                      {entry.linked === true ? " (for this dispute)" : ""}
                    </td>
                    <td>{entry.reason ?? ""}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </Panel>
      </div>
    </div>
  );
}
