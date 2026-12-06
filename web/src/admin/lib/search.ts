/**
 * URL search parameters of the console's routes, validated from the router's
 * raw search object. Unknown or malformed values are dropped.
 */
import type { DisputeStatus, Tier } from "../api/types";
import { parseTier } from "./resultsMap";

function text(value: unknown, max = 200): string | undefined {
  if (typeof value === "number") return String(value);
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  return trimmed.length > 0 && trimmed.length <= max ? trimmed : undefined;
}

function flag(value: unknown): true | undefined {
  return value === true || value === "true" ? true : undefined;
}

export interface QueueSearch {
  tier?: Tier;
  dispute?: boolean;
  /** Only items awaiting the second approval. */
  second?: boolean;
}

export function parseQueueSearch(raw: Record<string, unknown>): QueueSearch {
  const out: QueueSearch = {};
  const tier = parseTier(raw["tier"]);
  if (tier !== undefined) out.tier = tier;
  if (flag(raw["dispute"])) out.dispute = true;
  if (flag(raw["second"])) out.second = true;
  return out;
}

const DISPUTE_STATUSES: readonly DisputeStatus[] = [
  "open",
  "investigating",
  "upheld",
  "partially_upheld",
  "rejected",
  "closed",
];

export interface DisputesSearch {
  status?: DisputeStatus;
  overdue?: boolean;
}

export function parseDisputesSearch(raw: Record<string, unknown>): DisputesSearch {
  const out: DisputesSearch = {};
  const status = raw["status"];
  if (typeof status === "string" && (DISPUTE_STATUSES as readonly string[]).includes(status)) {
    out.status = status as DisputeStatus;
  }
  if (flag(raw["overdue"])) out.overdue = true;
  return out;
}

export interface AuditSearch {
  /** Exact actor string (`staff:<id>`, `system:<component>`, `public`). */
  actor?: string;
  /** Exact action or an area prefix. */
  action?: string;
  target_type?: string;
  target_id?: string;
  /** Everything recorded about one entity. */
  entity_id?: string;
  from?: string;
  to?: string;
}

export function parseAuditSearch(raw: Record<string, unknown>): AuditSearch {
  const out: AuditSearch = {};
  const keys = ["actor", "action", "target_type", "target_id", "entity_id", "from", "to"] as const;
  for (const key of keys) {
    const value = text(raw[key]);
    if (value !== undefined) out[key] = value;
  }
  return out;
}

export interface DocumentSearch {
  /** Chunk to open. */
  chunk?: string;
  /** Claim whose quote to highlight. */
  claim?: string;
  /** Entity a manual claim would be about. */
  entity?: string;
}

export function parseDocumentSearch(raw: Record<string, unknown>): DocumentSearch {
  const out: DocumentSearch = {};
  const chunk = text(raw["chunk"], 64);
  if (chunk) out.chunk = chunk;
  const claim = text(raw["claim"], 64);
  if (claim) out.claim = claim;
  const entity = text(raw["entity"], 64);
  if (entity) out.entity = entity;
  return out;
}

// The review workspace has no search parameters: the API has no "what if"
// view of a bundle under a candidate model.
