import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState, type ReactElement } from "react";

import {
  getEntity,
  getTierHistory,
  patchEntity,
  reanalyseEntity,
  rescoreEntity,
  undoMerge,
} from "../api/endpoints";
import { invalidateEntity, keys } from "../api/keys";
import { staffLabel } from "../api/types";
import type { Entity, EntityPatch, TierHistoryEntry } from "../api/types";
import { ReasonDialog } from "../components/ReasonDialog";
import { TierBadge } from "../components/TierBadge";
import {
  Badge,
  Button,
  ErrorNotice,
  Fact,
  Field,
  Loading,
  Notice,
  PageHeader,
  Panel,
  TextInput,
} from "../components/ui";
import { DISPUTE_STATUS_LABELS } from "../lib/disputes";
import {
  changeCauseLabel,
  formatDate,
  formatDateTime,
  formatYears,
  shortId,
  yearOf,
} from "../lib/format";
import { useCan } from "../lib/me";

/** Tier history: each change labelled by its cause, as on the public page, plus unpublished rows. */
function TierHistory({ entries }: { entries: readonly TierHistoryEntry[] }): ReactElement {
  if (entries.length === 0) return <p className="text-slate-700">No assessments yet.</p>;
  return (
    <table className="bb-table">
      <caption className="sr-only">Tier history</caption>
      <thead>
        <tr>
          <th scope="col">From</th>
          <th scope="col">To</th>
          <th scope="col">Tier</th>
          <th scope="col">Cause of the change</th>
          <th scope="col">Reviewer</th>
          <th scope="col">Status</th>
        </tr>
      </thead>
      <tbody>
        {entries.map((entry) => (
          <tr key={entry.assessment_id}>
            {/* `from` is the publication time; rows never published have none. */}
            <td>{entry.from ? formatDate(entry.from) : "not published"}</td>
            <td>{entry.to ? formatDate(entry.to) : entry.from ? "current" : "—"}</td>
            <td>
              <TierBadge tier={entry.tier} />
              {entry.overridden ? " (override)" : ""}
            </td>
            <td>
              {entry.change_cause === "method_change" ? (
                <Badge tone="info">{changeCauseLabel(entry.change_cause)}</Badge>
              ) : (
                changeCauseLabel(entry.change_cause)
              )}
              {entry.note ? <div className="text-xs text-slate-700">{entry.note}</div> : null}
              {entry.withdrawn_reason ? (
                <div className="text-xs text-slate-700">Withdrawn: {entry.withdrawn_reason}</div>
              ) : null}
            </td>
            <td>{staffLabel(entry.reviewed_by)}</td>
            <td>{entry.status.replace("_", " ")}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

type EntityDialog = "hide" | "reanalyse" | { undo: string };

/** Screen 4: the entity page. */
export function EntityScreen({ entityId }: { entityId: string }): ReactElement {
  const queryClient = useQueryClient();
  const canEdit = useCan("decide_merge");
  const canUndo = useCan("undo_merge");
  const canReanalyse = useCan("reanalyse");
  const entityQuery = useQuery({
    queryKey: keys.entity(entityId),
    queryFn: () => getEntity(entityId),
  });
  const history = useQuery({
    queryKey: keys.entityHistory(entityId),
    queryFn: () => getTierHistory(entityId),
  });
  const [disambiguation, setDisambiguation] = useState<string | null>(null);
  const [dialog, setDialog] = useState<EntityDialog | null>(null);
  const [done, setDone] = useState<string | null>(null);

  const reload = (): void => {
    invalidateEntity(queryClient, entityId);
  };
  const act = useMutation({
    mutationFn: (job: { run: () => Promise<unknown>; message: string }) => job.run(),
    onSuccess: (_data, job) => {
      setDialog(null);
      setDisambiguation(null);
      setDone(job.message);
      reload();
    },
  });

  if (entityQuery.isPending) return <Loading />;
  if (entityQuery.isError) {
    return (
      <ErrorNotice
        error={entityQuery.error}
        onRetry={() => {
          void entityQuery.refetch();
        }}
      />
    );
  }
  const entity: Entity = entityQuery.data;
  const patch = (change: EntityPatch, message: string): void => {
    setDone(null);
    act.mutate({ run: () => patchEntity(entity.id, entity.etag, change), message });
  };
  const draft = disambiguation ?? entity.disambiguation ?? "";

  return (
    <div>
      <PageHeader
        title={entity.name}
        description={`${entity.kind} · ${entity.country ?? "country unknown"} · ${formatYears(entity.begin_year, entity.end_year)}`}
        actions={
          <>
            <Link
              to="/review/$entityId"
              params={{ entityId }}
              className="rounded border border-blue-800 bg-blue-700 px-3 py-1.5 font-medium text-white"
            >
              Open review workspace
            </Link>
            {canReanalyse ? (
              <>
                <Button
                  onClick={() => {
                    setDialog("reanalyse");
                  }}
                >
                  Re-analyse
                </Button>
                <Button
                  busy={act.isPending && dialog === null}
                  onClick={() => {
                    setDone(null);
                    act.mutate({
                      run: () => rescoreEntity(entity.id),
                      message: "Re-score queued.",
                    });
                  }}
                >
                  Re-score
                </Button>
              </>
            ) : null}
          </>
        }
      />
      <div className="mb-3 space-y-2">
        {entity.status === "hidden" ? (
          <Notice tone="warn" title="Hidden">
            This entity is removed from the public site.
          </Notice>
        ) : null}
        {entity.status === "merged" ? (
          <Notice tone="info" title="Merged">
            This entity was merged into another; its public page redirects to the survivor.
          </Notice>
        ) : null}
        {done ? (
          <Notice tone="ok" title={done}>
            {null}
          </Notice>
        ) : null}
        {act.isError && dialog === null ? (
          <ErrorNotice error={act.error} onReload={reload} />
        ) : null}
      </div>

      <div className="grid grid-cols-2 gap-4">
        <Panel title="Identity">
          <dl>
            <Fact label="Status">
              {entity.status}
              {entity.in_scope ? "" : " · out of scope"}
            </Fact>
            <Fact label="Aliases">
              {entity.aliases.length > 0
                ? entity.aliases
                    .map((a) => (a.ambiguous ? `${a.alias} (ambiguous)` : a.alias))
                    .join(", ")
                : "—"}
            </Fact>
            <Fact label="External IDs">
              {entity.external_ids.length > 0
                ? entity.external_ids.map((x) => `${x.source}: ${x.external_id}`).join(" · ")
                : "—"}
            </Fact>
            {/* No "same name" list: GET /entities/{id} does not return one (the
                review bundle's `same_name_entities` does). */}
          </dl>
          {canEdit ? (
            <form
              className="mt-3"
              onSubmit={(event) => {
                event.preventDefault();
                patch({ disambiguation: draft.trim() }, "Disambiguation saved.");
              }}
            >
              <Field
                label="Disambiguation"
                hint="Genre and descriptor shown publicly next to the name, e.g. “Polish black metal, 1994–present”."
              >
                {({ id, describedBy }) => (
                  <TextInput
                    id={id}
                    value={draft}
                    aria-describedby={describedBy}
                    onChange={(event) => {
                      setDisambiguation(event.target.value);
                    }}
                  />
                )}
              </Field>
              <div className="flex flex-wrap gap-2">
                <Button type="submit" disabled={disambiguation === null} busy={act.isPending}>
                  Save disambiguation
                </Button>
                {entity.status === "active" ? (
                  <Button
                    variant="danger"
                    onClick={() => {
                      setDialog("hide");
                    }}
                  >
                    Hide from the public site
                  </Button>
                ) : null}
                {entity.status === "hidden" ? (
                  <Button
                    onClick={() => {
                      patch({ status: "active" }, "Entity is visible again.");
                    }}
                  >
                    Unhide
                  </Button>
                ) : null}
                <Button
                  onClick={() => {
                    patch(
                      { in_scope: !entity.in_scope },
                      entity.in_scope ? "Marked out of scope." : "Marked in scope.",
                    );
                  }}
                >
                  {entity.in_scope ? "Mark out of scope" : "Mark in scope"}
                </Button>
              </div>
            </form>
          ) : null}
        </Panel>

        <Panel title="Merge history">
          {entity.merge_history.length === 0 ? (
            <p className="text-slate-700">No merges.</p>
          ) : (
            <ul className="space-y-2">
              {entity.merge_history.map((merge) => (
                <li key={merge.id} className="flex items-center justify-between gap-2">
                  {/* The log carries IDs and the audit actor string, not names. */}
                  <span>
                    {merge.op === "merge" ? "Merge" : merge.op}:{" "}
                    {merge.survivor_id === entity.id ? (
                      <>
                        entity{" "}
                        <Link
                          to="/entities/$id"
                          params={{ id: merge.merged_id }}
                          className="text-blue-800 underline"
                        >
                          {shortId(merge.merged_id)}
                        </Link>{" "}
                        into this one
                      </>
                    ) : (
                      <>
                        this entity into{" "}
                        <Link
                          to="/entities/$id"
                          params={{ id: merge.survivor_id }}
                          className="text-blue-800 underline"
                        >
                          {shortId(merge.survivor_id)}
                        </Link>
                      </>
                    )}{" "}
                    on {formatDate(merge.at)} by {merge.actor}
                    {merge.undone_at ? ` · undone ${formatDate(merge.undone_at)}` : ""}
                  </span>
                  {/* Only `merge` rows can be undone (a `split` row cannot). */}
                  {canUndo && merge.op === "merge" && merge.undone_at === null ? (
                    <Button
                      size="sm"
                      onClick={() => {
                        setDialog({ undo: merge.id });
                      }}
                    >
                      Undo merge
                    </Button>
                  ) : null}
                </li>
              ))}
            </ul>
          )}
          <p className="mt-3 text-xs text-slate-700">
            Split (one entity is really two bands): undo the merge when one exists. Otherwise it is
            a manual procedure: create the second entity, move aliases, external IDs and documents,
            then re-analyse both.
          </p>
        </Panel>

        <Panel title="Tier history" className="col-span-2">
          {history.isPending ? <Loading /> : null}
          {history.isError ? <ErrorNotice error={history.error} /> : null}
          {history.data ? <TierHistory entries={history.data} /> : null}
        </Panel>

        <Panel title="Assessments (any status)" className="col-span-2">
          {entity.assessments.length === 0 ? (
            <p className="text-slate-700">None.</p>
          ) : (
            <table className="bb-table">
              <thead>
                <tr>
                  <th scope="col">Scored</th>
                  <th scope="col">Status</th>
                  <th scope="col">Tier</th>
                  <th scope="col">Confidence</th>
                  <th scope="col">Published</th>
                  <th scope="col">Reviewer</th>
                </tr>
              </thead>
              <tbody>
                {entity.assessments.map((a) => (
                  <tr key={a.id}>
                    <td>{formatDateTime(a.created_at)}</td>
                    <td>{a.status.replace("_", " ")}</td>
                    <td>
                      <TierBadge tier={a.effective_tier} compact />
                      {a.effective_tier !== a.tier ? ` (rules: T${a.tier})` : ""}
                    </td>
                    <td className="tabular-nums">{a.confidence.toFixed(2)}</td>
                    <td>{a.published_at ? formatDateTime(a.published_at) : "—"}</td>
                    <td>
                      {staffLabel(a.reviewed_by)}
                      {a.second_reviewed_by ? ` + ${staffLabel(a.second_reviewed_by)}` : ""}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </Panel>

        <Panel title="Edges" className="col-span-2">
          {entity.edges.length === 0 ? (
            <p className="text-slate-700">No edges.</p>
          ) : (
            <table className="bb-table">
              <thead>
                <tr>
                  <th scope="col">Relation</th>
                  <th scope="col">Entity</th>
                  <th scope="col">Years</th>
                  <th scope="col">Source</th>
                </tr>
              </thead>
              <tbody>
                {entity.edges.map((edge) => (
                  <tr key={edge.id}>
                    <td>
                      {edge.outgoing ? "" : "← "}
                      {edge.kind.replaceAll("_", " ")}
                    </td>
                    <td>
                      <Link
                        to="/entities/$id"
                        params={{ id: edge.other.id }}
                        className="text-blue-800 underline"
                      >
                        {edge.other.name}
                      </Link>{" "}
                      <span className="text-xs text-slate-600">({edge.other.kind})</span>
                    </td>
                    <td>
                      {edge.start_date !== null || edge.end_date !== null
                        ? formatYears(yearOf(edge.start_date), yearOf(edge.end_date))
                        : "—"}
                    </td>
                    {/* The other entity's tier is not part of the edge list. */}
                    <td>{edge.source ?? "—"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </Panel>

        <Panel title="Open disputes">
          {entity.open_disputes.length === 0 ? (
            <p className="text-slate-700">None.</p>
          ) : (
            <ul>
              {entity.open_disputes.map((d) => (
                <li key={d.id}>
                  <Link
                    to="/disputes/$id"
                    params={{ id: d.id }}
                    className="text-blue-800 underline"
                  >
                    {d.public_ref}
                  </Link>{" "}
                  · {DISPUTE_STATUS_LABELS[d.status]}
                  {d.sla_due_at ? ` · due ${formatDate(d.sla_due_at)}` : ""}
                </li>
              ))}
            </ul>
          )}
        </Panel>
        <Panel title="Tips">
          {entity.tips.length === 0 ? (
            <p className="text-slate-700">None.</p>
          ) : (
            <ul>
              {entity.tips.map((tip) => (
                <li key={tip.id}>
                  <span className="font-mono break-all">{tip.url ?? "no URL"}</span> · {tip.status}{" "}
                  · {formatDate(tip.created_at)}
                </li>
              ))}
            </ul>
          )}
        </Panel>
      </div>

      <ReasonDialog
        open={dialog === "hide"}
        title="Hide this entity from the public site?"
        label="Note for the audit log"
        required={false}
        confirmLabel="Hide"
        danger
        busy={act.isPending}
        error={act.error}
        onReload={reload}
        onClose={() => {
          setDialog(null);
        }}
        onConfirm={(note) => {
          act.mutate({
            run: () =>
              patchEntity(entity.id, entity.etag, {
                status: "hidden",
                ...(note.length > 0 ? { note } : {}),
              }),
            message: "Entity hidden.",
          });
        }}
      >
        <p>Its page and search entry disappear from the public site at once. This is audited.</p>
      </ReasonDialog>
      <ReasonDialog
        open={dialog === "reanalyse"}
        title="Request re-analysis"
        label="Reason"
        minLength={3}
        confirmLabel="Re-analyse"
        busy={act.isPending}
        error={act.error}
        onClose={() => {
          setDialog(null);
        }}
        onConfirm={(reason) => {
          act.mutate({
            run: () => reanalyseEntity(entity.id, reason),
            message: "Re-analysis queued.",
          });
        }}
      />
      <ReasonDialog
        open={typeof dialog === "object" && dialog !== null}
        title="Undo this merge"
        label="Reason"
        minLength={5}
        confirmLabel="Undo merge"
        danger
        busy={act.isPending}
        error={act.error}
        onClose={() => {
          setDialog(null);
        }}
        onConfirm={(reason) => {
          if (typeof dialog === "object" && dialog !== null) {
            const id = dialog.undo;
            act.mutate({ run: () => undoMerge(id, reason), message: "Merge undone." });
          }
        }}
      >
        <p>
          Restores both entities exactly as they were before the merge and returns the pair to the
          merge queue. Reviewers can undo within 7 days of the merge.
        </p>
      </ReasonDialog>
    </div>
  );
}
