/**
 * TanStack Query keys for the console, in one place so invalidation is
 * consistent across screens.
 */
import type { QueryClient } from "@tanstack/react-query";

export const keys = {
  me: ["me"] as const,
  dashboard: ["dashboard"] as const,
  reviewLoad: (weeks: number) => ["review-load", weeks] as const,
  queue: (filters: unknown) => ["queue", filters] as const,
  queueAll: ["queue"] as const,
  results: (filters: unknown) => ["results", filters] as const,
  resultsAll: ["results"] as const,
  entity: (id: string) => ["entity", id] as const,
  entityHistory: (id: string) => ["entity", id, "history"] as const,
  review: (entityId: string) => ["review", entityId] as const,
  reviewAll: (entityId: string) => ["review", entityId] as const,
  claim: (id: string) => ["claim", id] as const,
  chunk: (docId: string, chunkId: string, highlight: string | null) =>
    ["chunk", docId, chunkId, highlight] as const,
  document: (id: string) => ["document", id] as const,
  spotChecks: ["spot-checks"] as const,
  models: (status: string | null) => ["models", status] as const,
  modelsAll: ["models"] as const,
  model: (version: string) => ["model", version] as const,
  merges: (status: string) => ["merges", status] as const,
  mergesAll: ["merges"] as const,
  disputes: (filters: unknown) => ["disputes", filters] as const,
  disputesAll: ["disputes"] as const,
  dispute: (id: string) => ["dispute", id] as const,
  tips: (status: string) => ["tips", status] as const,
  tipsAll: ["tips"] as const,
  lexicon: (filters: unknown) => ["lexicon", filters] as const,
  lexiconAll: ["lexicon"] as const,
  sources: (filters: unknown) => ["sources", filters] as const,
  sourcesAll: ["sources"] as const,
  staff: ["staff"] as const,
  audit: (filters: unknown) => ["audit", filters] as const,
  jobs: (status: string, kind: string | null) => ["jobs", status, kind] as const,
};

/**
 * After any review action on an entity: its bundle, its entity page, and the
 * lists that show it are all out of date.
 */
export function invalidateEntity(queryClient: QueryClient, entityId: string): void {
  void queryClient.invalidateQueries({ queryKey: keys.reviewAll(entityId) });
  void queryClient.invalidateQueries({ queryKey: keys.entity(entityId) });
  void queryClient.invalidateQueries({ queryKey: keys.queueAll });
  void queryClient.invalidateQueries({ queryKey: keys.resultsAll });
  void queryClient.invalidateQueries({ queryKey: keys.dashboard });
}
