/**
 * Query keys and fetch functions for the public API. Components call these
 * through TanStack Query; nothing else in the app talks to the network.
 */
import { CHALLENGE_HEADER, publicApi, unwrap } from "./client";
import type {
  Band,
  BandSearchPage,
  Challenge,
  ClaimType,
  DisputeCreate,
  DisputeCreated,
  DisputeStatus,
  EvidencePage,
  Graph,
  HistoryPage,
  Meta,
  RequestAnalysisAccepted,
  SourceRecord,
  TipAccepted,
  TipCreate,
} from "./types";

export const queryKeys = {
  band: (id: string) => ["band", id] as const,
  evidence: (id: string, types: readonly string[]) => ["evidence", id, { types }] as const,
  graph: (id: string, depth: number) => ["graph", id, depth] as const,
  history: (id: string) => ["history", id] as const,
  search: (q: string, country: string | null) => ["search", q, country] as const,
  suggest: (q: string) => ["search", "suggest", q] as const,
  meta: () => ["meta"] as const,
  source: (docId: string) => ["source", docId] as const,
  dispute: (publicRef: string) => ["dispute", publicRef] as const,
};

/** Page sizes used by the UI (API maxima are 50). */
export const SEARCH_PAGE_SIZE = 20;
export const SUGGEST_PAGE_SIZE = 8;
export const EVIDENCE_PAGE_SIZE = 25;

export interface SearchArgs {
  q: string;
  country?: string | null;
  cursor?: string | null;
  limit?: number;
}

export function searchBands(args: SearchArgs, signal?: AbortSignal): Promise<BandSearchPage> {
  return unwrap(
    publicApi.GET("/bands", {
      params: {
        query: {
          q: args.q,
          limit: args.limit ?? SEARCH_PAGE_SIZE,
          cursor: args.cursor ?? undefined,
          country: args.country ?? undefined,
        },
      },
      signal,
    }),
  );
}

export function fetchBand(id: string, signal?: AbortSignal): Promise<Band> {
  return unwrap(publicApi.GET("/bands/{id}", { params: { path: { id } }, signal }));
}

export interface EvidenceArgs {
  id: string;
  types: readonly ClaimType[];
  cursor?: string | null;
  limit?: number;
}

export function fetchEvidence(args: EvidenceArgs, signal?: AbortSignal): Promise<EvidencePage> {
  return unwrap(
    publicApi.GET("/bands/{id}/evidence", {
      params: {
        path: { id: args.id },
        query: {
          limit: args.limit ?? EVIDENCE_PAGE_SIZE,
          cursor: args.cursor ?? undefined,
          type: args.types.length > 0 ? [...args.types] : undefined,
        },
      },
      signal,
    }),
  );
}

export function fetchGraph(id: string, depth: number, signal?: AbortSignal): Promise<Graph> {
  return unwrap(
    publicApi.GET("/bands/{id}/graph", {
      params: { path: { id }, query: { depth } },
      signal,
    }),
  );
}

export function fetchHistory(id: string, signal?: AbortSignal): Promise<HistoryPage> {
  return unwrap(publicApi.GET("/bands/{id}/history", { params: { path: { id } }, signal }));
}

export function fetchMeta(signal?: AbortSignal): Promise<Meta> {
  return unwrap(publicApi.GET("/meta", { signal }));
}

export function fetchSource(docId: string, signal?: AbortSignal): Promise<SourceRecord> {
  return unwrap(
    publicApi.GET("/sources/{doc_id}", { params: { path: { doc_id: docId } }, signal }),
  );
}

export function fetchDisputeStatus(
  publicRef: string,
  signal?: AbortSignal,
): Promise<DisputeStatus> {
  return unwrap(
    publicApi.GET("/disputes/{public_ref}", {
      params: { path: { public_ref: publicRef } },
      signal,
    }),
  );
}

export function fetchChallenge(signal?: AbortSignal): Promise<Challenge> {
  return unwrap(publicApi.GET("/challenge", { signal, cache: "no-store" }));
}

/**
 * The solved challenge travels in `X-BB-Challenge`. It is passed both as the
 * typed header parameter and as a plain request header, so the request is
 * right whichever of the two the client version serialises.
 */
function challengeHeaders(token: string | null): Record<string, string> | undefined {
  return token === null ? undefined : { [CHALLENGE_HEADER]: token };
}

export function requestAnalysis(
  id: string,
  token: string | null,
): Promise<RequestAnalysisAccepted> {
  return unwrap(
    publicApi.POST("/bands/{id}/request-analysis", {
      params: {
        path: { id },
        header: token === null ? undefined : { "X-BB-Challenge": token },
      },
      headers: challengeHeaders(token),
      body: {},
    }),
  );
}

export function submitDispute(body: DisputeCreate, token: string | null): Promise<DisputeCreated> {
  return unwrap(
    publicApi.POST("/disputes", {
      params: { header: token === null ? undefined : { "X-BB-Challenge": token } },
      headers: challengeHeaders(token),
      body,
    }),
  );
}

export function submitTip(body: TipCreate, token: string | null): Promise<TipAccepted> {
  return unwrap(
    publicApi.POST("/tips", {
      params: { header: token === null ? undefined : { "X-BB-Challenge": token } },
      headers: challengeHeaders(token),
      body,
    }),
  );
}
