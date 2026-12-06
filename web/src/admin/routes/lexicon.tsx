/**
 * Screen 11: the lexicon. Reviewers propose terms (created inactive); an
 * admin edits, activates and publishes. A dry run shows, for one term, how
 * many stored chunks it would match, with samples.
 */
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useState, type ReactElement } from "react";

import {
  createLexiconTerm,
  dryRunLexiconTerm,
  listLexicon,
  patchLexiconTerm,
  publishLexicon,
  type LexiconQuery,
} from "../api/endpoints";
import { keys } from "../api/keys";
import { staffLabel } from "../api/types";
import type { LexiconDryRun, LexiconTerm, LexiconTermCreate } from "../api/types";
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
  Panel,
  Select,
  TextArea,
  TextInput,
} from "../components/ui";
import { useCan } from "../lib/me";

/** The server refuses a dry run for a term shorter than this. */
const DRY_RUN_MIN_CHARS = 2;

interface TermForm {
  term: string;
  lang: string;
  category: string;
  weight: number;
  ambiguous: boolean;
  is_prefix: boolean;
  notes: string;
}

const EMPTY: TermForm = {
  term: "",
  lang: "und",
  category: "",
  weight: 1,
  ambiguous: false,
  is_prefix: false,
  notes: "",
};

function termError(input: TermForm): string | null {
  if (input.term.trim().length === 0) return "Enter the term.";
  if (!/^[a-z]{2,3}(-[a-z0-9]{2,8})*$/i.test(input.lang.trim())) {
    return "Language is a language tag such as de or sr-Latn, or und.";
  }
  if (input.category.trim().length === 0) return "Choose a category.";
  if (!Number.isFinite(input.weight) || input.weight < 0 || input.weight > 1) {
    return "Weight is a number from 0 to 1.";
  }
  return null;
}

/** Result of `POST /lexicon/dry-run` for one term. */
function DryRunReport({ term, report }: { term: string; report: LexiconDryRun }): ReactElement {
  const capped = report.chunks >= report.capped_at;
  return (
    <div>
      <p>
        <span className="font-semibold">{term}</span> matches {capped ? "at least " : ""}
        {report.chunks} stored chunks{capped ? ` (counting stops at ${report.capped_at})` : ""}.
      </p>
      {report.samples.length > 0 ? (
        <ul className="mt-1 list-disc space-y-1 pl-5 text-sm">
          {report.samples.map((sample) => (
            // The match is marked `[[…]]` by the server; shown as plain text.
            <li key={sample.chunk_id} className="bb-evidence whitespace-pre-wrap break-words">
              {sample.context}
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

function TermDialog({
  term,
  proposal,
  categories,
  onClose,
  onSaved,
}: {
  /** Null to add a term. */
  term: LexiconTerm | null;
  /** True when the user can only propose (the term is created inactive). */
  proposal: boolean;
  /** The categories the server accepts (first page of the list). */
  categories: readonly string[];
  onClose: () => void;
  onSaved: (message: string) => void;
}): ReactElement {
  const [form, setForm] = useState<TermForm>(
    term
      ? {
          term: term.term,
          lang: term.lang,
          category: term.category,
          weight: term.weight,
          ambiguous: term.ambiguous,
          is_prefix: term.is_prefix,
          notes: term.notes ?? "",
        }
      : EMPTY,
  );
  const [touched, setTouched] = useState(false);
  const error = termError(form);
  const save = useMutation({
    mutationFn: () => {
      const notes = form.notes.trim();
      const body: LexiconTermCreate = {
        term: form.term.trim(),
        lang: form.lang.trim(),
        category: form.category.trim(),
        weight: form.weight,
        ambiguous: form.ambiguous,
        is_prefix: form.is_prefix,
        ...(notes.length > 0 ? { notes } : {}),
      };
      return term ? patchLexiconTerm(term.id, term.etag, body) : createLexiconTerm(body);
    },
    onSuccess: () => {
      onSaved(
        term
          ? "Term saved. It takes effect when the lexicon is published."
          : proposal
            ? "Term proposed. An admin decides whether to activate it."
            : "Term added. It takes effect when the lexicon is published.",
      );
    },
  });
  const dryRun = useMutation({ mutationFn: (text: string) => dryRunLexiconTerm(text) });
  const trimmed = form.term.trim();
  const categoryOptions =
    form.category.length > 0 && !categories.includes(form.category)
      ? [form.category, ...categories]
      : categories;

  return (
    <Dialog
      open
      onClose={onClose}
      title={term ? `Edit “${term.term}”` : proposal ? "Propose a term" : "Add a term"}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            busy={dryRun.isPending}
            disabled={trimmed.length < DRY_RUN_MIN_CHARS}
            onClick={() => {
              dryRun.mutate(trimmed);
            }}
          >
            Dry run
          </Button>
          <Button
            variant="primary"
            busy={save.isPending}
            onClick={() => {
              setTouched(true);
              if (error === null) save.mutate();
            }}
          >
            {term ? "Save" : proposal ? "Propose" : "Add"}
          </Button>
        </>
      }
    >
      <Field label="Term" error={touched ? error : null}>
        {({ id, describedBy, invalid }) => (
          <TextInput
            id={id}
            value={form.term}
            aria-describedby={describedBy}
            aria-invalid={invalid || undefined}
            onChange={(event) => {
              setForm({ ...form, term: event.target.value });
            }}
          />
        )}
      </Field>
      <div className="grid grid-cols-3 gap-3">
        <Field label="Language (or und)">
          {({ id }) => (
            <TextInput
              id={id}
              value={form.lang}
              maxLength={35}
              onChange={(event) => {
                setForm({ ...form, lang: event.target.value });
              }}
            />
          )}
        </Field>
        <Field label="Category">
          {({ id }) =>
            categoryOptions.length > 0 ? (
              <Select
                id={id}
                value={form.category}
                onChange={(event) => {
                  setForm({ ...form, category: event.target.value });
                }}
              >
                <option value="">Choose…</option>
                {categoryOptions.map((category) => (
                  <option key={category} value={category}>
                    {category}
                  </option>
                ))}
              </Select>
            ) : (
              <TextInput
                id={id}
                value={form.category}
                onChange={(event) => {
                  setForm({ ...form, category: event.target.value });
                }}
              />
            )
          }
        </Field>
        <Field label="Weight (0–1)">
          {({ id }) => (
            <TextInput
              id={id}
              type="number"
              min={0}
              max={1}
              step={0.05}
              value={Number.isFinite(form.weight) ? form.weight : ""}
              onChange={(event) => {
                setForm({ ...form, weight: event.target.valueAsNumber });
              }}
            />
          )}
        </Field>
      </div>
      <Checkbox
        label="Ambiguous: also has an innocent meaning, so it never counts alone"
        checked={form.ambiguous}
        onChange={(event) => {
          setForm({ ...form, ambiguous: event.target.checked });
        }}
      />
      <Checkbox
        label="Prefix: also matches longer words that begin with the term"
        checked={form.is_prefix}
        onChange={(event) => {
          setForm({ ...form, is_prefix: event.target.checked });
        }}
      />
      <Field label="Notes" className="mt-3">
        {({ id }) => (
          <TextArea
            id={id}
            rows={3}
            value={form.notes}
            onChange={(event) => {
              setForm({ ...form, notes: event.target.value });
            }}
          />
        )}
      </Field>
      {dryRun.isSuccess ? (
        <div className="mt-3 rounded border border-slate-300 p-2">
          <DryRunReport term={dryRun.variables} report={dryRun.data} />
        </div>
      ) : null}
      {dryRun.isError ? <ErrorNotice error={dryRun.error} /> : null}
      {save.isError ? <ErrorNotice error={save.error} onReload={onClose} /> : null}
    </Dialog>
  );
}

export function LexiconScreen(): ReactElement {
  const queryClient = useQueryClient();
  const canEdit = useCan("edit_lexicon");
  const canPropose = useCan("propose_lexicon");
  const [filters, setFilters] = useState<LexiconQuery>({});
  const list = usePaged(keys.lexicon(filters), (cursor) => listLexicon({ ...filters, cursor }));
  const [editing, setEditing] = useState<LexiconTerm | "new" | null>(null);
  const [confirmPublish, setConfirmPublish] = useState(false);
  const [done, setDone] = useState<string | null>(null);

  const refresh = (): void => {
    void queryClient.invalidateQueries({ queryKey: keys.lexiconAll });
  };
  const toggle = useMutation({
    mutationFn: (term: LexiconTerm) =>
      patchLexiconTerm(term.id, term.etag, { active: !term.active }),
    onSuccess: refresh,
  });
  // The API has no dry run of a whole publish: `POST /lexicon/dry-run` takes one term.
  const dryRun = useMutation({ mutationFn: (term: string) => dryRunLexiconTerm(term) });
  const publish = useMutation({
    mutationFn: () => publishLexicon(),
    onSuccess: (result) => {
      setConfirmPublish(false);
      setDone(
        `Lexicon version ${result.version} published with ${result.terms} changed terms.${result.job_id ? ` Re-matching job ${result.job_id} queued.` : ""}`,
      );
      refresh();
    },
  });

  // List-level fields are on the first page only.
  const version = list.first?.published_version;
  const drafts = list.first?.drafts ?? 0;
  const categories = list.first?.categories ?? [];
  const showActions = canEdit || canPropose;

  return (
    <div>
      <PageHeader
        title="Lexicon"
        description={`Terms the first analysis stage looks for.${version !== undefined ? ` Published version ${version}; ${drafts} unpublished changes.` : ""}`}
        actions={
          <>
            {canEdit || canPropose ? (
              <Button
                onClick={() => {
                  setDone(null);
                  setEditing("new");
                }}
              >
                {canEdit ? "Add term" : "Propose term"}
              </Button>
            ) : null}
            {canEdit ? (
              <Button
                variant="primary"
                disabled={drafts === 0}
                onClick={() => {
                  setDone(null);
                  publish.reset();
                  setConfirmPublish(true);
                }}
              >
                Publish
              </Button>
            ) : null}
          </>
        }
      />
      {done ? (
        <div className="mb-3">
          <Notice tone="ok" title={done}>
            {null}
          </Notice>
        </div>
      ) : null}
      {dryRun.isError ? (
        <div className="mb-3">
          <ErrorNotice error={dryRun.error} />
        </div>
      ) : null}
      {toggle.isError ? (
        <div className="mb-3">
          <ErrorNotice error={toggle.error} onReload={refresh} />
        </div>
      ) : null}
      {dryRun.isSuccess ? (
        <Panel
          title="Dry run: what this term matches in stored text"
          className="mb-4"
          actions={
            <Button
              onClick={() => {
                dryRun.reset();
              }}
            >
              Close
            </Button>
          }
        >
          <DryRunReport term={dryRun.variables} report={dryRun.data} />
        </Panel>
      ) : null}

      <form
        aria-label="Filters"
        className="mb-3 flex flex-wrap items-end gap-3"
        onSubmit={(event) => {
          event.preventDefault();
        }}
      >
        <label>
          <span className="mb-1 block font-medium">Language</span>
          <TextInput
            maxLength={35}
            defaultValue={filters.lang ?? ""}
            onBlur={(event) => {
              const lang = event.target.value.trim();
              setFilters({ ...filters, lang: lang.length > 0 ? lang : undefined });
            }}
          />
        </label>
        <label>
          <span className="mb-1 block font-medium">Category</span>
          {categories.length > 0 ? (
            <Select
              value={filters.category ?? ""}
              onChange={(event) => {
                const category = event.target.value;
                setFilters({ ...filters, category: category.length > 0 ? category : undefined });
              }}
            >
              <option value="">All</option>
              {categories.map((category) => (
                <option key={category} value={category}>
                  {category}
                </option>
              ))}
            </Select>
          ) : (
            <TextInput
              defaultValue={filters.category ?? ""}
              onBlur={(event) => {
                const category = event.target.value.trim();
                setFilters({ ...filters, category: category.length > 0 ? category : undefined });
              }}
            />
          )}
        </label>
        <label>
          <span className="mb-1 block font-medium">State</span>
          <Select
            value={filters.active === undefined ? "" : filters.active ? "yes" : "no"}
            onChange={(event) => {
              const v = event.target.value;
              setFilters({ ...filters, active: v === "" ? undefined : v === "yes" });
            }}
          >
            <option value="">All</option>
            <option value="yes">Active</option>
            <option value="no">Inactive or proposed</option>
          </Select>
        </label>
      </form>

      <PagedBody list={list} empty="No terms match.">
        <table className="bb-table bg-white">
          <caption className="sr-only">Lexicon terms</caption>
          <thead>
            <tr>
              <th scope="col">Term</th>
              <th scope="col">Language</th>
              <th scope="col">Category</th>
              <th scope="col">Weight</th>
              <th scope="col">Ambiguous</th>
              <th scope="col">State</th>
              <th scope="col">Last editor</th>
              {showActions ? <th scope="col">Actions</th> : null}
            </tr>
          </thead>
          <tbody>
            {list.items.map((term) => (
              <tr key={term.id}>
                <td>
                  <span lang={term.lang === "und" ? undefined : term.lang} className="font-medium">
                    {term.term}
                    {term.is_prefix ? "…" : ""}
                  </span>{" "}
                  {term.is_prefix ? <Badge tone="neutral">prefix</Badge> : null}
                  {term.notes ? <div className="text-xs text-slate-700">{term.notes}</div> : null}
                </td>
                <td>{term.lang}</td>
                <td>{term.category}</td>
                <td className="tabular-nums">{term.weight.toFixed(2)}</td>
                <td>{term.ambiguous ? "yes" : "no"}</td>
                <td>
                  <Badge tone={term.active ? "ok" : "neutral"}>
                    {term.active ? "active" : "inactive"}
                  </Badge>{" "}
                  {term.proposal ? (
                    <Badge tone="info">
                      proposed{term.proposed_by ? ` by ${staffLabel(term.proposed_by)}` : ""}
                    </Badge>
                  ) : null}{" "}
                  {term.draft && !term.proposal ? (
                    <Badge tone="warn">unpublished change</Badge>
                  ) : null}
                </td>
                {/* The API has no per-term chunk-hit count; the dry run counts on demand. */}
                <td>{term.updated_by_name ?? staffLabel(term.updated_by)}</td>
                {showActions ? (
                  <td>
                    <div className="flex gap-2">
                      {canEdit ? (
                        <>
                          <Button
                            size="sm"
                            onClick={() => {
                              setDone(null);
                              setEditing(term);
                            }}
                          >
                            Edit
                          </Button>
                          <Button
                            size="sm"
                            busy={toggle.isPending && toggle.variables.id === term.id}
                            onClick={() => {
                              toggle.mutate(term);
                            }}
                          >
                            {term.active ? "Deactivate" : "Activate"}
                          </Button>
                        </>
                      ) : null}
                      <Button
                        size="sm"
                        busy={dryRun.isPending && dryRun.variables === term.term}
                        disabled={term.term.length < DRY_RUN_MIN_CHARS}
                        onClick={() => {
                          dryRun.mutate(term.term);
                        }}
                      >
                        Dry run
                      </Button>
                    </div>
                  </td>
                ) : null}
              </tr>
            ))}
          </tbody>
        </table>
      </PagedBody>

      {editing !== null ? (
        <TermDialog
          key={editing === "new" ? "new" : editing.id}
          term={editing === "new" ? null : editing}
          proposal={!canEdit}
          categories={categories}
          onClose={() => {
            setEditing(null);
            refresh();
          }}
          onSaved={(message) => {
            setEditing(null);
            setDone(message);
            refresh();
          }}
        />
      ) : null}
      <ConfirmDialog
        open={confirmPublish}
        title="Publish the lexicon?"
        confirmLabel="Publish"
        busy={publish.isPending}
        onClose={() => {
          setConfirmPublish(false);
        }}
        onConfirm={() => {
          publish.mutate();
        }}
      >
        <p>
          {drafts} unpublished changes become live and stored text is matched again. This creates a
          new lexicon version and is recorded in the audit log.
        </p>
        {publish.isError ? (
          <div className="mt-3">
            <ErrorNotice error={publish.error} onReload={refresh} />
          </div>
        ) : null}
      </ConfirmDialog>
    </div>
  );
}
