/**
 * Screen 14: the audit log. Read-only list with filters in the URL, hash-chain
 * verification and JSON Lines export (admin; the export is itself audited).
 */
import { useMutation } from "@tanstack/react-query";
import { useState, type ReactElement } from "react";

import { listAudit, verifyAudit } from "../api/endpoints";
import { keys } from "../api/keys";
import { auditExportUrl } from "../api/urls";
import { PagedBody, usePaged } from "../components/Paged";
import { Button, ErrorNotice, Notice, PageHeader, TextInput } from "../components/ui";
import { formatDateTime, shortId } from "../lib/format";
import { useCan } from "../lib/me";
import type { AuditSearch } from "../lib/search";

const FILTERS: readonly { key: keyof AuditSearch; label: string; type: "text" | "date" }[] = [
  { key: "actor", label: "Actor (exact, e.g. staff:<id>)", type: "text" },
  { key: "action", label: "Action (or area)", type: "text" },
  { key: "target_type", label: "Target type", type: "text" },
  { key: "target_id", label: "Target ID", type: "text" },
  { key: "entity_id", label: "Entity ID", type: "text" },
  { key: "from", label: "From", type: "date" },
  { key: "to", label: "To", type: "date" },
];

export function AuditScreen({
  search,
  onSearchChange,
}: {
  search: AuditSearch;
  onSearchChange: (next: AuditSearch) => void;
}): ReactElement {
  // `GET /audit/verify` and `GET /audit/export` both ask for `export_audit` (admin).
  const canExport = useCan("export_audit");
  const canVerify = canExport;
  const list = usePaged(keys.audit(search), (cursor) => listAudit({ ...search, cursor }));
  const verify = useMutation({ mutationFn: verifyAudit });
  const [open, setOpen] = useState<number | null>(null);

  return (
    <div>
      <PageHeader
        title="Audit log"
        description="Every action by staff and by the system, in order. Rows are chained by hash and cannot be edited from the console."
        actions={
          <>
            {canVerify ? (
              <Button
                busy={verify.isPending}
                onClick={() => {
                  verify.mutate();
                }}
              >
                Verify chain
              </Button>
            ) : null}
            {canExport ? (
              <a
                className="rounded border border-slate-500 bg-white px-3 py-1.5 text-sm font-medium"
                href={auditExportUrl(search.from ?? null, search.to ?? null)}
                download
              >
                Export (JSON Lines)
              </a>
            ) : null}
          </>
        }
      />
      {verify.isSuccess ? (
        <div className="mb-3">
          {verify.data.ok ? (
            <Notice tone="ok" title="The chain is intact">
              {verify.data.checked} rows checked (the newest rows, after ID {verify.data.from_id}
              {verify.data.last_id !== null ? ` up to ${verify.data.last_id}` : ""}). The check is
              itself recorded in the log.
            </Notice>
          ) : (
            <Notice tone="danger" title="The chain is broken">
              {verify.data.checked} rows checked (after ID {verify.data.from_id}). The first row
              that does not match is {verify.data.first_bad_id ?? "unknown"}. Follow the incident
              runbook; do not continue reviewing until this is understood.
            </Notice>
          )}
        </div>
      ) : null}
      {verify.isError ? (
        <div className="mb-3">
          <ErrorNotice error={verify.error} />
        </div>
      ) : null}

      <form
        aria-label="Filters"
        className="mb-3 flex flex-wrap items-end gap-3"
        onSubmit={(event) => {
          event.preventDefault();
        }}
      >
        {FILTERS.map((filter) => (
          <label key={filter.key}>
            <span className="mb-1 block font-medium">{filter.label}</span>
            <TextInput
              key={search[filter.key] ?? ""}
              type={filter.type}
              defaultValue={search[filter.key] ?? ""}
              onBlur={(event) => {
                const value = event.target.value.trim();
                if (value === (search[filter.key] ?? "")) return;
                const next: AuditSearch = { ...search };
                if (value.length > 0) next[filter.key] = value;
                else delete next[filter.key];
                onSearchChange(next);
              }}
            />
          </label>
        ))}
        {Object.keys(search).length > 0 ? (
          <Button
            onClick={() => {
              onSearchChange({});
            }}
          >
            Clear filters
          </Button>
        ) : null}
      </form>
      {canExport ? (
        <p className="mb-3 text-xs text-slate-700">
          The export covers the From–To dates above (all rows when both are empty) and is itself
          recorded in the log.
        </p>
      ) : (
        <p className="mb-3 text-xs text-slate-700">
          You see your own actions, unless you filter by an entity ID or a target ID.
        </p>
      )}

      <PagedBody list={list} empty="No audit rows match.">
        <table className="bb-table bg-white">
          <caption className="sr-only">Audit rows, newest first</caption>
          <thead>
            <tr>
              <th scope="col">ID</th>
              <th scope="col">Time</th>
              <th scope="col">Actor</th>
              <th scope="col">Action</th>
              <th scope="col">Target</th>
              <th scope="col">Hash</th>
              <th scope="col">Details</th>
            </tr>
          </thead>
          <tbody>
            {list.items.map((row) => (
              <tr key={row.id}>
                <td className="tabular-nums">{row.id}</td>
                <td>{formatDateTime(row.at)}</td>
                {/* `staff:<id>`, `system:<component>` or `public`; the API sends no name. */}
                <td className="font-mono text-xs break-all">{row.actor}</td>
                <td className="font-mono text-xs">{row.action}</td>
                <td className="font-mono text-xs break-all">
                  {row.target_type ?? "—"}
                  {row.target_id ? ` ${row.target_id}` : ""}
                </td>
                <td className="font-mono text-xs" title={row.hash}>
                  {shortId(row.hash, 12)}
                </td>
                <td>
                  <Button
                    size="sm"
                    aria-expanded={open === row.id}
                    onClick={() => {
                      setOpen(open === row.id ? null : row.id);
                    }}
                  >
                    {open === row.id ? "Hide" : "Show"}
                  </Button>
                  {open === row.id ? (
                    <div className="mt-1">
                      <pre className="bb-evidence max-w-xl overflow-x-auto whitespace-pre-wrap break-words text-xs">
                        {JSON.stringify(row.payload, null, 2)}
                      </pre>
                      <p className="font-mono text-xs break-all text-slate-700">hash {row.hash}</p>
                    </div>
                  ) : null}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </PagedBody>
    </div>
  );
}
