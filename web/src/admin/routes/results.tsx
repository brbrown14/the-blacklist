/**
 * Screen 15: the results map. Every current result as a dot: one lane per
 * tier (T4 on top, T1 its own lane), x = confidence. Filters live in the URL.
 * A table view carries the same information for keyboard and screen-reader
 * use; no state is conveyed by colour alone (filled/hollow, shape, outline).
 */
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useEffect, useMemo, useRef, useState, type ReactElement } from "react";

import {
  getNextUnreviewed,
  getReviewBundle,
  listResults,
  markReviewed,
  MAX_PAGE_SIZE,
} from "../api/endpoints";
import { invalidateEntity, keys } from "../api/keys";
import { tierProgress } from "../api/types";
import type { ResultRow, Tier } from "../api/types";
import { RevisitBanner } from "../components/Banners";
import { ConfirmDialog } from "../components/Dialog";
import { Disambiguation } from "../components/Evidence";
import { usePaged } from "../components/Paged";
import { ShortcutLegend } from "../components/ShortcutHelp";
import { TierBadge } from "../components/TierBadge";
import {
  Badge,
  Button,
  Checkbox,
  ErrorNotice,
  Loading,
  Notice,
  PageHeader,
  Panel,
  Progress,
  Select,
  TextInput,
} from "../components/ui";
import {
  changeCauseLabel,
  formatDateTime,
  formatProbability,
  reviewReasonLabel,
  TRAJECTORY_LABELS,
} from "../lib/format";
import { useCan } from "../lib/me";
import {
  activeFilterCount,
  applyClientFilters,
  AUTO_LOAD_PAGES,
  clamp01,
  compareReviewOrder,
  densityBins,
  describeDot,
  dotGlyph,
  groupByTier,
  jitter,
  LANE_ORDER,
  laneMode,
  markReviewedBlocker,
  nextUnreviewed,
  parseResultsSearch,
  parseTier,
  SUMMARY_ORDER,
  toResultsQuery,
  DENSITY_THRESHOLD,
  type ResultsSearch,
} from "../lib/resultsMap";
import { RESULTS_SHORTCUTS } from "../lib/shortcuts";
import { useShortcuts } from "../lib/useShortcuts";
import { tierLabel } from "../lib/wording";

const LAST_VISIT_KEY = "bb_admin_results_last_visit";
const MAP_WIDTH = 880;
const LANE_HEIGHT = 76;
const LABEL_WIDTH = 60;
const TABLE_LIMIT = 300;

function readLastVisit(): string | null {
  try {
    return window.localStorage.getItem(LAST_VISIT_KEY);
  } catch {
    return null;
  }
}

// ── the diagram ────────────────────────────────────────────────────────────

function Dot({
  row,
  cx: x,
  cy: y,
  selected,
  onSelect,
}: {
  row: ResultRow;
  cx: number;
  cy: number;
  selected: boolean;
  onSelect: (row: ResultRow) => void;
}): ReactElement {
  const glyph = dotGlyph(row);
  const r = selected ? 6 : 4;
  const common = {
    fill: glyph.filled ? "#0f172a" : "#ffffff",
    stroke: selected ? "#1d4ed8" : "#0f172a",
    strokeWidth: selected ? 3 : glyph.heavyOutline ? 2.5 : 1,
    strokeDasharray: glyph.dashed ? "2 1.5" : undefined,
  };
  return (
    <g
      className="cursor-pointer"
      onClick={() => {
        onSelect(row);
      }}
    >
      <title>{`${row.name}: T${row.tier}, confidence ${row.confidence.toFixed(2)}, ${describeDot(row)}`}</title>
      {glyph.shape === "diamond" ? (
        <path
          d={`M${x} ${y - r - 1} L${x + r + 1} ${y} L${x} ${y + r + 1} L${x - r - 1} ${y} Z`}
          {...common}
        />
      ) : (
        <circle cx={x} cy={y} r={r} {...common} />
      )}
      {glyph.heavyOutline ? <circle cx={x + r + 2} cy={y - r - 2} r={1.5} fill="#0f172a" /> : null}
      {glyph.marker !== null ? (
        <g stroke="#0f172a" strokeWidth={1} fill="none">
          <circle cx={x + r + 4} cy={y + r + 2} r={3} fill="#ffffff" />
          <path d={`M${x + r + 4} ${y + r} v2 h1.5`} />
          {glyph.marker === "crossed_clock" ? (
            <path d={`M${x + r} ${y + r - 2} l8 8`} strokeWidth={1.5} />
          ) : null}
        </g>
      ) : null}
    </g>
  );
}

function Lane({
  tier,
  rows,
  index,
  expanded,
  selectedId,
  onSelect,
}: {
  tier: Tier;
  rows: readonly ResultRow[];
  index: number;
  expanded: boolean | undefined;
  selectedId: string | null;
  onSelect: (row: ResultRow) => void;
}): ReactElement {
  const top = index * LANE_HEIGHT;
  const mode = laneMode(tier, rows.length, expanded);
  const plotWidth = MAP_WIDTH - LABEL_WIDTH - 10;
  const xOf = (confidence: number): number => LABEL_WIDTH + clamp01(confidence) * plotWidth;
  const bins = mode === "density" ? densityBins(rows) : [];
  const maxBin = bins.reduce((m, n) => Math.max(m, n), 1);
  // Never draw more dots than the density threshold, even when expanded.
  const shown = mode === "dots" ? rows.slice(0, DENSITY_THRESHOLD) : [];

  return (
    <g>
      {/* confidence bands: low < 0.40, medium < 0.70, high */}
      <rect
        x={xOf(0)}
        y={top + 2}
        width={xOf(0.4) - xOf(0)}
        height={LANE_HEIGHT - 4}
        fill="#f1f5f9"
      />
      <rect
        x={xOf(0.4)}
        y={top + 2}
        width={xOf(0.7) - xOf(0.4)}
        height={LANE_HEIGHT - 4}
        fill="#e2e8f0"
      />
      <rect
        x={xOf(0.7)}
        y={top + 2}
        width={xOf(1) - xOf(0.7)}
        height={LANE_HEIGHT - 4}
        fill="#cbd5e1"
      />
      <line x1={0} x2={MAP_WIDTH} y1={top} y2={top} stroke="#64748b" />
      <text x={4} y={top + 20} fontSize="13" fontWeight="600" fill="#0f172a">
        T{tier}
      </text>
      <text x={4} y={top + 36} fontSize="10" fill="#334155">
        {rows.length}
      </text>
      {mode === "density"
        ? bins.map((count, bin) => {
            const h = (count / maxBin) * (LANE_HEIGHT - 18);
            const x = xOf(bin * 0.05);
            return (
              <g key={bin}>
                <rect
                  x={x + 1}
                  y={top + LANE_HEIGHT - 4 - h}
                  width={plotWidth / 20 - 2}
                  height={h}
                  fill="#475569"
                />
                {count > 0 ? (
                  <text
                    x={x + plotWidth / 40}
                    y={top + LANE_HEIGHT - 7 - h}
                    fontSize="8"
                    textAnchor="middle"
                    fill="#0f172a"
                  >
                    {count}
                  </text>
                ) : null}
              </g>
            );
          })
        : shown.map((row) => (
            <Dot
              key={row.entity_id}
              row={row}
              cx={xOf(row.confidence)}
              cy={top + 10 + jitter(row.entity_id) * (LANE_HEIGHT - 20)}
              selected={row.entity_id === selectedId}
              onSelect={onSelect}
            />
          ))}
    </g>
  );
}

function Legend(): ReactElement {
  return (
    <ul className="mt-2 flex flex-wrap gap-x-4 gap-y-1 text-xs text-slate-800">
      <li>● filled: reviewed</li>
      <li>○ hollow: unreviewed</li>
      <li>heavy outline with a small mark: has review reasons</li>
      <li>◆ diamond: tier from an override</li>
      <li>dashed outline: association from an unreviewed result</li>
      <li>clock: dormant; crossed clock: disavowal contradicted</li>
      <li>shading: confidence low (&lt; 0.40), medium (&lt; 0.70), high</li>
      <li>bars: a lane shown as counts per 0.05 confidence</li>
    </ul>
  );
}

// ── side panel ─────────────────────────────────────────────────────────────

function SidePanel({
  row,
  onNext,
  nextBusy,
}: {
  row: ResultRow;
  onNext: () => void;
  nextBusy: boolean;
}): ReactElement {
  const queryClient = useQueryClient();
  const canPublish = useCan("publish");
  const [confirm, setConfirm] = useState(false);
  const bundle = useQuery({
    queryKey: keys.review(row.entity_id),
    queryFn: () => getReviewBundle(row.entity_id),
  });
  // The bundle keys its claims by claim type.
  const claims = bundle.data ? Object.values(bundle.data.claims).flat() : [];
  const decisive = claims.filter((c) => c.role === "decisive");
  const quotes = (decisive.length > 0 ? decisive : claims).slice(0, 3);
  const assessment = bundle.data?.assessment ?? null;
  const fired = (assessment?.rule_trace.rules ?? []).filter((r) => r.fired).map((r) => r.id);

  const mark = useMutation({
    mutationFn: () => {
      if (assessment === null) throw new Error("The assessment is not loaded yet.");
      return markReviewed(assessment.id, assessment.etag);
    },
    onSuccess: () => {
      setConfirm(false);
      invalidateEntity(queryClient, row.entity_id);
    },
  });

  let blocker = markReviewedBlocker(row);
  if (blocker === null && !canPublish) blocker = "Your role cannot mark results reviewed.";
  if (
    blocker === null &&
    claims.some((c) => c.role === "decisive" && c.review_status === "pending")
  ) {
    blocker = "Decisive claims are still pending. Open it in the review workspace.";
  }
  if (blocker === null && assessment !== null && assessment.status !== "published") {
    blocker = "This result has a draft in review. Open it in the review workspace.";
  }
  const needsConfirm = row.tier === 3 || row.tier === 4;

  return (
    <Panel title={row.name} className="w-96 shrink-0 self-start">
      <div className="mb-2 flex flex-wrap items-center gap-2">
        <TierBadge tier={row.tier} />
        <Badge tone={row.reviewed ? "ok" : "neutral"}>
          {row.reviewed ? "reviewed" : "unreviewed"}
        </Badge>
        {row.overridden ? <Badge tone="info">override</Badge> : null}
      </div>
      <p className="text-sm">
        {row.kind} · confidence {formatProbability(row.confidence)} · p {formatProbability(row.p)} ·{" "}
        {TRAJECTORY_LABELS[row.trajectory ?? "none"].toLowerCase()} · scored{" "}
        {formatDateTime(row.scored_at)}
      </p>
      <p className="mt-1 text-sm">Last change: {changeCauseLabel(row.last_change_cause)}</p>
      {row.review_reasons.length > 0 ? (
        <p className="mt-2 flex flex-wrap gap-1">
          {row.review_reasons.map((reason) => (
            <Badge key={reason} tone={reason === "tier_requires_review" ? "neutral" : "warn"}>
              {reviewReasonLabel(reason)}
            </Badge>
          ))}
        </p>
      ) : null}
      {row.from_unreviewed ? (
        <p className="mt-1 text-sm">An association comes from an unreviewed result.</p>
      ) : null}

      <div className="mt-3">
        {bundle.isPending ? <Loading label="Loading detail" /> : null}
        {bundle.isError ? <ErrorNotice error={bundle.error} /> : null}
        {bundle.data ? (
          <>
            <Disambiguation entity={bundle.data.entity} />
            <p className="mt-2 text-sm">
              Fired rules:{" "}
              <span className="font-mono">{fired.length > 0 ? fired.join(", ") : "none"}</span>
            </p>
            {quotes.length > 0 ? (
              <>
                <h3 className="mt-2 text-sm font-semibold">
                  {decisive.length > 0 ? "Decisive quotes" : "Top quotes"}
                </h3>
                <ul className="mt-1 space-y-2">
                  {quotes.map((claim) => (
                    <li key={claim.id}>
                      <blockquote
                        lang={claim.quote_lang}
                        dir="auto"
                        className="bb-evidence border-l-4 border-slate-500 pl-2 whitespace-pre-wrap break-words"
                      >
                        {claim.quote}
                      </blockquote>
                      {claim.translation ? (
                        <p className="pl-3 text-xs text-slate-700">
                          Machine translation: {claim.translation}
                        </p>
                      ) : null}
                    </li>
                  ))}
                </ul>
              </>
            ) : null}
          </>
        ) : null}
      </div>

      <div className="mt-3 flex flex-wrap gap-2">
        <Link
          to="/review/$entityId"
          params={{ entityId: row.entity_id }}
          className="rounded border border-blue-800 bg-blue-700 px-3 py-1.5 font-medium text-white"
        >
          Open in review workspace
        </Link>
        <Button
          disabled={blocker !== null || assessment === null}
          busy={mark.isPending}
          aria-describedby="map-mark-reason"
          onClick={() => {
            if (needsConfirm) setConfirm(true);
            else mark.mutate();
          }}
        >
          Mark reviewed
        </Button>
        <Button busy={nextBusy} onClick={onNext}>
          Next unreviewed
        </Button>
      </div>
      <p id="map-mark-reason" className="mt-1 text-xs text-slate-800">
        {blocker}
      </p>
      {mark.isError && !confirm ? (
        <div className="mt-2">
          <ErrorNotice
            error={mark.error}
            onReload={() => {
              invalidateEntity(queryClient, row.entity_id);
            }}
          />
        </div>
      ) : null}
      <ConfirmDialog
        open={confirm}
        title={`Mark this T${row.tier} result reviewed?`}
        confirmLabel="Mark reviewed"
        busy={mark.isPending}
        onClose={() => {
          setConfirm(false);
        }}
        onConfirm={() => {
          mark.mutate();
        }}
      >
        <p>
          You confirm that you looked at {row.name} and agree with “{tierLabel(row.tier)}”. This is
          recorded as a review decision and as a label.
        </p>
        {mark.isError ? (
          <div className="mt-3">
            <ErrorNotice error={mark.error} />
          </div>
        ) : null}
      </ConfirmDialog>
    </Panel>
  );
}

// ── the screen ─────────────────────────────────────────────────────────────

export function ResultsScreen({
  search,
  onSearchChange,
}: {
  search: ResultsSearch;
  onSearchChange: (next: ResultsSearch) => void;
}): ReactElement {
  const navigate = useNavigate();
  const filterRef = useRef<HTMLSelectElement | null>(null);
  const [expanded, setExpanded] = useState<Partial<Record<Tier, boolean>>>({});
  const [lastVisit] = useState<string | null>(readLastVisit);
  const [notice, setNotice] = useState<string | null>(null);

  const serverQuery = useMemo(() => toResultsQuery(search), [search]);
  const list = usePaged(keys.results(serverQuery), (cursor) =>
    listResults({ ...serverQuery, cursor }),
  );
  const { hasMore, loadingMore, loadMore } = list;

  // The map shows all current results, but the API serves 100 rows per call:
  // load up to AUTO_LOAD_PAGES pages unasked, then leave it to "Load more".
  const loadedCount = list.items.length;
  const autoLoad = loadedCount < AUTO_LOAD_PAGES * MAX_PAGE_SIZE;
  useEffect(() => {
    if (autoLoad && hasMore && !loadingMore) loadMore();
  }, [autoLoad, hasMore, loadingMore, loadMore]);

  // "Changed since last visit" compares against the previous visit's time.
  useEffect(() => {
    return () => {
      try {
        window.localStorage.setItem(LAST_VISIT_KEY, new Date().toISOString());
      } catch {
        // Without storage the filter is simply not offered next time.
      }
    };
  }, []);

  const rows = useMemo(() => applyClientFilters(list.items, search), [list.items, search]);
  const lanes = useMemo(() => groupByTier(rows), [rows]);
  // "Next unreviewed" may name a result on a page that is not loaded yet.
  const [fetched, setFetched] = useState<ResultRow | null>(null);
  const selected =
    rows.find((r) => r.entity_id === search.sel) ??
    (fetched !== null && fetched.entity_id === search.sel ? fetched : null);
  const view = search.view ?? "map";
  const tableRows = useMemo(
    () => (view === "table" ? [...rows].sort(compareReviewOrder).slice(0, TABLE_LIMIT) : []),
    [rows, view],
  );

  const select = (row: ResultRow): void => {
    onSearchChange({ ...search, sel: row.entity_id });
  };
  const setFilter = (change: Partial<ResultsSearch>): void => {
    onSearchChange(parseResultsSearch({ ...search, ...change }));
  };

  const next = useMutation({
    mutationFn: () => getNextUnreviewed(search.sel),
    onSuccess: (row) => {
      // The server's order is authoritative; fall back to the loaded rows.
      const target = row ?? nextUnreviewed(rows, search.sel ?? null);
      if (target === null) setNotice("Nothing left to review.");
      else {
        setNotice(null);
        setFetched(target);
        onSearchChange({ ...search, sel: target.entity_id });
      }
    },
    onError: () => {
      const target = nextUnreviewed(rows, search.sel ?? null);
      if (target !== null) onSearchChange({ ...search, sel: target.entity_id });
    },
  });

  useShortcuts(RESULTS_SHORTCUTS, (action) => {
    if (action === "next.unreviewed") next.mutate();
    else if (action === "open.workspace") {
      if (search.sel) void navigate({ to: "/review/$entityId", params: { entityId: search.sel } });
    } else filterRef.current?.focus();
  });

  // Per-tier counts of the whole filtered set; the API sends them with the first page only.
  const summary = tierProgress(list.first?.summary);

  return (
    <div>
      <PageHeader
        title="Results map"
        description="Every current result, reviewed and unreviewed. Pick a dot (or a table row) to see why the system rated it, then open it, mark it reviewed, or move to the next unreviewed result."
        actions={
          <>
            <Button
              aria-pressed={view === "map"}
              onClick={() => {
                onSearchChange({ ...search, view: "map" });
              }}
            >
              Map
            </Button>
            <Button
              aria-pressed={view === "table"}
              onClick={() => {
                onSearchChange({ ...search, view: "table" });
              }}
            >
              Table
            </Button>
            <Button
              variant="primary"
              busy={next.isPending}
              onClick={() => {
                next.mutate();
              }}
            >
              Next unreviewed
            </Button>
          </>
        }
      />
      <RevisitBanner />

      {/* summary strip */}
      <ul className="mb-3 flex flex-wrap gap-3" aria-label="Reviewed per tier">
        {SUMMARY_ORDER.map((tier) => {
          const row = summary.find((s) => s.tier === tier);
          return (
            <li key={tier} className="rounded border border-slate-300 bg-white px-3 py-2">
              <TierBadge tier={tier} compact />
              <div className="mt-1">
                <Progress
                  value={row?.reviewed ?? 0}
                  max={row?.total ?? 0}
                  label={`Tier ${tier} reviewed`}
                />
              </div>
            </li>
          );
        })}
      </ul>

      {/* filters */}
      <form
        aria-label="Filters"
        className="mb-3 grid grid-cols-6 items-end gap-3 rounded border border-slate-300 bg-white p-3"
        onSubmit={(event) => {
          event.preventDefault();
        }}
      >
        <label>
          <span className="mb-1 block font-medium">Tier</span>
          <Select
            ref={filterRef}
            value={search.tier === undefined ? "" : String(search.tier)}
            onChange={(event) => {
              setFilter({ tier: parseTier(event.target.value) });
            }}
          >
            <option value="">All</option>
            {LANE_ORDER.map((tier) => (
              <option key={tier} value={tier}>
                T{tier}
              </option>
            ))}
          </Select>
        </label>
        <label>
          <span className="mb-1 block font-medium">Review state</span>
          <Select
            value={search.reviewed ?? ""}
            onChange={(event) => {
              setFilter({ reviewed: event.target.value as ResultsSearch["reviewed"] });
            }}
          >
            <option value="">All</option>
            <option value="no">Unreviewed</option>
            <option value="yes">Reviewed</option>
          </Select>
        </label>
        <label>
          <span className="mb-1 block font-medium">Kind</span>
          <Select
            value={search.kind ?? ""}
            onChange={(event) => {
              setFilter({ kind: event.target.value as ResultsSearch["kind"] });
            }}
          >
            <option value="">All</option>
            {["band", "person", "label", "festival", "release", "org"].map((kind) => (
              <option key={kind} value={kind}>
                {kind}
              </option>
            ))}
          </Select>
        </label>
        <label>
          <span className="mb-1 block font-medium">Trajectory</span>
          <Select
            value={search.trajectory ?? ""}
            onChange={(event) => {
              setFilter({ trajectory: event.target.value as ResultsSearch["trajectory"] });
            }}
          >
            <option value="">All</option>
            {Object.entries(TRAJECTORY_LABELS).map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </Select>
        </label>
        <label>
          <span className="mb-1 block font-medium">Change cause</span>
          <Select
            value={search.cause ?? ""}
            onChange={(event) => {
              setFilter({ cause: event.target.value as ResultsSearch["cause"] });
            }}
          >
            <option value="">All</option>
            {[
              "new_evidence",
              "evidence_removed",
              "disavowal",
              "disavowal_contradicted",
              "review_decision",
              "association_change",
              "method_change",
              "dormancy_noted",
            ].map((cause) => (
              <option key={cause} value={cause}>
                {cause.replaceAll("_", " ")}
              </option>
            ))}
          </Select>
        </label>
        <label>
          <span className="mb-1 block font-medium">Review reason</span>
          <TextInput
            defaultValue={search.reason ?? ""}
            placeholder="e.g. dormant_ties"
            onBlur={(event) => {
              setFilter({ reason: event.target.value });
            }}
          />
        </label>
        <label>
          <span className="mb-1 block font-medium">Country (ISO)</span>
          <TextInput
            defaultValue={search.country ?? ""}
            maxLength={2}
            onBlur={(event) => {
              setFilter({ country: event.target.value });
            }}
          />
        </label>
        {/* No ruleset, scorer or model version filters: `GET /results` has no such parameters. */}
        <Checkbox
          label="Association from unreviewed"
          checked={search.unrev === true}
          onChange={(event) => {
            setFilter({ unrev: event.target.checked ? true : undefined });
          }}
        />
        <Checkbox
          label={lastVisit ? "Changed since last visit" : "Changed since last visit (first visit)"}
          disabled={lastVisit === null && search.since === undefined}
          checked={search.since !== undefined}
          onChange={(event) => {
            setFilter({ since: event.target.checked ? (lastVisit ?? undefined) : undefined });
          }}
        />
        {activeFilterCount(search) > 0 ? (
          <Button
            onClick={() => {
              onSearchChange({ view: search.view });
            }}
          >
            Clear {activeFilterCount(search)} filters
          </Button>
        ) : null}
      </form>

      {notice ? (
        <div className="mb-3">
          <Notice tone="info" title={notice}>
            {null}
          </Notice>
        </div>
      ) : null}
      {list.error !== null ? <ErrorNotice error={list.error} onRetry={list.refetch} /> : null}
      {list.isPending ? <Loading label="Loading results" /> : null}
      <p role="status" className="mb-2 text-sm text-slate-700">
        {rows.length} results shown
        {loadingMore || (hasMore && autoLoad) ? " (loading more…)" : hasMore ? " (more exist)" : ""}
        .
        {hasMore && !autoLoad && !loadingMore ? (
          <>
            {" "}
            <Button size="sm" onClick={loadMore}>
              Load {MAX_PAGE_SIZE} more
            </Button>{" "}
            or narrow the filters.
          </>
        ) : null}
      </p>

      <div className="flex items-start gap-3">
        <div className="min-w-0 flex-1 rounded border border-slate-300 bg-white p-3">
          {view === "map" ? (
            <>
              <div className="mb-2 flex flex-wrap gap-2">
                {LANE_ORDER.map((tier) => {
                  const mode = laneMode(tier, lanes[tier].length, expanded[tier]);
                  return (
                    <Button
                      key={tier}
                      size="sm"
                      aria-pressed={mode === "dots"}
                      onClick={() => {
                        setExpanded({ ...expanded, [tier]: mode !== "dots" });
                      }}
                    >
                      T{tier}: {mode === "dots" ? "dots" : "counts"}
                    </Button>
                  );
                })}
              </div>
              <svg
                width={MAP_WIDTH}
                height={LANE_ORDER.length * LANE_HEIGHT + 22}
                role="img"
                aria-label="Results by tier lane and confidence. The table view lists the same results."
              >
                {LANE_ORDER.map((tier, index) => (
                  <Lane
                    key={tier}
                    tier={tier}
                    rows={lanes[tier]}
                    index={index}
                    expanded={expanded[tier]}
                    selectedId={search.sel ?? null}
                    onSelect={select}
                  />
                ))}
                {[0, 0.4, 0.7, 1].map((tick) => (
                  <text
                    key={tick}
                    x={LABEL_WIDTH + tick * (MAP_WIDTH - LABEL_WIDTH - 10)}
                    y={LANE_ORDER.length * LANE_HEIGHT + 14}
                    fontSize="10"
                    textAnchor="middle"
                    fill="#334155"
                  >
                    {tick.toFixed(1)}
                  </text>
                ))}
              </svg>
              <p className="text-xs text-slate-700">x axis: confidence 0 → 1</p>
              <Legend />
            </>
          ) : (
            <>
              <table className="bb-table">
                <caption className="sr-only">Results in review order</caption>
                <thead>
                  <tr>
                    <th scope="col">Entity</th>
                    <th scope="col">Tier</th>
                    <th scope="col">Confidence</th>
                    <th scope="col">State</th>
                    <th scope="col">Review reasons</th>
                  </tr>
                </thead>
                <tbody>
                  {tableRows.map((row) => (
                    <tr key={row.entity_id} aria-selected={row.entity_id === search.sel}>
                      <td>
                        <button
                          type="button"
                          className="font-medium text-blue-800 underline"
                          onClick={() => {
                            select(row);
                          }}
                        >
                          {row.name}
                        </button>{" "}
                        <span className="text-xs text-slate-600">{row.kind}</span>
                      </td>
                      <td>
                        <TierBadge tier={row.tier} compact />
                      </td>
                      <td className="tabular-nums">{row.confidence.toFixed(2)}</td>
                      <td>{describeDot(row)}</td>
                      <td>{row.review_reasons.map(reviewReasonLabel).join(", ")}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {rows.length > TABLE_LIMIT ? (
                <p className="mt-2 text-xs text-slate-700">
                  Showing the first {TABLE_LIMIT} in review order. Narrow the filters to see others.
                </p>
              ) : null}
            </>
          )}
        </div>
        {selected ? (
          <SidePanel
            key={selected.entity_id}
            row={selected}
            nextBusy={next.isPending}
            onNext={() => {
              next.mutate();
            }}
          />
        ) : null}
      </div>
      <div className="mt-3">
        <ShortcutLegend bindings={RESULTS_SHORTCUTS} />
      </div>
    </div>
  );
}
