import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useEffect, useState, type ReactElement, type ReactNode } from "react";

import { decideMerge, listMergeCandidates, undoMerge } from "../api/endpoints";
import { keys } from "../api/keys";
import type { MergeCandidate, MergeCandidatePage, MergeSide, MergeStatus } from "../api/types";
import { PagedBody, usePaged, type PagedResult } from "../components/Paged";
import { ReasonDialog } from "../components/ReasonDialog";
import { MaybeTier } from "../components/TierBadge";
import {
  Badge,
  Button,
  Checkbox,
  ErrorNotice,
  Field,
  Loading,
  Notice,
  PageHeader,
  Panel,
  Select,
  TextArea,
  useNow,
} from "../components/ui";
import { formatAge, formatYears } from "../lib/format";
import { useCan } from "../lib/me";
import {
  defaultSurvivor,
  EDGE_GROUPS,
  edgeNames,
  isShared,
  matchScalar,
  sharedItems,
  type FactMatch,
} from "../lib/merges";

/** Pairs that can still be decided: `pending` and `deferred`. */
type OpenStatus = Extract<MergeStatus, "pending" | "deferred">;

function useMerges(status: OpenStatus): PagedResult<MergeCandidatePage> {
  return usePaged(keys.merges(status), (cursor) => listMergeCandidates(status, cursor));
}

/** Screen 5: the merge queue. Bulk action allowed: mark pairs distinct. */
export function MergeQueueScreen(): ReactElement {
  const now = useNow();
  const queryClient = useQueryClient();
  const canDecide = useCan("decide_merge");
  const [status, setStatus] = useState<OpenStatus>("pending");
  const list = useMerges(status);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());

  const bulk = useMutation({
    mutationFn: async (pairs: MergeCandidate[]): Promise<number> => {
      for (const pair of pairs) {
        await decideMerge(pair.id, pair.etag, { decision: "distinct" });
      }
      return pairs.length;
    },
    onSettled: () => {
      setPicked(new Set());
      void queryClient.invalidateQueries({ queryKey: keys.mergesAll });
      void queryClient.invalidateQueries({ queryKey: keys.dashboard });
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
        title="Merge candidates"
        description="Pairs that entity resolution scored between its thresholds, highest score first. Decide whether they are the same entity. A “distinct” decision is remembered: the pair is never proposed again."
      />
      <label className="mb-3 block">
        <span className="mb-1 block font-medium">Show</span>
        <Select
          value={status}
          onChange={(event) => {
            setPicked(new Set());
            setStatus(event.target.value === "deferred" ? "deferred" : "pending");
          }}
        >
          <option value="pending">Pending</option>
          <option value="deferred">Deferred (can still be decided)</option>
        </Select>
      </label>
      {canDecide && picked.size > 0 ? (
        <div className="mb-3 flex items-center gap-3">
          <Button
            busy={bulk.isPending}
            onClick={() => {
              bulk.mutate(list.items.filter((pair) => picked.has(pair.id)));
            }}
          >
            Mark {picked.size} selected as distinct
          </Button>
        </div>
      ) : null}
      {bulk.isError ? (
        <div className="mb-3">
          <ErrorNotice error={bulk.error} onReload={list.refetch} />
        </div>
      ) : null}
      {bulk.isSuccess ? (
        <div className="mb-3">
          <Notice tone="ok" title={`${bulk.data} pairs marked distinct.`}>
            {null}
          </Notice>
        </div>
      ) : null}
      <PagedBody list={list} empty={`No ${status} merge candidates.`}>
        <table className="bb-table bg-white">
          <caption className="sr-only">Merge candidates ({status})</caption>
          <thead>
            <tr>
              {canDecide ? (
                <th scope="col">
                  <span className="sr-only">Select</span>
                </th>
              ) : null}
              <th scope="col">Entity A</th>
              <th scope="col">Entity B</th>
              <th scope="col">Score</th>
              <th scope="col">Waiting</th>
              <th scope="col">
                <span className="sr-only">Open</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {list.items.map((pair) => (
              <tr key={pair.id}>
                {canDecide ? (
                  <td>
                    <Checkbox
                      label={
                        <span className="sr-only">
                          Select {pair.a.name} and {pair.b.name}
                        </span>
                      }
                      checked={picked.has(pair.id)}
                      onChange={(event) => {
                        toggle(pair.id, event.target.checked);
                      }}
                    />
                  </td>
                ) : null}
                {[pair.a, pair.b].map((side) => (
                  <td key={side.id}>
                    <span className="font-medium">{side.name}</span>{" "}
                    <MaybeTier tier={side.published_tier} none="" compact />
                    <div className="text-xs text-slate-600">
                      {side.country ?? "country unknown"} ·{" "}
                      {formatYears(side.begin_year, side.end_year)}
                    </div>
                  </td>
                ))}
                <td className="tabular-nums">{pair.score.toFixed(2)}</td>
                <td>{formatAge(pair.created_at, now)}</td>
                <td>
                  <Link
                    to="/merges/$id"
                    params={{ id: pair.id }}
                    className="rounded border border-slate-500 bg-white px-2 py-0.5 font-medium"
                  >
                    Compare
                  </Link>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </PagedBody>
    </div>
  );
}

const MATCH_TEXT: Record<FactMatch, string> = { same: "same", conflict: "differs", unknown: "" };

function MatchMark({ match }: { match: FactMatch }): ReactElement | null {
  if (match === "unknown") return null;
  return <Badge tone={match === "same" ? "ok" : "danger"}>{MATCH_TEXT[match]}</Badge>;
}

function ListCell({
  items,
  shared,
}: {
  items: readonly string[];
  shared: readonly string[];
}): ReactElement {
  if (items.length === 0) return <span className="text-slate-600">—</span>;
  return (
    <ul>
      {items.map((item) => (
        <li key={item}>
          {isShared(item, shared) ? (
            <>
              <strong>{item}</strong> <span className="text-xs text-emerald-900">(shared)</span>
            </>
          ) : (
            item
          )}
        </li>
      ))}
    </ul>
  );
}

function CompareRow({
  label,
  a,
  b,
  match,
}: {
  label: string;
  a: ReactNode;
  b: ReactNode;
  match?: FactMatch;
}): ReactElement {
  return (
    <tr>
      <th scope="row" className="w-40 font-medium">
        {label} {match ? <MatchMark match={match} /> : null}
      </th>
      <td className="w-1/2">{a}</td>
      <td className="w-1/2">{b}</td>
    </tr>
  );
}

function Compare({ pair }: { pair: MergeCandidate }): ReactElement {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const canDecide = useCan("decide_merge");
  const canUndo = useCan("undo_merge");
  const { a, b } = pair;
  const [survivor, setSurvivor] = useState<string>(() => defaultSurvivor(a, b));
  const [note, setNote] = useState("");
  const [undoOpen, setUndoOpen] = useState(false);

  const decide = useMutation({
    mutationFn: (decision: "merged" | "distinct" | "deferred") =>
      decideMerge(pair.id, pair.etag, {
        decision,
        survivor_id: decision === "merged" ? survivor : undefined,
        note: note.trim().length > 0 ? note.trim() : undefined,
      }),
    onSuccess: (result) => {
      void queryClient.invalidateQueries({ queryKey: keys.mergesAll });
      void queryClient.invalidateQueries({ queryKey: keys.dashboard });
      if (result.status === "merged") {
        // Both entity pages changed (one now redirects to the other).
        void queryClient.invalidateQueries({ queryKey: keys.entity(a.id) });
        void queryClient.invalidateQueries({ queryKey: keys.entity(b.id) });
      } else {
        void navigate({ to: "/merges" });
      }
    },
  });
  const undo = useMutation({
    mutationFn: (input: { id: string; reason: string }) => undoMerge(input.id, input.reason),
    onSuccess: () => {
      setUndoOpen(false);
      void queryClient.invalidateQueries({ queryKey: keys.mergesAll });
      void queryClient.invalidateQueries({ queryKey: keys.dashboard });
      void queryClient.invalidateQueries({ queryKey: keys.entity(a.id) });
      void queryClient.invalidateQueries({ queryKey: keys.entity(b.id) });
      void navigate({ to: "/merges" });
    },
  });

  const idsOf = (s: MergeSide): string[] =>
    s.external_ids.map((x) => `${x.source}: ${x.external_id}`);
  const sharedAliases = sharedItems(a.aliases, b.aliases);
  const sharedIds = sharedItems(idsOf(a), idsOf(b));
  // Members, labels and releases come as one `edges` list per side.
  const edgeRows = EDGE_GROUPS.map((group) => {
    const namesA = edgeNames(a, group.kinds);
    const namesB = edgeNames(b, group.kinds);
    return { label: group.label, namesA, namesB, shared: sharedItems(namesA, namesB) };
  });
  const side = (s: MergeSide, list: readonly string[], common: readonly string[]): ReactElement => (
    <ListCell key={s.id} items={list} shared={common} />
  );
  const decided = decide.data;
  const merged = decided !== undefined && decided.status === "merged" ? decided : null;
  const mergedLogId = merged?.merge_log_id;
  const publishedInvolved = a.published_tier !== null || b.published_tier !== null;

  return (
    <div>
      <Panel title={`Score ${pair.score.toFixed(2)}`}>
        <table className="bb-table">
          <caption className="sr-only">
            Side-by-side comparison; shared and conflicting facts are labelled
          </caption>
          <thead>
            <tr>
              <th scope="col">Fact</th>
              <th scope="col">A: {a.name}</th>
              <th scope="col">B: {b.name}</th>
            </tr>
          </thead>
          <tbody>
            <CompareRow label="Name" a={a.name} b={b.name} match={matchScalar(a.name, b.name)} />
            <CompareRow label="Kind" a={a.kind} b={b.kind} match={matchScalar(a.kind, b.kind)} />
            <CompareRow
              label="Country"
              a={a.country ?? "unknown"}
              b={b.country ?? "unknown"}
              match={matchScalar(a.country, b.country)}
            />
            <CompareRow
              label="Years"
              a={formatYears(a.begin_year, a.end_year)}
              b={formatYears(b.begin_year, b.end_year)}
              match={matchScalar(a.begin_year, b.begin_year)}
            />
            <CompareRow
              label="Descriptor"
              a={a.disambiguation ?? "—"}
              b={b.disambiguation ?? "—"}
            />
            <CompareRow
              label="Aliases"
              a={side(a, a.aliases, sharedAliases)}
              b={side(b, b.aliases, sharedAliases)}
            />
            {edgeRows.map((row) => (
              <CompareRow
                key={row.label}
                label={row.label}
                a={side(a, row.namesA, row.shared)}
                b={side(b, row.namesB, row.shared)}
              />
            ))}
            <CompareRow
              label="External IDs"
              a={side(a, idsOf(a), sharedIds)}
              b={side(b, idsOf(b), sharedIds)}
            />
            <CompareRow
              label="Published tier"
              a={<MaybeTier tier={a.published_tier} none="none" />}
              b={<MaybeTier tier={b.published_tier} none="none" />}
            />
            <CompareRow
              label="Pages"
              a={
                <Link to="/entities/$id" params={{ id: a.id }} className="text-blue-800 underline">
                  Entity page
                </Link>
              }
              b={
                <Link to="/entities/$id" params={{ id: b.id }} className="text-blue-800 underline">
                  Entity page
                </Link>
              }
            />
          </tbody>
        </table>
      </Panel>

      <Panel title="Feature scores" className="mt-4">
        <dl className="grid grid-cols-4 gap-x-4 gap-y-1">
          {Object.entries(pair.features).map(([name, value]) => (
            <div key={name} className="flex justify-between gap-2 border-b border-slate-100">
              <dt className="font-mono text-xs">{name}</dt>
              <dd className="tabular-nums">
                {typeof value === "number" ? value.toFixed(2) : JSON.stringify(value)}
              </dd>
            </div>
          ))}
        </dl>
      </Panel>

      {merged ? (
        <div className="mt-4">
          <Notice
            tone="ok"
            title="Merged."
            actions={
              canUndo ? (
                <Button
                  onClick={() => {
                    setUndoOpen(true);
                  }}
                >
                  Undo
                </Button>
              ) : undefined
            }
          >
            The merged entity’s rows were re-pointed to the{" "}
            <Link to="/entities/$id" params={{ id: merged.survivor_id }} className="underline">
              survivor
            </Link>
            .{merged.reanalysis_queued ? " The survivor is being re-analysed." : ""}{" "}
            <Link to="/merges" className="underline">
              Back to the queue
            </Link>
          </Notice>
        </div>
      ) : canDecide ? (
        <Panel title="Decision" className="mt-4">
          <fieldset className="mb-3">
            <legend className="mb-1 font-medium">Survivor (if merged)</legend>
            {[a, b].map((s, index) => (
              <label key={s.id} className="mr-6 inline-flex items-center gap-2">
                <input
                  type="radio"
                  name="survivor"
                  className="h-4 w-4"
                  checked={survivor === s.id}
                  onChange={() => {
                    setSurvivor(s.id);
                  }}
                />
                <span>
                  {index === 0 ? "A" : "B"}: {s.name}
                  {defaultSurvivor(a, b) === s.id
                    ? " (default: has a MusicBrainz ID, or is older)"
                    : ""}
                </span>
              </label>
            ))}
          </fieldset>
          {publishedInvolved ? (
            <div className="mb-3">
              <Notice tone="warn" title="A published assessment is involved">
                Merging unpublishes the merged entity’s assessment (its page redirects to the
                survivor) and re-analyses the survivor at high priority.
              </Notice>
            </div>
          ) : null}
          <Field label="Note (optional)">
            {({ id }) => (
              <TextArea
                id={id}
                rows={2}
                value={note}
                onChange={(event) => {
                  setNote(event.target.value);
                }}
              />
            )}
          </Field>
          <div className="flex flex-wrap gap-2">
            <Button
              variant="primary"
              busy={decide.isPending}
              onClick={() => {
                decide.mutate("merged");
              }}
            >
              Merge (same entity)
            </Button>
            <Button
              busy={decide.isPending}
              onClick={() => {
                decide.mutate("distinct");
              }}
            >
              Distinct (different entities)
            </Button>
            <Button
              busy={decide.isPending}
              onClick={() => {
                decide.mutate("deferred");
              }}
            >
              Defer (not enough information)
            </Button>
          </div>
          <p className="mt-2 text-xs text-slate-700">
            Merged and distinct decisions are also labels for entity resolution; deferring produces
            none.
          </p>
          {decide.isError ? (
            <div className="mt-3">
              <ErrorNotice
                error={decide.error}
                onReload={() => {
                  void queryClient.invalidateQueries({ queryKey: keys.mergesAll });
                }}
              />
            </div>
          ) : null}
        </Panel>
      ) : null}

      <ReasonDialog
        open={undoOpen}
        title="Undo this merge"
        label="Reason"
        minLength={5}
        confirmLabel="Undo merge"
        danger
        busy={undo.isPending}
        error={undo.error}
        onClose={() => {
          setUndoOpen(false);
        }}
        onConfirm={(reason) => {
          if (mergedLogId) undo.mutate({ id: mergedLogId, reason });
        }}
      />
    </div>
  );
}

/**
 * Screen 6: merge compare. The API has no single-candidate read, so the pair is
 * looked up in the pending list and, when it is not there, in the deferred one.
 */
export function MergeCompareScreen({ candidateId }: { candidateId: string }): ReactElement {
  const pending = useMerges("pending");
  const deferred = useMerges("deferred");
  const found =
    pending.items.find((pair) => pair.id === candidateId) ??
    deferred.items.find((pair) => pair.id === candidateId);
  // Keep showing the pair after the decision removed it from the list.
  const [kept, setKept] = useState<MergeCandidate | null>(null);
  // Page through pending first, then deferred, until the pair is found.
  const list = pending.isSuccess && !pending.hasMore ? deferred : pending;
  const { hasMore, loadingMore, loadMore } = list;
  const searching = pending.isPending || pending.hasMore || deferred.isPending || deferred.hasMore;

  useEffect(() => {
    if (found) setKept(found);
  }, [found]);
  useEffect(() => {
    if (!found && kept === null && hasMore && !loadingMore) loadMore();
  }, [found, kept, hasMore, loadingMore, loadMore]);

  const pair = found ?? kept;
  const error = pending.error ?? deferred.error;
  return (
    <div>
      <PageHeader
        title="Merge compare"
        actions={
          <Link to="/merges" className="text-blue-800 underline">
            Back to the merge queue
          </Link>
        }
      />
      {error !== null && error !== undefined ? (
        <ErrorNotice error={error} onRetry={list.refetch} />
      ) : null}
      {pair ? <Compare key={pair.id} pair={pair} /> : null}
      {!pair && searching && (error === null || error === undefined) ? <Loading /> : null}
      {!pair && !searching && pending.isSuccess && deferred.isSuccess ? (
        <Notice tone="info" title="Not pending or deferred">
          This pair can no longer be decided: it was merged or marked distinct.
        </Notice>
      ) : null}
    </div>
  );
}
