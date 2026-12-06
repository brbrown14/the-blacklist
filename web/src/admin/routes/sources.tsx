/**
 * Screen 12: source domains. Admin edits reputation, weight and independence
 * group; the save answers with how many entities the change affects.
 * Re-scoring is a separate, explicit step.
 */
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useState, type ReactElement } from "react";

import {
  listSourceDomains,
  patchSourceDomain,
  rescoreSourceDomain,
  type SourceDomainQuery,
} from "../api/endpoints";
import { keys } from "../api/keys";
import {
  REPUTATIONS,
  type Reputation,
  type SourceDomain,
  type SourceDomainPatch,
  type SourceDomainPatchResult,
} from "../api/types";
import { ConfirmDialog, Dialog } from "../components/Dialog";
import { PagedBody, usePaged } from "../components/Paged";
import {
  Badge,
  Button,
  Checkbox,
  ErrorNotice,
  Field,
  Notice,
  PageHeader,
  Select,
  TextArea,
  TextInput,
} from "../components/ui";
import { formatDateTime, formatPercent, REPUTATION_LABELS } from "../lib/format";
import { useCan } from "../lib/me";
import { highRejection } from "../lib/models";

interface Draft {
  reputation: Reputation;
  weight: number;
  independence_group: string;
  enabled: boolean;
  min_delay_ms: number;
  notes: string;
}

/** Only the fields that differ from the stored row. */
function diff(source: SourceDomain, draft: Draft): SourceDomainPatch {
  const patch: SourceDomainPatch = {};
  if (draft.reputation !== source.reputation) patch.reputation = draft.reputation;
  if (draft.weight !== source.weight) patch.weight = draft.weight;
  if (draft.independence_group.trim() !== source.independence_group) {
    patch.independence_group = draft.independence_group.trim();
  }
  if (draft.enabled !== source.enabled) patch.enabled = draft.enabled;
  if (draft.min_delay_ms !== source.min_delay_ms) patch.min_delay_ms = draft.min_delay_ms;
  if (draft.notes.trim() !== (source.notes ?? "")) patch.notes = draft.notes.trim();
  return patch;
}

function draftError(draft: Draft): string | null {
  if (!Number.isFinite(draft.weight) || draft.weight < 0 || draft.weight > 1) {
    return "Weight is a number from 0 to 1.";
  }
  if (draft.independence_group.trim().length === 0) return "Enter an independence group.";
  if (
    !Number.isInteger(draft.min_delay_ms) ||
    draft.min_delay_ms < 0 ||
    draft.min_delay_ms > 600_000
  ) {
    return "Minimum delay is a whole number of milliseconds, at most 600000.";
  }
  return null;
}

function EditDialog({
  source,
  onClose,
  onSaved,
}: {
  source: SourceDomain;
  onClose: () => void;
  onSaved: (result: SourceDomainPatchResult) => void;
}): ReactElement {
  const [draft, setDraft] = useState<Draft>({
    reputation: source.reputation,
    weight: source.weight,
    independence_group: source.independence_group,
    enabled: source.enabled,
    min_delay_ms: source.min_delay_ms,
    notes: source.notes ?? "",
  });
  const patch = diff(source, draft);
  const changed = Object.keys(patch).length > 0;
  const error = draftError(draft);

  const change = (next: Draft): void => {
    setDraft(next);
  };
  // `PATCH /source-domains/{domain}` has no dry run: the effect (affected
  // entities) comes back with the saved row and is shown after the save.
  const save = useMutation({
    mutationFn: () => patchSourceDomain(source.domain, source.etag, patch),
    onSuccess: onSaved,
  });
  const failure = save.isError ? save.error : null;

  return (
    <Dialog
      open
      onClose={onClose}
      title={`Edit ${source.domain}`}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            variant="primary"
            busy={save.isPending}
            disabled={!changed || error !== null}
            onClick={() => {
              save.mutate();
            }}
          >
            Save
          </Button>
        </>
      }
    >
      <div className="grid grid-cols-2 gap-3">
        <Field label="Reputation">
          {({ id }) => (
            <Select
              id={id}
              value={draft.reputation}
              onChange={(event) => {
                change({ ...draft, reputation: event.target.value as Reputation });
              }}
            >
              {REPUTATIONS.map((reputation) => (
                <option key={reputation} value={reputation}>
                  {REPUTATION_LABELS[reputation]}
                </option>
              ))}
            </Select>
          )}
        </Field>
        <Field label="Weight (0–1)">
          {({ id }) => (
            <TextInput
              id={id}
              type="number"
              min={0}
              max={1}
              step={0.05}
              value={Number.isFinite(draft.weight) ? draft.weight : ""}
              onChange={(event) => {
                change({ ...draft, weight: event.target.valueAsNumber });
              }}
            />
          )}
        </Field>
        <Field
          label="Independence group"
          hint="Domains in one group count as one source for corroboration."
        >
          {({ id, describedBy }) => (
            <TextInput
              id={id}
              aria-describedby={describedBy}
              value={draft.independence_group}
              onChange={(event) => {
                change({ ...draft, independence_group: event.target.value });
              }}
            />
          )}
        </Field>
        <Field label="Minimum delay between requests (ms)">
          {({ id }) => (
            <TextInput
              id={id}
              type="number"
              min={0}
              step={100}
              value={Number.isFinite(draft.min_delay_ms) ? draft.min_delay_ms : ""}
              onChange={(event) => {
                change({ ...draft, min_delay_ms: event.target.valueAsNumber });
              }}
            />
          )}
        </Field>
      </div>
      <Checkbox
        label="Enabled (fetch from this domain)"
        checked={draft.enabled}
        onChange={(event) => {
          change({ ...draft, enabled: event.target.checked });
        }}
      />
      <Field label="Notes" className="mt-3" error={error}>
        {({ id, describedBy }) => (
          <TextArea
            id={id}
            rows={2}
            aria-describedby={describedBy}
            value={draft.notes}
            onChange={(event) => {
              change({ ...draft, notes: event.target.value });
            }}
          />
        )}
      </Field>
      <p className="text-sm text-slate-700">
        Saving does not re-score anything. After the save you see how many entities cite this domain
        and can start the re-score.
      </p>
      {failure !== null ? (
        <div className="mt-3">
          <ErrorNotice error={failure} onReload={onClose} />
        </div>
      ) : null}
    </Dialog>
  );
}

export function SourcesScreen(): ReactElement {
  const queryClient = useQueryClient();
  const canEdit = useCan("edit_sources");
  const [filters, setFilters] = useState<SourceDomainQuery>({});
  const list = usePaged(keys.sources(filters), (cursor) =>
    listSourceDomains({ ...filters, cursor }),
  );
  const [editing, setEditing] = useState<SourceDomain | null>(null);
  const [rescoring, setRescoring] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  /** The last saved change, with the effect the PATCH reported. */
  const [saved, setSaved] = useState<SourceDomainPatchResult | null>(null);
  const now = Date.now();

  const refresh = (): void => {
    void queryClient.invalidateQueries({ queryKey: keys.sourcesAll });
  };
  const rescore = useMutation({
    mutationFn: (domain: string) => rescoreSourceDomain(domain),
    onSuccess: (result, domain) => {
      setRescoring(null);
      setSaved(null);
      setDone(
        `${result.enqueued} of ${result.entities} entities citing ${domain} queued for re-scoring.${result.capped ? " The limit for one request was reached: start the re-score again for the rest." : ""}`,
      );
      void queryClient.invalidateQueries({ queryKey: keys.dashboard });
    },
  });

  return (
    <div>
      <PageHeader
        title="Source domains"
        description="How much each site's statements count, and which sites share an origin. Changes do not re-score anything until you start a re-score."
      />
      {done ? (
        <div className="mb-3">
          <Notice tone="ok" title={done}>
            {null}
          </Notice>
        </div>
      ) : null}
      {saved ? (
        <div className="mb-3">
          <Notice tone={saved.rescore_offered ? "warn" : "ok"} title={`${saved.domain} saved`}>
            <p>
              {saved.affected_entities} entities cite this domain, {saved.affected_published} of
              them published.{" "}
              {saved.rescore_offered
                ? "They keep their current scores until you start a re-score."
                : "No re-score is needed for this change."}
            </p>
            {saved.rescore_offered && canEdit ? (
              <div className="mt-2">
                <Button
                  size="sm"
                  onClick={() => {
                    rescore.reset();
                    setRescoring(saved.domain);
                  }}
                >
                  Re-score now
                </Button>
              </div>
            ) : null}
          </Notice>
        </div>
      ) : null}
      <form
        aria-label="Filters"
        className="mb-3 flex flex-wrap items-end gap-3"
        onSubmit={(event) => {
          event.preventDefault();
        }}
      >
        <label>
          <span className="mb-1 block font-medium">Domain contains</span>
          <TextInput
            defaultValue={filters.q ?? ""}
            onBlur={(event) => {
              const q = event.target.value.trim();
              setFilters({ ...filters, q: q.length > 0 ? q : undefined });
            }}
          />
        </label>
        <label>
          <span className="mb-1 block font-medium">Reputation</span>
          <Select
            value={filters.reputation ?? ""}
            onChange={(event) => {
              const v = event.target.value;
              setFilters({ ...filters, reputation: v === "" ? undefined : (v as Reputation) });
            }}
          >
            <option value="">All</option>
            {REPUTATIONS.map((reputation) => (
              <option key={reputation} value={reputation}>
                {REPUTATION_LABELS[reputation]}
              </option>
            ))}
          </Select>
        </label>
      </form>
      <PagedBody list={list} empty="No domains match.">
        <table className="bb-table bg-white">
          <caption className="sr-only">Source domains</caption>
          <thead>
            <tr>
              <th scope="col">Domain</th>
              <th scope="col">Reputation</th>
              <th scope="col">Weight</th>
              <th scope="col">Independence group</th>
              <th scope="col">Documents</th>
              <th scope="col">Claims approved / rejected</th>
              <th scope="col">Fetching</th>
              {canEdit ? <th scope="col">Actions</th> : null}
            </tr>
          </thead>
          <tbody>
            {list.items.map((source) => (
              <tr key={source.domain}>
                <td>
                  <span className="font-medium">{source.domain}</span>
                  {source.notes ? (
                    <div className="text-xs text-slate-700">{source.notes}</div>
                  ) : null}
                </td>
                <td>{REPUTATION_LABELS[source.reputation]}</td>
                <td className="tabular-nums">{source.weight.toFixed(2)}</td>
                <td>{source.independence_group}</td>
                <td className="tabular-nums">{source.documents}</td>
                <td className="tabular-nums">
                  {source.claims_approved} / {source.claims_rejected}{" "}
                  {source.review_reputation ||
                  highRejection(source.claims_approved, source.claims_rejected) ? (
                    <Badge tone="warn">
                      {formatPercent(
                        source.claims_rejected,
                        source.claims_approved + source.claims_rejected,
                      )}{" "}
                      rejected
                    </Badge>
                  ) : null}
                </td>
                {/* The API has no count of disputes citing a domain. */}
                <td>
                  {source.enabled ? "enabled" : <Badge tone="neutral">disabled</Badge>}{" "}
                  {source.strict ? <Badge tone="neutral">strict</Badge> : null}{" "}
                  {source.blocked_until !== null && Date.parse(source.blocked_until) > now ? (
                    <Badge tone="warn">blocked until {formatDateTime(source.blocked_until)}</Badge>
                  ) : null}
                  <div className="text-xs text-slate-700">
                    {source.min_delay_ms} ms between requests
                    {source.daily_cap !== null ? ` · at most ${source.daily_cap} a day` : ""}
                    {source.breaker_trips > 0 ? ` · breaker tripped ${source.breaker_trips}×` : ""}
                  </div>
                </td>
                {canEdit ? (
                  <td>
                    <div className="flex gap-2">
                      <Button
                        size="sm"
                        onClick={() => {
                          setDone(null);
                          setSaved(null);
                          setEditing(source);
                        }}
                      >
                        Edit
                      </Button>
                      <Button
                        size="sm"
                        onClick={() => {
                          rescore.reset();
                          setDone(null);
                          setRescoring(source.domain);
                        }}
                      >
                        Re-score
                      </Button>
                    </div>
                  </td>
                ) : null}
              </tr>
            ))}
          </tbody>
        </table>
      </PagedBody>

      {editing ? (
        <EditDialog
          key={editing.domain}
          source={editing}
          onClose={() => {
            setEditing(null);
            refresh();
          }}
          onSaved={(result) => {
            setEditing(null);
            setSaved(result);
            refresh();
          }}
        />
      ) : null}
      <ConfirmDialog
        open={rescoring !== null}
        title={`Re-score entities citing ${rescoring ?? ""}?`}
        confirmLabel="Start re-score"
        busy={rescore.isPending}
        onClose={() => {
          setRescoring(null);
        }}
        onConfirm={() => {
          if (rescoring !== null) rescore.mutate(rescoring);
        }}
      >
        <p>
          Every entity with a claim from this domain is scored again with the current reputation and
          weight. Published tiers may change; changes into T1, T3 or T4 still wait for review.
        </p>
        {rescore.isError ? (
          <div className="mt-3">
            <ErrorNotice error={rescore.error} />
          </div>
        ) : null}
      </ConfirmDialog>
    </div>
  );
}
