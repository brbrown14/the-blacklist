import { useQuery } from "@tanstack/react-query";
import { Suspense, lazy, useMemo, useState, type ReactElement } from "react";

import { fetchGraph, queryKeys } from "@/shared/api/public-queries";
import type { Graph, GraphNode } from "@/shared/api/types";
import { t, tn } from "@/shared/i18n";
import { list } from "@/shared/lib/misc";
import { BUTTON_SECONDARY_CLASS, ErrorNotice, Loading, Notice } from "@/shared/ui/basics";
import { TierBadge } from "@/shared/ui/TierBadge";
import { badgeWording, fixed } from "@/shared/wording";

import { sourceName } from "../../hooks";
import { AppLink } from "../../nav";
import {
  buildAssociationRows,
  nodeKindLabel,
  ratedAssociationSentences,
  type AssociationRow,
} from "./graph-model";

// Cytoscape is its own chunk, fetched only when the graph is opened.
const GraphCanvas = lazy(() => import("./GraphCanvas"));

function NodeCell({ node, centerId }: { node: GraphNode; centerId: string }): ReactElement {
  const rated =
    node.analysis_state === "published" && node.tier !== null && node.tier !== undefined;
  return (
    <div>
      {node.kind === "band" && node.id !== centerId ? (
        <AppLink route={{ to: "/band/$id", params: { id: node.id } }}>
          <span dir="auto">{node.name}</span>
        </AppLink>
      ) : (
        <span className="font-semibold" dir="auto">
          {node.name}
        </span>
      )}
      <span className="block text-xs text-muted">
        {node.id === centerId ? t("graph.thisBand") : nodeKindLabel(node.kind)}
      </span>
      {rated ? (
        <span className="mt-1 block">
          <TierBadge state="published" tier={node.tier} size="sm" />
        </span>
      ) : node.kind === "band" ? (
        <span className="block text-xs text-muted">
          {badgeWording(node.analysis_state === "pending" ? "pending" : "none", null).label}
        </span>
      ) : null}
    </div>
  );
}

function AssociationTable({
  rows,
  centerId,
}: {
  rows: AssociationRow[];
  centerId: string;
}): ReactElement {
  const cell = "border-b border-line px-2 py-2 align-top";
  const head = "border-b-2 border-line-strong px-2 py-1.5";
  return (
    <div className="overflow-x-auto">
      <table className="w-full border-collapse text-left text-sm">
        <caption className="mb-2 text-left font-semibold">{t("graph.tableCaption")}</caption>
        <thead>
          <tr>
            <th scope="col" className={head}>
              {t("graph.colFrom")}
            </th>
            <th scope="col" className={head}>
              {t("graph.colLink")}
            </th>
            <th scope="col" className={head}>
              {t("graph.colTo")}
            </th>
            <th scope="col" className={head}>
              {t("graph.colDetail")}
            </th>
            <th scope="col" className={head}>
              {t("graph.colYears")}
            </th>
            <th scope="col" className={head}>
              {t("graph.colSource")}
            </th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr key={row.key}>
              <td className={cell}>
                <NodeCell node={row.from} centerId={centerId} />
              </td>
              <td className={cell}>{row.kindLabel}</td>
              <td className={cell}>
                <NodeCell node={row.to} centerId={centerId} />
              </td>
              <td className={cell} dir="auto">
                {row.detail ?? t("graph.none")}
              </td>
              <td className={cell}>{row.years ?? t("graph.none")}</td>
              <td className={cell}>{row.source ? sourceName(row.source) : t("graph.none")}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function SelectedNode({
  graph,
  rows,
  nodeId,
}: {
  graph: Graph;
  rows: AssociationRow[];
  nodeId: string | null;
}): ReactElement {
  const node = nodeId === null ? undefined : list(graph.nodes).find((entry) => entry.id === nodeId);
  if (!node) {
    return <p className="text-sm text-muted">{t("graph.selectHint")}</p>;
  }
  const edges = rows.filter((row) => row.from.id === node.id || row.to.id === node.id);
  return (
    <div className="text-sm">
      <NodeCell node={node} centerId={graph.center} />
      <ul className="mt-2 list-disc pl-5">
        {edges.map((row) => (
          <li key={row.key}>
            {t("graph.edgeFact", {
              from: row.from.name,
              link: row.kindLabel,
              to: row.to.name,
            })}
            {row.detail ? ` (${row.detail})` : ""}
            {row.years ? `, ${row.years}` : ""}
          </li>
        ))}
      </ul>
    </div>
  );
}

export interface AssociationsProps {
  bandId: string;
  depth: 1 | 2;
  onDepthChange: (depth: 1 | 2) => void;
}

/**
 * Associations tab: disclaimer, the sentences for links to entities rated
 * tier 3 or 4, the table of every recorded link, and the graph on demand.
 * Persons never appear; shared members are a count without names (G-12).
 */
export function Associations({ bandId, depth, onDepthChange }: AssociationsProps): ReactElement {
  const [showGraph, setShowGraph] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);
  const query = useQuery({
    queryKey: queryKeys.graph(bandId, depth),
    queryFn: ({ signal }) => fetchGraph(bandId, depth, signal),
    staleTime: 300_000,
    refetchOnWindowFocus: false,
  });
  const graph = query.data;
  const rows = useMemo(() => (graph ? buildAssociationRows(graph) : []), [graph]);
  const sentences = useMemo(() => (graph ? ratedAssociationSentences(graph) : []), [graph]);

  return (
    <div>
      <Notice tone="neutral" role="note" className="mb-5 max-w-3xl">
        <p>{fixed.association_disclaimer}</p>
      </Notice>

      {query.isPending ? <Loading label={t("graph.loading")} /> : null}
      {query.isError ? (
        <ErrorNotice error={query.error} onRetry={() => void query.refetch()} />
      ) : null}

      {graph ? (
        <>
          {sentences.length > 0 ? (
            <section aria-labelledby="rated-links-title" className="mb-6 max-w-3xl">
              <h3 id="rated-links-title" className="mb-2 text-base font-semibold">
                {t("graph.ratedTitle")}
              </h3>
              <ul className="list-disc space-y-1 pl-6">
                {sentences.map((sentence) => (
                  <li key={sentence}>{sentence}</li>
                ))}
              </ul>
            </section>
          ) : null}

          <p id="graph-summary" className="mb-3 text-sm text-muted">
            {tn(rows.length, "graph.summaryOne", "graph.summaryOther", {
              entities: Math.max(0, list(graph.nodes).length - 1),
            })}{" "}
            {graph.truncated
              ? t("graph.truncated", {
                  nodes: graph.limits.max_nodes,
                  edges: graph.limits.max_edges,
                })
              : ""}
          </p>

          <div className="mb-4 flex flex-wrap gap-2">
            <button
              type="button"
              className={BUTTON_SECONDARY_CLASS}
              aria-pressed={depth === 2}
              onClick={() => onDepthChange(depth === 2 ? 1 : 2)}
            >
              {depth === 2 ? t("graph.depthOne") : t("graph.depthTwo")}
            </button>
            <button
              type="button"
              className={BUTTON_SECONDARY_CLASS}
              aria-expanded={showGraph}
              onClick={() => setShowGraph((value) => !value)}
            >
              {showGraph ? t("graph.hide") : t("graph.show")}
            </button>
          </div>

          {rows.length === 0 ? (
            <p>{t("graph.empty")}</p>
          ) : (
            <AssociationTable rows={rows} centerId={graph.center} />
          )}

          {showGraph && rows.length > 0 ? (
            <section aria-labelledby="graph-title" className="mt-6">
              <h3 id="graph-title" className="mb-1 text-base font-semibold">
                {t("graph.title")}
              </h3>
              <p className="mb-2 text-sm text-muted">{t("graph.legend")}</p>
              <Suspense fallback={<Loading label={t("graph.loading")} />}>
                <GraphCanvas
                  graph={graph}
                  describedById="graph-summary"
                  onSelectNode={setSelected}
                />
              </Suspense>
              <div aria-live="polite" className="mt-3 rounded-sm border border-line p-3">
                <SelectedNode graph={graph} rows={rows} nodeId={selected} />
              </div>
            </section>
          ) : null}
        </>
      ) : null}
    </div>
  );
}
