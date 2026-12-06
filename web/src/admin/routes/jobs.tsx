/**
 * Jobs: queue depth and the newest jobs of one status (dead by default).
 * Read-only: retrying or discarding a dead job is a CLI action (08 runbooks),
 * not a console button. `GET /jobs` is not paged: it returns the depth of
 * every queue and the newest jobs of the chosen status.
 */
import { useQuery } from "@tanstack/react-query";
import { useState, type ReactElement } from "react";

import { getJobs } from "../api/endpoints";
import { keys } from "../api/keys";
import type { JobState } from "../api/types";
import {
  Badge,
  EmptyState,
  ErrorNotice,
  Loading,
  Notice,
  PageHeader,
  Panel,
  Select,
  TextInput,
} from "../components/ui";
import { formatDateTime, shortId } from "../lib/format";

const JOB_STATES: readonly JobState[] = ["dead", "failed", "running", "ready", "done"];

const STATE_LABELS: Record<JobState, string> = {
  dead: "Dead (failed for good)",
  failed: "Failed (will retry)",
  running: "Running",
  ready: "Ready",
  done: "Done",
};

/** Seconds as a short age ("42 s", "12 min", "5 h", "3 d"). */
function formatSeconds(seconds: number): string {
  if (seconds < 60) return `${Math.round(seconds)} s`;
  if (seconds < 3600) return `${Math.round(seconds / 60)} min`;
  if (seconds < 86_400) return `${Math.round(seconds / 3600)} h`;
  return `${Math.round(seconds / 86_400)} d`;
}

export function JobsScreen(): ReactElement {
  const [status, setStatus] = useState<JobState>("dead");
  const [kind, setKind] = useState<string | null>(null);
  const overview = useQuery({
    queryKey: keys.jobs(status, kind),
    queryFn: () => getJobs(status, kind ?? undefined),
    refetchInterval: 30_000,
  });
  const queues = overview.data?.queues ?? [];
  const jobs = overview.data?.jobs ?? [];

  return (
    <div>
      <PageHeader
        title="Jobs"
        description="How much background work is waiting, and jobs that failed for good."
      />
      <div className="mb-3">
        {/* The API sends no runbook link; the runbook is named in words. */}
        <Notice tone="info" title="Read-only">
          Retrying or discarding a dead job is done from the command line by an operator (see the
          dead-letter runbook). This page only shows the state.
        </Notice>
      </div>
      {overview.isPending ? <Loading /> : null}
      {overview.isError ? (
        <div className="mb-3">
          <ErrorNotice
            error={overview.error}
            onRetry={() => {
              void overview.refetch();
            }}
          />
        </div>
      ) : null}
      <Panel title="Queues" className="mb-4">
        {queues.length === 0 ? <p className="text-slate-700">No queue data.</p> : null}
        {queues.length > 0 ? (
          <table className="bb-table">
            <caption className="sr-only">Queue depth</caption>
            <thead>
              <tr>
                <th scope="col">Queue</th>
                <th scope="col">Ready (due now)</th>
                <th scope="col">Scheduled for later</th>
                <th scope="col">Running</th>
                <th scope="col">Dead</th>
                <th scope="col">Oldest waiting</th>
              </tr>
            </thead>
            <tbody>
              {queues.map((queue) => (
                <tr key={queue.queue}>
                  <th scope="row">{queue.queue}</th>
                  <td className="tabular-nums">{queue.ready}</td>
                  <td className="tabular-nums">{queue.scheduled}</td>
                  <td className="tabular-nums">{queue.running}</td>
                  <td className="tabular-nums">
                    {queue.dead} {queue.dead > 0 ? <Badge tone="danger">dead jobs</Badge> : null}
                  </td>
                  <td>{queue.ready > 0 ? formatSeconds(queue.oldest_ready_secs) : "—"}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : null}
      </Panel>
      <Panel title="Jobs by status">
        <form
          aria-label="Filters"
          className="mb-3 flex flex-wrap items-end gap-3"
          onSubmit={(event) => {
            event.preventDefault();
          }}
        >
          <label>
            <span className="mb-1 block font-medium">Status</span>
            <Select
              value={status}
              onChange={(event) => {
                setStatus(event.target.value as JobState);
              }}
            >
              {JOB_STATES.map((state) => (
                <option key={state} value={state}>
                  {STATE_LABELS[state]}
                </option>
              ))}
            </Select>
          </label>
          <label>
            <span className="mb-1 block font-medium">Kind (exact)</span>
            <TextInput
              defaultValue={kind ?? ""}
              onBlur={(event) => {
                const value = event.target.value.trim();
                setKind(value.length > 0 ? value : null);
              }}
            />
          </label>
        </form>
        {overview.isSuccess && jobs.length === 0 ? (
          <EmptyState>No {status} jobs.</EmptyState>
        ) : null}
        {jobs.length > 0 ? (
          <>
            <table className="bb-table">
              <caption className="sr-only">Newest {status} jobs</caption>
              <thead>
                <tr>
                  <th scope="col">Job</th>
                  <th scope="col">Queue and kind</th>
                  <th scope="col">Attempts</th>
                  <th scope="col">Created</th>
                  <th scope="col">Run at</th>
                  <th scope="col">Finished</th>
                  <th scope="col">Last error</th>
                </tr>
              </thead>
              <tbody>
                {jobs.map((job) => (
                  <tr key={job.id}>
                    <td className="font-mono text-xs" title={job.dedup_key ?? job.id}>
                      {shortId(job.id)}
                    </td>
                    <td>
                      {job.queue} · {job.kind}
                    </td>
                    <td className="tabular-nums">
                      {job.attempts} / {job.max_attempts}
                    </td>
                    <td>{formatDateTime(job.created_at)}</td>
                    <td>{formatDateTime(job.run_at)}</td>
                    <td>{job.finished_at !== null ? formatDateTime(job.finished_at) : "—"}</td>
                    <td className="bb-evidence max-w-xl font-mono text-xs whitespace-pre-wrap break-words">
                      {job.last_error ?? "—"}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            <p className="mt-2 text-xs text-slate-700">
              The newest jobs with this status; the list is not paged.
            </p>
          </>
        ) : null}
      </Panel>
    </div>
  );
}
