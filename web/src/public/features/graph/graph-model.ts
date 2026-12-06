/**
 * Pure view-model for the association graph: the rows of the accessible
 * table (same information as the canvas) and the contract sentences for
 * links to entities with a published tier of 3 or more (pages.md, "How
 * associations are worded"). Links to unrated or lower-rated entities are
 * plain facts without rating text.
 */
import type { Graph, GraphEdge, GraphNode } from "@/shared/api/types";
import { t, tn, type MessageKey } from "@/shared/i18n";
import { humanise, list } from "@/shared/lib/misc";
import { associationSentence, isKnownTier, tierLabel } from "@/shared/wording";

/** Kinds where the two ends are interchangeable. */
const SYMMETRIC_KINDS = ["split_with", "shared_members", "collab"];

/** Minimum published tier for a link to count as association evidence. */
export const ASSOCIATION_EVIDENCE_MIN_TIER = 3;

const KIND_KEYS: Record<string, MessageKey> = {
  released_on: "graph.kind.released_on",
  split_with: "graph.kind.split_with",
  played_at: "graph.kind.played_at",
  shared_members: "graph.kind.shared_members",
  collab: "graph.kind.collab",
  member_of_org: "graph.kind.member_of_org",
  sublabel_of: "graph.kind.sublabel_of",
};

const NODE_KIND_KEYS: Record<string, MessageKey> = {
  band: "graph.node.band",
  label: "graph.node.label",
  festival: "graph.node.festival",
  org: "graph.node.org",
};

export function edgeKindLabel(kind: string): string {
  const key = KIND_KEYS[kind];
  return key ? t(key) : humanise(kind);
}

export function nodeKindLabel(kind: string): string {
  const key = NODE_KIND_KEYS[kind];
  return key ? t(key) : humanise(kind);
}

export interface AssociationRow {
  key: string;
  from: GraphNode;
  to: GraphNode;
  kind: string;
  kindLabel: string;
  /** Release text or member count, when the edge has one. */
  detail: string | null;
  years: string | null;
  source: string | null;
  /** True when one end is the band this page is about. */
  direct: boolean;
}

function yearsOfEdge(edge: GraphEdge): string | null {
  const start = edge.start_year ?? null;
  const end = edge.end_year ?? null;
  if (start !== null && end !== null) {
    return start === end ? String(start) : t("years.range", { begin: start, end });
  }
  if (start !== null) return String(start);
  if (end !== null) return t("years.until", { end });
  return null;
}

function detailOfEdge(edge: GraphEdge): string | null {
  if (edge.kind === "shared_members" && typeof edge.count === "number") {
    return tn(edge.count, "graph.sharedMembersOne", "graph.sharedMembersOther");
  }
  return edge.via ? edge.via : null;
}

/** One row per edge whose two ends are both in the node list. */
export function buildAssociationRows(graph: Graph): AssociationRow[] {
  const nodes = new Map<string, GraphNode>();
  for (const node of list(graph.nodes)) nodes.set(node.id, node);
  const rows: AssociationRow[] = [];
  list(graph.edges).forEach((edge, index) => {
    let from = nodes.get(edge.src);
    let to = nodes.get(edge.dst);
    if (!from || !to) return;
    // Symmetric links read from the page's band outwards.
    if (SYMMETRIC_KINDS.includes(edge.kind) && to.id === graph.center) {
      [from, to] = [to, from];
    }
    rows.push({
      key: `${edge.src}-${edge.dst}-${edge.kind}-${index}`,
      from,
      to,
      kind: edge.kind,
      kindLabel: edgeKindLabel(edge.kind),
      detail: detailOfEdge(edge),
      years: yearsOfEdge(edge),
      source: edge.source ?? null,
      direct: from.id === graph.center || to.id === graph.center,
    });
  });
  rows.sort((a, b) => Number(b.direct) - Number(a.direct) || a.to.name.localeCompare(b.to.name));
  return rows;
}

/** "Album Title (2001)" → release "Album Title", year 2001. */
export function splitReleaseText(via: string | null | undefined): {
  release: string | null;
  year: number | null;
} {
  if (!via) return { release: null, year: null };
  const match = /^(.*\S)\s*\((\d{4})\)\s*$/.exec(via);
  if (!match) return { release: via.trim() || null, year: null };
  return { release: match[1] ?? null, year: Number.parseInt(match[2] ?? "", 10) };
}

/**
 * Contract sentences for the direct links of the page's band to entities
 * rated tier 3 or 4. A link whose data cannot fill the sentence pattern is
 * left to the table.
 */
export function ratedAssociationSentences(graph: Graph): string[] {
  const nodes = new Map<string, GraphNode>();
  for (const node of list(graph.nodes)) nodes.set(node.id, node);
  const sentences: string[] = [];
  for (const edge of list(graph.edges)) {
    const otherId =
      edge.src === graph.center ? edge.dst : edge.dst === graph.center ? edge.src : null;
    if (otherId === null) continue;
    const other = nodes.get(otherId);
    if (!other || other.analysis_state !== "published" || !isKnownTier(other.tier)) continue;
    if (other.tier < ASSOCIATION_EVIDENCE_MIN_TIER) continue;
    const { release, year } = splitReleaseText(edge.via);
    const sentence = associationSentence(edge.kind, {
      release,
      year: year ?? edge.start_year ?? null,
      label: other.name,
      band: other.name,
      festival: other.name,
      n: edge.count ?? null,
      tierLabel: tierLabel(other.tier),
    });
    if (sentence !== null && !sentences.includes(sentence)) sentences.push(sentence);
  }
  return sentences;
}
