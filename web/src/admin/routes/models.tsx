/**
 * Screen 17: model updates. A list of versions waiting for approval and the
 * history, and the promotion-gate report with approve / reject (admin, with
 * a recent sign-in).
 */
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState, type ReactElement } from "react";

import { approveModel, getModel, listModels, rejectModel } from "../api/endpoints";
import { keys } from "../api/keys";
import { needsStepUp } from "../api/session";
import { staffLabel } from "../api/types";
import type { GateCheckStatus, ModelStatus, ModelVersion } from "../api/types";
import { PagedBody, usePaged } from "../components/Paged";
import { ReasonDialog } from "../components/ReasonDialog";
import { StepUpHint } from "../components/SessionDialog";
import { TierBadge } from "../components/TierBadge";
import {
  Badge,
  Button,
  ErrorNotice,
  Fact,
  Loading,
  Notice,
  PageHeader,
  Panel,
  Select,
  useNow,
  type Tone,
} from "../components/ui";
import { formatDateTime } from "../lib/format";
import { useCan, useMe } from "../lib/me";
import { jsonText, parseTierChanges, sortTierChanges, type TierChange } from "../lib/models";

const CHECK_TONES: Record<GateCheckStatus, Tone> = {
  pass: "ok",
  fail: "danger",
  needs_approval: "warn",
  skipped: "neutral",
};

const CHECK_LABELS: Record<GateCheckStatus, string> = {
  pass: "passed",
  fail: "failed",
  needs_approval: "needs approval",
  skipped: "not measured",
};

const STATUS_TONES: Record<ModelStatus, Tone> = {
  candidate: "neutral",
  awaiting_approval: "warn",
  active: "ok",
  retired: "neutral",
  rejected: "danger",
};

function statusText(status: ModelStatus): string {
  return status.replaceAll("_", " ");
}

function ModelTable({
  caption,
  rows,
}: {
  caption: string;
  rows: readonly ModelVersion[];
}): ReactElement {
  return (
    <table className="bb-table bg-white">
      <caption className="sr-only">{caption}</caption>
      <thead>
        <tr>
          <th scope="col">Version</th>
          <th scope="col">Stage</th>
          <th scope="col">Status</th>
          <th scope="col">Gate</th>
          <th scope="col">Created</th>
          <th scope="col">Promoted</th>
          <th scope="col">Approved by</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((model) => (
          <tr key={model.version}>
            <td>
              <Link
                to="/models/$version"
                params={{ version: model.version }}
                className="font-mono text-blue-800 underline"
              >
                {model.version}
              </Link>
            </td>
            <td>{model.stage}</td>
            <td>
              <Badge tone={STATUS_TONES[model.status]}>{statusText(model.status)}</Badge>
            </td>
            {/* The list's gate mode is usually null; the detail's gate report has it. */}
            <td>{model.provisional === true ? "provisional" : (model.gate_mode ?? "—")}</td>
            <td>{formatDateTime(model.created_at)}</td>
            <td>{formatDateTime(model.promoted_at)}</td>
            <td>{staffLabel(model.approved_by)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

export function ModelsScreen(): ReactElement {
  const [history, setHistory] = useState<ModelStatus | "">("");
  // `GET /models` is not paged (`next_cursor` is always null).
  const waiting = usePaged(keys.models("awaiting_approval"), () => listModels("awaiting_approval"));
  const all = usePaged(keys.models(history === "" ? null : history), () =>
    listModels(history === "" ? undefined : history),
  );
  return (
    <div>
      <PageHeader
        title="Model updates"
        description="A retrained model or scorer that passed its automatic checks waits here. Nothing changes publicly until an admin approves it."
      />
      <Panel title="Waiting for approval" className="mb-4">
        <PagedBody list={waiting} empty="No model update is waiting.">
          <ModelTable caption="Model versions waiting for approval" rows={waiting.items} />
        </PagedBody>
      </Panel>
      <Panel
        title="All versions"
        actions={
          <label className="flex items-center gap-2 text-sm">
            <span>Status</span>
            <Select
              value={history}
              onChange={(event) => {
                setHistory(event.target.value as ModelStatus | "");
              }}
            >
              <option value="">All</option>
              {(["candidate", "awaiting_approval", "active", "retired", "rejected"] as const).map(
                (s) => (
                  <option key={s} value={s}>
                    {statusText(s)}
                  </option>
                ),
              )}
            </Select>
          </label>
        }
      >
        <PagedBody list={all} empty="No model versions.">
          <ModelTable caption="Model versions" rows={all.items} />
        </PagedBody>
      </Panel>
    </div>
  );
}

function TierChangeList({ changes }: { changes: readonly TierChange[] }): ReactElement {
  const sorted = sortTierChanges(changes);
  if (sorted.length === 0) return <p className="text-slate-700">No published tier would change.</p>;
  return (
    <table className="bb-table">
      <caption className="sr-only">Tier changes this version would cause</caption>
      <thead>
        <tr>
          <th scope="col">Entity</th>
          <th scope="col">Now</th>
          <th scope="col">Would be</th>
        </tr>
      </thead>
      <tbody>
        {sorted.map((change) => (
          <tr key={change.entity_id}>
            <td>
              {/* The API has no what-if view: the link opens the entity as it is now. */}
              <Link
                to="/review/$entityId"
                params={{ entityId: change.entity_id }}
                className="text-blue-800 underline"
              >
                {change.name}
              </Link>
            </td>
            <td>
              <TierBadge tier={change.from} compact />
            </td>
            <td>
              <TierBadge tier={change.to} compact />
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

export function ModelDetailScreen({ version }: { version: string }): ReactElement {
  const queryClient = useQueryClient();
  const me = useMe();
  const now = useNow();
  const canApprove = useCan("approve_model");
  const report = useQuery({ queryKey: keys.model(version), queryFn: () => getModel(version) });
  const [dialog, setDialog] = useState<"approve" | "reject" | null>(null);
  const [done, setDone] = useState<string | null>(null);

  const reload = (): void => {
    void queryClient.invalidateQueries({ queryKey: keys.model(version) });
    void queryClient.invalidateQueries({ queryKey: keys.modelsAll });
  };
  const decide = useMutation({
    mutationFn: async (note: string): Promise<string> => {
      const etag = report.data?.etag;
      if (etag === null || etag === undefined) throw new Error("The model version is not loaded.");
      if (dialog === "approve") {
        await approveModel(version, etag, note.length > 0 ? note : undefined);
        return "Approved. The version has been promoted.";
      }
      await rejectModel(version, etag, note);
      return "Rejected. The active version stays in place.";
    },
    onSuccess: (message) => {
      setDone(message);
      setDialog(null);
      reload();
      void queryClient.invalidateQueries({ queryKey: keys.dashboard });
    },
  });

  if (report.isPending) return <Loading />;
  if (report.isError) {
    return (
      <ErrorNotice
        error={report.error}
        onRetry={() => {
          void report.refetch();
        }}
      />
    );
  }
  const r = report.data;
  const awaiting = r.status === "awaiting_approval";
  const stale = needsStepUp(me.login_at, now);
  const checks = r.gate?.checks ?? [];
  const failed = checks.filter((check) => check.status === "fail");
  const provisional =
    r.provisional === true || (r.gate?.gate_mode ?? r.gate_mode) === "provisional";
  const tierChanges = parseTierChanges(r.tier_changes);
  const disagreementExamples = r.reviewed_disagreements.examples ?? [];
  const activeMetrics = r.active?.metrics ?? {};
  // Scalar metrics only; the gate report and the lists have their own panels.
  const metricNames = Object.keys(r.metrics).filter((name) => {
    const value = r.metrics[name];
    return typeof value === "number" || typeof value === "string" || typeof value === "boolean";
  });

  return (
    <div>
      <PageHeader
        title={`Model update ${r.version}`}
        description={`Stage ${r.stage} · ${statusText(r.status)} · created ${formatDateTime(r.created_at)}`}
        actions={
          canApprove && awaiting ? (
            <>
              <Button
                variant="danger"
                disabled={stale}
                onClick={() => {
                  decide.reset();
                  setDialog("reject");
                }}
              >
                Reject
              </Button>
              <Button
                variant="primary"
                disabled={stale}
                onClick={() => {
                  decide.reset();
                  setDialog("approve");
                }}
              >
                Approve
              </Button>
            </>
          ) : undefined
        }
      />
      {canApprove && awaiting && stale ? (
        <div className="mb-3">
          <StepUpHint what="Approving or rejecting a model update" />
        </div>
      ) : null}
      {!canApprove && awaiting ? (
        <p className="mb-3 text-slate-700">Only an admin can approve or reject a model update.</p>
      ) : null}
      {done ? (
        <div className="mb-3">
          <Notice tone="ok" title={done}>
            {null}
          </Notice>
        </div>
      ) : null}
      {provisional ? (
        <div className="mb-3">
          <Notice
            tone="warn"
            title="Provisional: measured against teacher labels, not reviewed labels"
          >
            There are not yet enough reviewed labels for this stage. The numbers below compare the
            candidate with machine-made labels and say less than a reviewed gate would.
          </Notice>
        </div>
      ) : null}

      <Panel title="Gate report" className="mb-4">
        <dl className="mb-3">
          <Fact label="Candidate">{r.version}</Fact>
          <Fact label="Active version">{r.active?.version ?? "none"}</Fact>
          <Fact label="Teacher version">{r.teacher_version ?? "—"}</Fact>
          {r.gate ? (
            <>
              <Fact label="Gate mode">{r.gate.gate_mode}</Fact>
              <Fact label="Outcome">{r.gate.outcome.replaceAll("_", " ")}</Fact>
              <Fact label="Evaluated">{formatDateTime(r.gate.evaluated_at)}</Fact>
              <Fact label="Checks failed">
                {failed.length === 0 ? "none" : failed.map((c) => c.id).join(", ")}
              </Fact>
            </>
          ) : null}
        </dl>
        {r.gate === null ? (
          <p className="text-slate-700">The promotion gate has not run for this version.</p>
        ) : (
          <table className="bb-table">
            <caption className="sr-only">Promotion gate checks</caption>
            <thead>
              <tr>
                <th scope="col">Check</th>
                <th scope="col">Result</th>
                <th scope="col">Numbers</th>
              </tr>
            </thead>
            <tbody>
              {checks.map((check) => (
                <tr key={check.id}>
                  <th scope="row">{check.id}</th>
                  <td>
                    <Badge tone={CHECK_TONES[check.status]}>{CHECK_LABELS[check.status]}</Badge>
                  </td>
                  <td>
                    {/* `detail` is free-form JSON from the evaluator; shown as stored. */}
                    <pre className="whitespace-pre-wrap break-words text-sm">
                      {jsonText(check.detail)}
                    </pre>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </Panel>

      {metricNames.length > 0 ? (
        <Panel title="Metrics" className="mb-4">
          <table className="bb-table">
            <caption className="sr-only">
              Stored metrics of the candidate and the active version
            </caption>
            <thead>
              <tr>
                <th scope="col">Metric</th>
                <th scope="col">Candidate</th>
                <th scope="col">Active</th>
              </tr>
            </thead>
            <tbody>
              {metricNames.map((name) => (
                <tr key={name}>
                  <th scope="row">{name}</th>
                  <td className="tabular-nums">{jsonText(r.metrics[name])}</td>
                  <td className="tabular-nums">{jsonText(activeMetrics[name])}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </Panel>
      ) : null}

      <Panel title={`Tier changes (${tierChanges.length})`} className="mb-4">
        <p className="mb-2 text-slate-700">
          Changes into or out of T1, T3 and T4 come first. Each link opens the entity in the review
          workspace as it is today.
        </p>
        <TierChangeList changes={tierChanges} />
        {tierChanges.length < r.tier_changes.length ? (
          <p className="mt-2 text-slate-700">
            {r.tier_changes.length - tierChanges.length} stored entries could not be read.
          </p>
        ) : null}
      </Panel>

      <Panel title={`Disagreements with reviewed labels (${r.reviewed_disagreements.count ?? 0})`}>
        {disagreementExamples.length === 0 ? (
          <p className="text-slate-700">No examples.</p>
        ) : (
          <ul className="list-disc space-y-1 pl-5">
            {disagreementExamples.map((example, i) => (
              <li key={i} className="bb-evidence whitespace-pre-wrap break-words">
                {jsonText(example)}
              </li>
            ))}
          </ul>
        )}
      </Panel>

      <ReasonDialog
        open={dialog !== null}
        title={dialog === "approve" ? `Approve ${r.version}` : `Reject ${r.version}`}
        label="Note"
        hint={
          dialog === "approve"
            ? "Optional. Approval promotes the version and re-scores affected entities."
            : "Required. Say why, so the next training run can take it into account."
        }
        required={dialog === "reject"}
        danger={dialog === "reject"}
        confirmLabel={dialog === "approve" ? "Approve and promote" : "Reject"}
        busy={decide.isPending}
        error={decide.error}
        onReload={() => {
          setDialog(null);
          reload();
        }}
        onClose={() => {
          setDialog(null);
        }}
        onConfirm={(note) => {
          decide.mutate(note.trim());
        }}
      />
    </div>
  );
}
