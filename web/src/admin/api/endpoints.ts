/**
 * One function per admin endpoint (crates/bb-api/src/admin/mod.rs).
 *
 * Screens call these, never `client` directly, so the request shapes live in
 * one place. Failures arrive as `ProblemError` (thrown by http.ts). Routes
 * that need `If-Match` take the item's `etag`.
 */
import { client } from "./client";
import { formatIfMatch, stampEtag } from "./etag";
import { ProblemError } from "./problem";
import type {
  AssessmentDetail,
  AssessmentQueuePage,
  AuditPage,
  AuditVerify,
  BulkRejectResult,
  ChunkSegments,
  Claim,
  ClaimDetail,
  ClaimLock,
  ClaimReviewRequest,
  ClaimType,
  ChangeCause,
  Dashboard,
  DisputeDetail,
  DisputePage,
  DisputeStatus,
  DisputeTransitionRequest,
  DocumentRecord,
  Entity,
  EntityKind,
  EntityPatch,
  JobAccepted,
  JobState,
  JobsOverview,
  LexiconDryRun,
  LexiconPage,
  LexiconPublishResult,
  LexiconTerm,
  LexiconTermCreate,
  LexiconTermPatch,
  ManualClaimRequest,
  ManualUploadResult,
  Me,
  MergeCandidatePage,
  MergeDecisionResult,
  MergeStatus,
  MergeUndoResult,
  ModelDetail,
  ModelStatus,
  ModelVersionPage,
  Polarity,
  RejectReasonCode,
  Reputation,
  ResultRow,
  ResultsPage,
  ReviewBundle,
  ReviewLoad,
  Role,
  SnapshotVerify,
  SourceDomainPage,
  SourceDomainPatch,
  SourceDomainPatchResult,
  SourceDomainRescoreResult,
  SpotCheckAnswered,
  SpotCheckAnswerRequest,
  SpotCheckPage,
  StaffPage,
  StaffUser,
  Tier,
  TierHistoryEntry,
  TipPage,
  TipStatus,
  TipTriageResult,
  Trajectory,
} from "./types";

/** Largest page the API serves (`ctx::MAX_LIMIT`). */
export const MAX_PAGE_SIZE = 100;

// ── plumbing ───────────────────────────────────────────────────────────────

interface CallResult<T> {
  data?: T;
  error?: unknown;
  response: Response;
}

function emptyBody(response: Response): ProblemError {
  return new ProblemError({
    type: "/problems/empty-response",
    title: "Unexpected empty response",
    status: response.status,
    detail: "The server answered without a body where one was expected.",
  });
}

async function unwrap<T>(call: Promise<CallResult<T>>): Promise<T> {
  const result = await call;
  if (result.data === undefined) throw emptyBody(result.response);
  return result.data;
}

/** As `unwrap`, and stamps the response's `ETag` header into the item. */
async function unwrapItem<T extends { etag: string }>(call: Promise<CallResult<T>>): Promise<T> {
  const result = await call;
  if (result.data === undefined) throw emptyBody(result.response);
  return stampEtag(result.data, result.response.headers);
}

async function unwrapVoid(call: Promise<{ response: Response }>): Promise<void> {
  await call;
}

function ifMatch(etag: string): { "If-Match": string } {
  return { "If-Match": formatIfMatch(etag) };
}

// ── auth ───────────────────────────────────────────────────────────────────

export function getMe(): Promise<Me> {
  return unwrap(client.GET("/auth/me"));
}

/**
 * Deletes the server-side session (`POST /admin/api/v1/auth/logout`, 204).
 * The caller then sends the browser to the identity provider's own logout
 * (`IDP_LOGOUT_URL`).
 */
export function logout(): Promise<void> {
  return unwrapVoid(client.POST("/auth/logout"));
}

// ── dashboard and queues ───────────────────────────────────────────────────

export function getDashboard(): Promise<Dashboard> {
  return unwrap(client.GET("/dashboard"));
}

export function getReviewLoad(weeks: number): Promise<ReviewLoad> {
  return unwrap(client.GET("/review-load", { params: { query: { weeks } } }));
}

export function dismissReviewLoadBanner(): Promise<void> {
  return unwrapVoid(client.POST("/review-load/banner/dismiss"));
}

export interface AssessmentQueueQuery {
  tier?: Tier;
  has_dispute?: boolean;
  locked?: boolean;
  awaiting_second?: boolean;
  cursor?: string;
}

export function listAssessmentQueue(query: AssessmentQueueQuery): Promise<AssessmentQueuePage> {
  return unwrap(client.GET("/queue/assessments", { params: { query } }));
}

export interface ResultsQuery {
  tier?: Tier;
  reviewed?: boolean;
  reason?: string;
  kind?: EntityKind;
  country?: string;
  trajectory?: Trajectory;
  change_cause?: ChangeCause;
  changed_since?: string;
  from_unreviewed?: boolean;
  cursor?: string;
}

/**
 * One page of the results map, in entity-ID order. The API serves at most
 * `MAX_PAGE_SIZE` rows per call; `summary` is only on the first page.
 */
export function listResults(query: ResultsQuery): Promise<ResultsPage> {
  return unwrap(
    client.GET("/results", { params: { query: { limit: MAX_PAGE_SIZE, ...query } } }),
  );
}

/** The next result in results-map review order, or null when none is left. */
export async function getNextUnreviewed(afterEntityId?: string): Promise<ResultRow | null> {
  const body = await unwrap(
    client.GET("/results/next-unreviewed", { params: { query: { after: afterEntityId } } }),
  );
  return body.next;
}

/**
 * Takes or extends the soft lock. 409 (`code: "locked"`) when someone else
 * holds it; the problem carries `locked_by` (a staff ID) and `locked_until`.
 */
export function acquireLock(entityId: string): Promise<ClaimLock> {
  return unwrap(
    client.POST("/queue/assessments/{entity_id}/lock", {
      params: { path: { entity_id: entityId } },
    }),
  );
}

export function releaseLock(entityId: string, keepalive = false): Promise<void> {
  return unwrapVoid(
    client.DELETE("/queue/assessments/{entity_id}/lock", {
      params: { path: { entity_id: entityId } },
      keepalive,
    }),
  );
}

// ── entities and assessments ───────────────────────────────────────────────

export function getEntity(id: string): Promise<Entity> {
  return unwrapItem(client.GET("/entities/{id}", { params: { path: { id } } }));
}

export function patchEntity(id: string, etag: string, patch: EntityPatch): Promise<Entity> {
  return unwrapItem(
    client.PATCH("/entities/{id}", {
      params: { path: { id }, header: ifMatch(etag) },
      body: patch,
    }),
  );
}

export function getReviewBundle(entityId: string): Promise<ReviewBundle> {
  return unwrap(client.GET("/entities/{id}/review", { params: { path: { id: entityId } } }));
}

/** Every assessment of the entity, newest first. */
export async function getTierHistory(entityId: string): Promise<TierHistoryEntry[]> {
  const body = await unwrap(
    client.GET("/entities/{id}/history", { params: { path: { id: entityId } } }),
  );
  return body.items;
}

/** `reason`: at least 3 characters. */
export function reanalyseEntity(id: string, reason: string): Promise<JobAccepted> {
  return unwrap(
    client.POST("/entities/{id}/reanalyse", { params: { path: { id } }, body: { reason } }),
  );
}

export function rescoreEntity(id: string): Promise<JobAccepted> {
  return unwrap(client.POST("/entities/{id}/rescore", { params: { path: { id } } }));
}

/** The assessment in full, with its ETag (entity pages list assessments without one). */
export function getAssessment(id: string): Promise<AssessmentDetail> {
  return unwrapItem(client.GET("/assessments/{id}", { params: { path: { id } } }));
}

/**
 * `reason`: at least 20 characters. On a published assessment the override
 * lands on a new in-review assessment, which is what comes back.
 */
export function setOverride(
  id: string,
  etag: string,
  tier: Tier,
  reason: string,
): Promise<AssessmentDetail> {
  return unwrapItem(
    client.POST("/assessments/{id}/override", {
      params: { path: { id }, header: ifMatch(etag) },
      body: { tier, reason },
    }),
  );
}

export function clearOverride(id: string, etag: string): Promise<AssessmentDetail> {
  return unwrapItem(
    client.DELETE("/assessments/{id}/override", {
      params: { path: { id }, header: ifMatch(etag) },
    }),
  );
}

/** T1/T3: publishes. T4 with two-step review: first or second approval; publishes on the second. */
export function approveAssessment(
  id: string,
  etag: string,
  note?: string,
): Promise<AssessmentDetail> {
  return unwrapItem(
    client.POST("/assessments/{id}/approve", {
      params: { path: { id }, header: ifMatch(etag) },
      body: { note },
    }),
  );
}

export function markReviewed(id: string, etag: string, note?: string): Promise<AssessmentDetail> {
  return unwrapItem(
    client.POST("/assessments/{id}/mark-reviewed", {
      params: { path: { id }, header: ifMatch(etag) },
      body: { note },
    }),
  );
}

export function sendBackAssessment(
  id: string,
  etag: string,
  note: string,
): Promise<AssessmentDetail> {
  return unwrapItem(
    client.POST("/assessments/{id}/send-back", {
      params: { path: { id }, header: ifMatch(etag) },
      body: { note },
    }),
  );
}

/** `reason`: at least 5 characters. */
export function withdrawAssessment(
  id: string,
  etag: string,
  reason: string,
): Promise<AssessmentDetail> {
  return unwrapItem(
    client.POST("/assessments/{id}/withdraw", {
      params: { path: { id }, header: ifMatch(etag) },
      body: { reason },
    }),
  );
}

/** `reason`: at least 5 characters. Returns the new published assessment. */
export function republishAssessment(
  id: string,
  etag: string,
  reason: string,
): Promise<AssessmentDetail> {
  return unwrapItem(
    client.POST("/assessments/{id}/republish", {
      params: { path: { id }, header: ifMatch(etag) },
      body: { reason },
    }),
  );
}

/** `reason`: at least 5 characters. Only on a published assessment. */
export function setPublishHold(
  id: string,
  etag: string,
  hold: boolean,
  reason: string,
): Promise<AssessmentDetail> {
  return unwrapItem(
    client.POST("/assessments/{id}/hold", {
      params: { path: { id }, header: ifMatch(etag) },
      body: { hold, reason },
    }),
  );
}

// ── claims ─────────────────────────────────────────────────────────────────

/** The claim with its chunk context and its review history. */
export function getClaim(id: string): Promise<ClaimDetail> {
  return unwrapItem(client.GET("/claims/{id}", { params: { path: { id } } }));
}

/**
 * 200: the claim after the decision. 201 (when `corrected` was sent): the NEW
 * reviewer-authored claim; the original is rejected.
 */
export function reviewClaim(id: string, etag: string, body: ClaimReviewRequest): Promise<Claim> {
  return unwrapItem(
    client.POST("/claims/{id}/review", {
      params: { path: { id }, header: ifMatch(etag) },
      body,
    }),
  );
}

/**
 * `wrong: true` takes the machine translation off the claim (`translation`
 * becomes null); `wrong: false` restores the last flagged one.
 */
export function flagTranslation(
  id: string,
  etag: string,
  wrong: boolean,
  note?: string,
): Promise<Claim> {
  return unwrapItem(
    client.POST("/claims/{id}/translation-flag", {
      params: { path: { id }, header: ifMatch(etag) },
      body: { wrong, note },
    }),
  );
}

/** Returns the NEW claim; the original is rejected. */
export function reclassifyClaim(
  id: string,
  etag: string,
  claimType: ClaimType,
  polarity: Polarity,
  note: string,
): Promise<Claim> {
  return unwrapItem(
    client.POST("/claims/{id}/reclassify", {
      params: { path: { id }, header: ifMatch(etag) },
      body: { claim_type: claimType, polarity, note },
    }),
  );
}

export function createManualClaim(body: ManualClaimRequest): Promise<Claim> {
  return unwrapItem(client.POST("/claims", { body }));
}

/** Rejects every pending claim of one document. 409 `nothing_pending` when there is none. */
export function bulkRejectDocumentClaims(
  docId: string,
  reasonCode: RejectReasonCode,
  note: string,
): Promise<BulkRejectResult> {
  return unwrap(
    client.POST("/documents/{doc_id}/claims/reject", {
      params: { path: { doc_id: docId } },
      body: { reason_code: reasonCode, note },
    }),
  );
}

// ── spot checks ────────────────────────────────────────────────────────────

/** Unanswered, unexpired spot checks in stream order. */
export function listSpotChecks(cursor?: string): Promise<SpotCheckPage> {
  return unwrap(client.GET("/spot-checks", { params: { query: { pending: true, cursor } } }));
}

export function answerSpotCheck(
  id: string,
  etag: string,
  body: SpotCheckAnswerRequest,
): Promise<SpotCheckAnswered> {
  return unwrap(
    client.POST("/spot-checks/{id}/answer", {
      params: { path: { id }, header: ifMatch(etag) },
      body,
    }),
  );
}

// ── models ─────────────────────────────────────────────────────────────────

/** Not paged: at most 200 versions. */
export function listModels(status?: ModelStatus): Promise<ModelVersionPage> {
  return unwrap(client.GET("/models", { params: { query: { status } } }));
}

async function unwrapModel(call: Promise<CallResult<ModelDetail>>): Promise<ModelDetail> {
  const result = await call;
  if (result.data === undefined) throw emptyBody(result.response);
  const header = result.response.headers.get("ETag");
  return header !== null && header.length > 0 ? { ...result.data, etag: header } : result.data;
}

/** One model version with its metrics and gate report. */
export function getModel(version: string): Promise<ModelDetail> {
  return unwrapModel(client.GET("/models/{version}", { params: { path: { version } } }));
}

/** Admin, step-up. */
export function approveModel(version: string, etag: string, note?: string): Promise<ModelDetail> {
  return unwrapModel(
    client.POST("/models/{version}/approve", {
      params: { path: { version }, header: ifMatch(etag) },
      body: { note },
    }),
  );
}

/** Admin, step-up. `note` is required. */
export function rejectModel(version: string, etag: string, note: string): Promise<ModelDetail> {
  return unwrapModel(
    client.POST("/models/{version}/reject", {
      params: { path: { version }, header: ifMatch(etag) },
      body: { note },
    }),
  );
}

// ── documents ──────────────────────────────────────────────────────────────

export function getDocument(docId: string): Promise<DocumentRecord> {
  return unwrap(client.GET("/documents/{doc_id}", { params: { path: { doc_id: docId } } }));
}

/**
 * The chunk cut into segments by the server. With `highlight`, only that
 * claim's quote is a claim segment; without, every claim on the chunk is.
 */
export function getChunkSegments(
  docId: string,
  chunkId: string,
  highlightClaimId?: string,
): Promise<ChunkSegments> {
  return unwrap(
    client.GET("/documents/{doc_id}/chunks/{chunk_id}", {
      params: {
        path: { doc_id: docId, chunk_id: chunkId },
        query: { highlight: highlightClaimId },
      },
    }),
  );
}

export function verifySnapshot(docId: string): Promise<SnapshotVerify> {
  return unwrap(
    client.GET("/documents/{doc_id}/snapshot/verify", { params: { path: { doc_id: docId } } }),
  );
}

/** Standard base64 of a file's bytes (the `content_base64` of a manual upload). */
export async function fileToBase64(file: Blob): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  const CHUNK = 0x8000;
  let binary = "";
  for (let offset = 0; offset < bytes.length; offset += CHUNK) {
    const chunk = Array.from(bytes.subarray(offset, offset + CHUNK));
    binary += String.fromCharCode.apply(null, chunk);
  }
  return btoa(binary);
}

export interface ManualUploadInput {
  file: File;
  /** The http(s) URL the document came from. */
  url: string;
  /** Why the document is uploaded by hand; at least 5 characters. */
  note: string;
  title?: string;
  /** BCP 47. */
  language?: string;
  /** `YYYY-MM-DD` or RFC 3339. */
  publishedAt?: string;
  entityId?: string;
}

/**
 * Manual source upload: `POST /documents` with a JSON body, the file in
 * `content_base64`. 409 when the same body is already stored for the URL.
 */
export async function uploadManualSource(input: ManualUploadInput): Promise<ManualUploadResult> {
  const content_base64 = await fileToBase64(input.file);
  return unwrap(
    client.POST("/documents", {
      body: {
        url: input.url,
        content_base64,
        content_type: input.file.type.length > 0 ? input.file.type : undefined,
        title: input.title,
        language: input.language,
        published_at: input.publishedAt,
        entity_id: input.entityId,
        note: input.note,
      },
    }),
  );
}

// ── merges ─────────────────────────────────────────────────────────────────

export function listMergeCandidates(
  status: MergeStatus | "all",
  cursor?: string,
): Promise<MergeCandidatePage> {
  return unwrap(client.GET("/merge-candidates", { params: { query: { status, cursor } } }));
}

export function decideMerge(
  id: string,
  etag: string,
  body: { decision: "merged" | "distinct" | "deferred"; survivor_id?: string; note?: string },
): Promise<MergeDecisionResult> {
  return unwrap(
    client.POST("/merge-candidates/{id}/decide", {
      params: { path: { id }, header: ifMatch(etag) },
      body,
    }),
  );
}

/** `mergeLogId` is the `id` of an entity's `merge_history` entry. `reason`: at least 5 characters. */
export function undoMerge(mergeLogId: string, reason: string): Promise<MergeUndoResult> {
  return unwrap(
    client.POST("/merges/{merge_log_id}/undo", {
      params: { path: { merge_log_id: mergeLogId } },
      body: { reason },
    }),
  );
}

// ── disputes and tips ──────────────────────────────────────────────────────

export interface DisputeQuery {
  /** Absent: every status. */
  status?: DisputeStatus | readonly DisputeStatus[];
  overdue?: boolean;
  cursor?: string;
}

export function listDisputes(query: DisputeQuery): Promise<DisputePage> {
  const status =
    query.status === undefined
      ? undefined
      : typeof query.status === "string"
        ? query.status
        : query.status.join(",");
  return unwrap(
    client.GET("/disputes", {
      params: { query: { status, overdue: query.overdue, cursor: query.cursor } },
    }),
  );
}

export function getDispute(id: string): Promise<DisputeDetail> {
  return unwrapItem(client.GET("/disputes/{id}", { params: { path: { id } } }));
}

/**
 * Audited; needs step-up; reviewers only for disputes they handle (403
 * `not_handler`). `reason`: at least 5 characters. The address is never cached.
 */
export function revealDisputeContact(id: string, reason: string): Promise<{ email: string }> {
  return unwrap(
    client.POST("/disputes/{id}/reveal-contact", { params: { path: { id } }, body: { reason } }),
  );
}

export function transitionDispute(
  id: string,
  etag: string,
  body: DisputeTransitionRequest,
): Promise<DisputeDetail> {
  return unwrapItem(
    client.POST("/disputes/{id}/transition", {
      params: { path: { id }, header: ifMatch(etag) },
      body,
    }),
  );
}

export function listTips(status: TipStatus | "all", cursor?: string): Promise<TipPage> {
  return unwrap(client.GET("/tips", { params: { query: { status, cursor } } }));
}

/**
 * `accept` enqueues a fetch of the tip's URL (409 `no_url`, `blocked_source`);
 * it needs `entity_id` unless the tip is already linked to an entity.
 */
export function triageTip(
  id: string,
  etag: string,
  body: { decision: "accept" | "discard"; entity_id?: string; note?: string },
): Promise<TipTriageResult> {
  return unwrap(
    client.POST("/tips/{id}/triage", {
      params: { path: { id }, header: ifMatch(etag) },
      body,
    }),
  );
}

/** 1–200 IDs; `note` is required. */
export function bulkDiscardTips(ids: string[], note: string): Promise<{ discarded: number }> {
  return unwrap(client.POST("/tips/bulk-discard", { body: { ids, note } }));
}

// ── lexicon and source domains ─────────────────────────────────────────────

export interface LexiconQuery {
  lang?: string;
  category?: string;
  active?: boolean;
  cursor?: string;
}

export function listLexicon(query: LexiconQuery): Promise<LexiconPage> {
  return unwrap(client.GET("/lexicon", { params: { query } }));
}

/** A reviewer's term is created inactive (a proposal). */
export function createLexiconTerm(body: LexiconTermCreate): Promise<LexiconTerm> {
  return unwrapItem(client.POST("/lexicon", { body }));
}

export function patchLexiconTerm(
  id: string,
  etag: string,
  patch: LexiconTermPatch,
): Promise<LexiconTerm> {
  return unwrapItem(
    client.PATCH("/lexicon/{id}", {
      params: { path: { id }, header: ifMatch(etag) },
      body: patch,
    }),
  );
}

/** Publishes every draft as the next lexicon version. 409 `no_drafts` when there is none. */
export function publishLexicon(): Promise<LexiconPublishResult> {
  return unwrap(client.POST("/lexicon/publish"));
}

/** How many chunks one term would match, with up to ten samples. Changes nothing. */
export function dryRunLexiconTerm(term: string): Promise<LexiconDryRun> {
  return unwrap(client.POST("/lexicon/dry-run", { body: { term } }));
}

export interface SourceDomainQuery {
  reputation?: Reputation;
  q?: string;
  cursor?: string;
}

export function listSourceDomains(query: SourceDomainQuery): Promise<SourceDomainPage> {
  return unwrap(client.GET("/source-domains", { params: { query } }));
}

/**
 * Saves at once; the API has no dry run. The response is the saved domain
 * plus how many entities a re-score would touch.
 */
export function patchSourceDomain(
  domain: string,
  etag: string,
  patch: SourceDomainPatch,
): Promise<SourceDomainPatchResult> {
  return unwrapItem(
    client.PATCH("/source-domains/{domain}", {
      params: { path: { domain }, header: ifMatch(etag) },
      body: patch,
    }),
  );
}

export function rescoreSourceDomain(domain: string): Promise<SourceDomainRescoreResult> {
  return unwrap(
    client.POST("/source-domains/{domain}/rescore", { params: { path: { domain } } }),
  );
}

// ── staff, audit, jobs ─────────────────────────────────────────────────────

export function listStaff(): Promise<StaffPage> {
  return unwrap(client.GET("/staff"));
}

/** Needs step-up. */
export function createStaff(body: {
  oidc_sub: string;
  email?: string;
  display_name?: string;
  role: Role;
}): Promise<StaffUser> {
  return unwrapItem(client.POST("/staff", { body }));
}

/** Needs step-up. */
export function patchStaff(
  id: string,
  etag: string,
  patch: { role?: Role; active?: boolean },
): Promise<StaffUser> {
  return unwrapItem(
    client.PATCH("/staff/{id}", {
      params: { path: { id }, header: ifMatch(etag) },
      body: patch,
    }),
  );
}

export interface AuditQuery {
  /** Exact actor string, e.g. `staff:<id>`. */
  actor?: string;
  /** Exact action or an area prefix (`claim`). */
  action?: string;
  target_type?: string;
  target_id?: string;
  entity_id?: string;
  from?: string;
  to?: string;
  cursor?: string;
}

/** Newest first. Non-admins see their own actions unless `entity_id` or `target_id` is set. */
export function listAudit(query: AuditQuery): Promise<AuditPage> {
  return unwrap(client.GET("/audit", { params: { query } }));
}

export function verifyAudit(): Promise<AuditVerify> {
  return unwrap(client.GET("/audit/verify"));
}

/** Queue depths and the newest jobs of one status (default `dead`). Not paged. */
export function getJobs(status?: JobState, kind?: string): Promise<JobsOverview> {
  return unwrap(client.GET("/jobs", { params: { query: { status, kind } } }));
}
