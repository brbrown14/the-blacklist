/**
 * Merge-compare helpers: the default survivor and which facts two entities
 * share or conflict on.
 */
import type { EdgeKind, MergeSide } from "../api/types";

/**
 * How the compare table groups a side's edges. The API returns one `edges`
 * list per side (no separate member, label and release lists).
 */
export const EDGE_GROUPS: readonly { label: string; kinds: readonly EdgeKind[] }[] = [
  { label: "Members and memberships", kinds: ["member_of", "member_of_org"] },
  { label: "Labels", kinds: ["released_on", "sublabel_of"] },
  { label: "Releases", kinds: ["released", "appears_on"] },
  { label: "Splits, collaborations, festivals", kinds: ["split_with", "collab", "played_at"] },
];

/** Names of the entities a side is linked to by edges of the given kinds, without repeats. */
export function edgeNames(side: Pick<MergeSide, "edges">, kinds: readonly EdgeKind[]): string[] {
  const seen = new Set<string>();
  const names: string[] = [];
  for (const edge of side.edges) {
    if (!kinds.includes(edge.kind)) continue;
    const key = edge.other.trim().toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    names.push(edge.other);
  }
  return names;
}

function hasMusicBrainz(side: Pick<MergeSide, "external_ids">): boolean {
  return side.external_ids.some((x) => {
    const source = x.source.toLowerCase();
    return source === "mb" || source === "musicbrainz";
  });
}

/**
 * Default survivor (queues-and-workflows.md): the entity with a MusicBrainz
 * ID, then the older one.
 */
export function defaultSurvivor(
  a: Pick<MergeSide, "id" | "created_at" | "external_ids">,
  b: Pick<MergeSide, "id" | "created_at" | "external_ids">,
): string {
  const mbA = hasMusicBrainz(a);
  const mbB = hasMusicBrainz(b);
  if (mbA !== mbB) return mbA ? a.id : b.id;
  return a.created_at <= b.created_at ? a.id : b.id;
}

export type FactMatch = "same" | "conflict" | "unknown";

/** Compares one scalar fact; a missing value on either side is "unknown", not a conflict. */
export function matchScalar(a: string | number | null, b: string | number | null): FactMatch {
  if (a === null || b === null || a === "" || b === "") return "unknown";
  return String(a).trim().toLowerCase() === String(b).trim().toLowerCase() ? "same" : "conflict";
}

/** Items present on both sides (case-insensitive), in the order of `a`. */
export function sharedItems(a: readonly string[], b: readonly string[]): string[] {
  const other = new Set(b.map((item) => item.trim().toLowerCase()));
  return a.filter((item) => other.has(item.trim().toLowerCase()));
}

export function isShared(item: string, shared: readonly string[]): boolean {
  const key = item.trim().toLowerCase();
  return shared.some((s) => s.trim().toLowerCase() === key);
}
