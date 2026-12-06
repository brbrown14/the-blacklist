import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useState, type ReactElement } from "react";

import { bulkDiscardTips, listTips, triageTip } from "../api/endpoints";
import { keys } from "../api/keys";
import type { Tip } from "../api/types";
import { EntityCell } from "../components/ClaimSummary";
import { Dialog } from "../components/Dialog";
import { PagedBody, usePaged } from "../components/Paged";
import { ReasonDialog } from "../components/ReasonDialog";
import {
  Badge,
  Button,
  Checkbox,
  ErrorNotice,
  Field,
  Notice,
  PageHeader,
  TextInput,
  useNow,
} from "../components/ui";
import { formatAge, REPUTATION_LABELS } from "../lib/format";
import { useCan } from "../lib/me";

/**
 * Hosts the API refuses to fetch (409 `blocked_source`; `BLOCKED_HOSTS` in
 * crates/bb-api/src/admin/disputes.rs). The tip carries no such flag, so the
 * console works it out from `domain` to say so before the click.
 */
const BLOCKED_HOSTS: readonly string[] = [
  "x.com",
  "twitter.com",
  "instagram.com",
  "facebook.com",
  "fb.com",
  "rateyourmusic.com",
];

/** Bulk discard takes at most this many IDs. */
const BULK_DISCARD_MAX = 200;

function isBlockedDomain(domain: string | null): boolean {
  if (domain === null) return false;
  const host = domain.toLowerCase();
  return BLOCKED_HOSTS.some((blocked) => host === blocked || host.endsWith(`.${blocked}`));
}

/** Why a tip cannot be accepted, or null. */
function acceptBlocker(tip: Tip): string | null {
  if (tip.url === null || tip.url.trim().length === 0) return "No address to fetch";
  if (isBlockedDomain(tip.domain)) {
    return "Excluded by policy (X, Instagram, Facebook, RateYourMusic): cannot be fetched";
  }
  return null;
}

/** Accept: link the tip to an entity and fetch its URL through the normal pipeline. */
function AcceptDialog({
  tip,
  onClose,
  onDone,
}: {
  tip: Tip;
  onClose: () => void;
  onDone: (message: string) => void;
}): ReactElement {
  const [entityId, setEntityId] = useState(tip.entity_id ?? "");
  const [note, setNote] = useState("");
  const [touched, setTouched] = useState(false);
  const accept = useMutation({
    mutationFn: () =>
      triageTip(tip.id, tip.etag, {
        decision: "accept",
        entity_id: entityId.trim(),
        note: note.trim().length > 0 ? note.trim() : undefined,
      }),
    onSuccess: (result) => {
      onDone(
        result.status === "triaged" && result.job_id
          ? `Accepted; fetch job ${result.job_id} queued.`
          : "Accepted.",
      );
    },
  });
  const entityError = entityId.trim().length === 0 ? "Link the tip to an entity." : null;

  return (
    <Dialog
      open
      onClose={onClose}
      title="Accept tip"
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            variant="primary"
            busy={accept.isPending}
            onClick={() => {
              setTouched(true);
              if (entityError === null) accept.mutate();
            }}
          >
            Accept and fetch
          </Button>
        </>
      }
    >
      <p className="mb-1 text-xs text-slate-600">Address (text, not a link)</p>
      <p className="mb-3 font-mono text-xs break-all">{tip.url}</p>
      <Field
        label="Entity ID"
        error={touched ? entityError : null}
        hint={
          // There is no entity search route: an unlinked tip needs the ID pasted.
          tip.entity
            ? `Linked: ${tip.entity.name}${tip.entity.disambiguation ? ` (${tip.entity.disambiguation})` : ""}`
            : `Not linked to an entity${tip.entity_name_text ? ` (the submitter wrote “${tip.entity_name_text}”)` : ""}. Paste the ID from the entity page.`
        }
      >
        {({ id, describedBy, invalid }) => (
          <TextInput
            id={id}
            value={entityId}
            aria-describedby={describedBy}
            aria-invalid={invalid || undefined}
            onChange={(event) => {
              setEntityId(event.target.value);
            }}
          />
        )}
      </Field>
      <Field label="Note (optional)">
        {({ id }) => (
          <TextInput
            id={id}
            value={note}
            onChange={(event) => {
              setNote(event.target.value);
            }}
          />
        )}
      </Field>
      <p className="text-xs text-slate-700">
        The page is fetched with the manual-URL connector; robots rules apply. A tip is a lead: its
        text is never published and never becomes a claim. Only the fetched page can produce claims.
      </p>
      {accept.isError ? (
        <div className="mt-3">
          <ErrorNotice error={accept.error} onReload={onClose} />
        </div>
      ) : null}
    </Dialog>
  );
}

/** Screen 8: tips triage. Bulk action allowed: discard. */
export function TipsScreen(): ReactElement {
  const now = useNow();
  const queryClient = useQueryClient();
  const canTriage = useCan("triage_tip");
  const list = usePaged(keys.tips("new"), (cursor) => listTips("new", cursor));
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [accepting, setAccepting] = useState<Tip | null>(null);
  const [discarding, setDiscarding] = useState<Tip | "bulk" | null>(null);
  const [done, setDone] = useState<string | null>(null);

  const refresh = (): void => {
    void queryClient.invalidateQueries({ queryKey: keys.tipsAll });
    void queryClient.invalidateQueries({ queryKey: keys.dashboard });
  };
  const discard = useMutation({
    mutationFn: async (note: string): Promise<string> => {
      if (discarding === "bulk") {
        const result = await bulkDiscardTips([...picked], note);
        return `${result.discarded} tips discarded.`;
      }
      if (discarding !== null) {
        await triageTip(discarding.id, discarding.etag, {
          decision: "discard",
          note: note.length > 0 ? note : undefined,
        });
      }
      return "Tip discarded.";
    },
    onSuccess: (message) => {
      setDone(message);
      setDiscarding(null);
      setPicked(new Set());
      refresh();
    },
  });

  function toggle(id: string, on: boolean): void {
    const next = new Set(picked);
    if (on) next.add(id);
    else next.delete(id);
    setPicked(next);
  }

  return (
    <div>
      <PageHeader
        title="Tips"
        description="Leads sent by the public: an address and a note, waiting for triage."
      />
      {done ? (
        <div className="mb-3">
          <Notice tone="ok" title={done}>
            {null}
          </Notice>
        </div>
      ) : null}
      {canTriage && picked.size > 0 ? (
        <div className="mb-3">
          <Button
            variant="danger"
            disabled={picked.size > BULK_DISCARD_MAX}
            onClick={() => {
              discard.reset();
              setDiscarding("bulk");
            }}
          >
            Discard {picked.size} selected
          </Button>
          {picked.size > BULK_DISCARD_MAX ? (
            <p className="mt-1 text-xs text-slate-700">
              At most {BULK_DISCARD_MAX} tips can be discarded at once.
            </p>
          ) : null}
        </div>
      ) : null}
      <PagedBody list={list} empty="No new tips.">
        <table className="bb-table bg-white">
          <caption className="sr-only">New tips</caption>
          <thead>
            <tr>
              {canTriage ? (
                <th scope="col">
                  <span className="sr-only">Select</span>
                </th>
              ) : null}
              <th scope="col">Address and note</th>
              <th scope="col">Domain</th>
              <th scope="col">Entity</th>
              <th scope="col">Waiting</th>
              {canTriage ? <th scope="col">Decision</th> : null}
            </tr>
          </thead>
          <tbody>
            {list.items.map((tip) => {
              const blocker = acceptBlocker(tip);
              return (
                <tr key={tip.id}>
                  {canTriage ? (
                    <td>
                      <Checkbox
                        label={<span className="sr-only">Select tip {tip.url ?? tip.id}</span>}
                        checked={picked.has(tip.id)}
                        onChange={(event) => {
                          toggle(tip.id, event.target.checked);
                        }}
                      />
                    </td>
                  ) : null}
                  <td className="max-w-xl">
                    <div className="font-mono text-xs break-all">
                      {tip.url ?? "no address given"}
                    </div>
                    {tip.note ? (
                      <p className="bb-evidence mt-1 whitespace-pre-wrap break-words text-slate-800">
                        {tip.note}
                      </p>
                    ) : null}
                  </td>
                  <td>
                    {tip.domain ?? "—"}
                    {tip.domain !== null ? (
                      <div className="text-xs text-slate-600">
                        {tip.domain_reputation !== null
                          ? REPUTATION_LABELS[tip.domain_reputation]
                          : "not a known source domain"}
                      </div>
                    ) : null}
                    {isBlockedDomain(tip.domain) ? (
                      <Badge tone="danger">excluded platform</Badge>
                    ) : null}
                  </td>
                  <td>
                    {tip.entity ? (
                      <EntityCell entity={tip.entity} to="entity" />
                    ) : (
                      <span className="text-slate-600">
                        {tip.entity_name_text ? `not linked (“${tip.entity_name_text}”)` : "none"}
                      </span>
                    )}
                  </td>
                  <td>{formatAge(tip.created_at, now)}</td>
                  {canTriage ? (
                    <td>
                      <div className="flex gap-2">
                        <Button
                          size="sm"
                          variant="primary"
                          disabled={blocker !== null}
                          title={blocker ?? undefined}
                          onClick={() => {
                            setDone(null);
                            setAccepting(tip);
                          }}
                        >
                          Accept
                        </Button>
                        <Button
                          size="sm"
                          onClick={() => {
                            discard.reset();
                            setDone(null);
                            setDiscarding(tip);
                          }}
                        >
                          Discard
                        </Button>
                      </div>
                      {blocker !== null ? (
                        <p className="mt-1 text-xs text-slate-700">
                          {blocker}. A saved copy can be added by manual upload.
                        </p>
                      ) : null}
                    </td>
                  ) : null}
                </tr>
              );
            })}
          </tbody>
        </table>
      </PagedBody>

      {accepting ? (
        <AcceptDialog
          key={accepting.id}
          tip={accepting}
          onClose={() => {
            setAccepting(null);
            refresh();
          }}
          onDone={(message) => {
            setAccepting(null);
            setDone(message);
            refresh();
          }}
        />
      ) : null}
      <ReasonDialog
        open={discarding !== null}
        title={discarding === "bulk" ? `Discard ${picked.size} tips` : "Discard tip"}
        label="Note"
        hint="For example: spam, out of scope, excluded domain."
        required={discarding === "bulk"}
        confirmLabel="Discard"
        danger
        busy={discard.isPending}
        error={discard.error}
        onReload={() => {
          setDiscarding(null);
          refresh();
        }}
        onClose={() => {
          setDiscarding(null);
        }}
        onConfirm={(note) => {
          discard.mutate(note);
        }}
      />
    </div>
  );
}
