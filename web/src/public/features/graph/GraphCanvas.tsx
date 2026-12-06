/**
 * The Cytoscape canvas. This module (and Cytoscape, ~400 kB) is loaded only
 * when the visitor asks for the graph. The canvas is a visual extra and is
 * hidden from assistive technology; the table beside it carries the same
 * information. Static graph: pan, zoom and select only.
 *
 * All Cytoscape API use is in this file.
 */
import type cytoscape from "cytoscape";
import { useEffect, useRef, useState, type ReactElement } from "react";

import type { Graph } from "@/shared/api/types";
import { t } from "@/shared/i18n";
import { list } from "@/shared/lib/misc";
import { isKnownTier, tierLabel } from "@/shared/wording";

export interface GraphCanvasProps {
  graph: Graph;
  describedById: string;
  onSelectNode: (nodeId: string | null) => void;
}

function cssVar(name: string, fallback: string): string {
  const value = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return value.length > 0 ? value : fallback;
}

function buildElements(graph: Graph): cytoscape.ElementDefinition[] {
  const elements: cytoscape.ElementDefinition[] = [];
  const ids = new Set<string>();
  for (const node of list(graph.nodes)) {
    ids.add(node.id);
    const rated = node.analysis_state === "published" && isKnownTier(node.tier);
    // The tier is written into the label: the ring colour is never the only signal.
    const label =
      rated && isKnownTier(node.tier) ? `${node.name}\n${tierLabel(node.tier)}` : node.name;
    elements.push({
      group: "nodes",
      data: {
        id: node.id,
        label,
        kind: node.kind,
        hop: node.hop,
        tier: rated && isKnownTier(node.tier) ? node.tier : -1,
      },
    });
  }
  list(graph.edges).forEach((edge, index) => {
    if (!ids.has(edge.src) || !ids.has(edge.dst)) return;
    elements.push({
      group: "edges",
      data: { id: `edge-${index}`, source: edge.src, target: edge.dst, kind: edge.kind },
    });
  });
  return elements;
}

function buildStyle(): unknown[] {
  const ink = cssVar("--bb-ink", "#1c1b19");
  const panel = cssVar("--bb-panel", "#ffffff");
  const line = cssVar("--bb-line-strong", "#8d8a83");
  const focus = cssVar("--bb-focus", "#0b57d0");
  const ring = (tier: number, fallback: string): Record<string, unknown> => ({
    selector: `node[tier = ${tier}]`,
    style: { "border-color": cssVar(`--bb-tier${tier}-line`, fallback), "border-width": 6 },
  });
  return [
    {
      selector: "node",
      style: {
        "background-color": panel,
        "border-color": line,
        "border-width": 2,
        shape: "ellipse",
        width: 28,
        height: 28,
        label: "data(label)",
        color: ink,
        "font-size": 11,
        "text-wrap": "wrap",
        "text-max-width": 130,
        "text-valign": "bottom",
        "text-margin-y": 4,
      },
    },
    { selector: 'node[kind = "label"]', style: { shape: "round-rectangle" } },
    { selector: 'node[kind = "festival"]', style: { shape: "diamond" } },
    { selector: 'node[kind = "org"]', style: { shape: "hexagon" } },
    { selector: "node[hop = 0]", style: { width: 40, height: 40, "font-weight": "bold" } },
    ring(0, "#77756e"),
    ring(1, "#3d6694"),
    ring(2, "#8a7320"),
    ring(3, "#9a561f"),
    ring(4, "#8a2b2b"),
    { selector: "node:selected", style: { "overlay-color": focus, "overlay-opacity": 0.25 } },
    {
      selector: "edge",
      style: { width: 1.5, "line-color": line, "curve-style": "bezier", "line-style": "solid" },
    },
    { selector: 'edge[kind = "split_with"]', style: { "line-style": "dotted" } },
    { selector: 'edge[kind = "played_at"]', style: { "line-style": "dashed" } },
    { selector: 'edge[kind = "shared_members"]', style: { width: 3.5 } },
    { selector: 'edge[kind = "collab"]', style: { "line-style": "dashed", width: 3 } },
  ];
}

export default function GraphCanvas({
  graph,
  describedById,
  onSelectNode,
}: GraphCanvasProps): ReactElement {
  const containerRef = useRef<HTMLDivElement>(null);
  const onSelectRef = useRef(onSelectNode);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    onSelectRef.current = onSelectNode;
  }, [onSelectNode]);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    let cancelled = false;
    let instance: cytoscape.Core | null = null;

    void import("cytoscape")
      .then((module) => {
        if (cancelled) return;
        // UNVERIFIED: style and layout objects are passed through casts; the
        // property names follow the Cytoscape.js 3 documentation.
        const options = {
          container,
          elements: buildElements(graph),
          style: buildStyle(),
          layout: {
            name: "concentric",
            concentric: (node: { data: (key: string) => unknown }) => 2 - Number(node.data("hop")),
            levelWidth: () => 1,
            minNodeSpacing: 40,
            animate: false,
            padding: 24,
          },
          autoungrabify: true,
          boxSelectionEnabled: false,
          selectionType: "single",
          minZoom: 0.3,
          maxZoom: 3,
        } as unknown as cytoscape.CytoscapeOptions;
        const cy = module.default(options);
        instance = cy;
        cy.on("tap", "node", (event) => {
          onSelectRef.current(String(event.target.id()));
        });
        cy.on("tap", (event) => {
          if (event.target === cy) onSelectRef.current(null);
        });
      })
      .catch(() => {
        if (!cancelled) setFailed(true);
      });

    return () => {
      cancelled = true;
      instance?.destroy();
    };
  }, [graph]);

  if (failed) {
    return <p className="text-sm text-muted">{t("graph.loadFailed")}</p>;
  }
  return (
    <div
      ref={containerRef}
      aria-hidden="true"
      data-described-by={describedById}
      className="h-[28rem] w-full rounded-sm border border-line bg-panel"
    />
  );
}
