/**
 * Admin API types (`/admin/api/v1`).
 *
 * HAND-WRITTEN mirror of the Rust admin router (`crates/bb-api/src/admin/*.rs`,
 * `crates/bb-api/src/auth/*.rs`) and of the read models it passes through
 * (`crates/bb-db/src/repo/{review,dispute,staff}.rs`), in the shape
 * `openapi-typescript` v7 generates (`paths`, `components["schemas"]`), so that
 * `npm run gen:api` can replace this file once the router exports a full
 * OpenAPI document. Path keys are relative to the base path.
 *
 * Everything here was checked against the Rust handlers and the SQL that
 * builds the JSON, except what is marked `ASSUMED`: the inner shape of JSONB
 * columns the API passes through untouched (written by the analysis crate).
 *
 * Conventions of the API:
 * - Lists are `{items, next_cursor}`; `limit` defaults to 25 and is capped at
 *   100 (`/audit` and `/jobs`: default 50, cap 200). `cursor` is opaque.
 * - Timestamps inside read models built in SQL are ISO 8601 as Postgres prints
 *   them; `Date.parse` reads them.
 * - Staff users appear as bare IDs unless a field says `StaffRef`.
 */

type NoParams = { query?: never; header?: never; path?: never; cookie?: never };
type PathOnly<P> = { query?: never; header?: never; path: P; cookie?: never };
type QueryOnly<Q> = { query?: Q; header?: never; path?: never; cookie?: never };
type PathAndQuery<P, Q> = { query?: Q; header?: never; path: P; cookie?: never };
/** `If-Match` is required: 428 without it, 412 (with `current_etag`) when stale. */
type IfMatch<P> = { query?: never; header: { "If-Match": string }; path: P; cookie?: never };

type Hdrs = { [name: string]: unknown };
type Json<T> = { headers: Hdrs; content: { "application/json": T } };
type Empty = { headers: Hdrs; content?: never };
type ProblemResponse = {
  headers: Hdrs;
  content: { "application/problem+json": components["schemas"]["Problem"] };
};
type JsonBody<T> = { content: { "application/json": T } };

type Unused = {
  get?: never;
  put?: never;
  post?: never;
  delete?: never;
  options?: never;
  head?: never;
  patch?: never;
  trace?: never;
};
type PathItem<Ops> = Omit<Unused, keyof Ops> & Ops & { parameters: NoParams };

type S = components["schemas"];

/** `limit` and `cursor` of every paged list. */
type Page = { limit?: number; cursor?: string };

export interface paths {
  // ── Auth (crates/bb-api/src/auth/oidc.rs) ───────────────────────────────
  /** Browser navigation, not a JSON call: redirects to the identity provider. */
  "/auth/login": PathItem<{
    get: {
      parameters: QueryOnly<{ return_to?: string }>;
      requestBody?: never;
      responses: { 302: Empty; default: ProblemResponse };
    };
  }>;
  "/auth/me": PathItem<{
    get: {
      parameters: NoParams;
      requestBody?: never;
      responses: { 200: Json<S["Me"]>; default: ProblemResponse };
    };
  }>;
  /** Deletes the server-side session. The provider's own logout is separate. */
  "/auth/logout": PathItem<{
    post: {
      parameters: NoParams;
      requestBody?: never;
      responses: { 204: Empty; default: ProblemResponse };
    };
  }>;

  // ── Queues and dashboard ────────────────────────────────────────────────
  "/dashboard": PathItem<{
    get: {
      parameters: NoParams;
      requestBody?: never;
      responses: { 200: Json<S["Dashboard"]>; default: ProblemResponse };
    };
  }>;
  "/review-load": PathItem<{
    get: {
      /** 1–104, default 12. */
      parameters: QueryOnly<{ weeks?: number }>;
      requestBody?: never;
      responses: { 200: Json<S["ReviewLoad"]>; default: ProblemResponse };
    };
  }>;
  "/review-load/banner/dismiss": PathItem<{
    post: {
      parameters: NoParams;
      requestBody?: never;
      responses: { 204: Empty; default: ProblemResponse };
    };
  }>;
  "/queue/assessments": PathItem<{
    get: {
      parameters: QueryOnly<
        Page & {
          tier?: S["Tier"];
          has_dispute?: boolean;
          locked?: boolean;
          awaiting_second?: boolean;
        }
      >;
      requestBody?: never;
      responses: { 200: Json<S["AssessmentQueuePage"]>; default: ProblemResponse };
    };
  }>;
  "/results": PathItem<{
    get: {
      parameters: QueryOnly<
        Page & {
          tier?: S["Tier"];
          reviewed?: boolean;
          reason?: string;
          kind?: S["EntityKind"];
          country?: string;
          trajectory?: S["Trajectory"];
          change_cause?: S["ChangeCause"];
          /** RFC 3339 time or `YYYY-MM-DD`. */
          changed_since?: string;
          from_unreviewed?: boolean;
        }
      >;
      requestBody?: never;
      responses: { 200: Json<S["ResultsPage"]>; default: ProblemResponse };
    };
  }>;
  "/results/next-unreviewed": PathItem<{
    get: {
      /** `after`: the entity the reviewer is on. */
      parameters: QueryOnly<{ after?: string }>;
      requestBody?: never;
      /** Always 200; `next` is null when nothing is left. */
      responses: { 200: Json<{ next: S["ResultRow"] | null }>; default: ProblemResponse };
    };
  }>;
  "/queue/assessments/{entity_id}/lock": PathItem<{
    post: {
      parameters: PathOnly<{ entity_id: string }>;
      requestBody?: never;
      /** 409 `code: "locked"` with `locked_by` (staff ID) and `locked_until`. */
      responses: { 200: Json<S["ClaimLock"]>; default: ProblemResponse };
    };
    delete: {
      /** `force=true`: an admin releases somebody else's lock. */
      parameters: PathAndQuery<{ entity_id: string }, { force?: boolean }>;
      requestBody?: never;
      responses: { 204: Empty; default: ProblemResponse };
    };
  }>;

  // ── Entities and assessments ────────────────────────────────────────────
  "/entities/{id}": PathItem<{
    get: {
      parameters: PathOnly<{ id: string }>;
      requestBody?: never;
      responses: { 200: Json<S["Entity"]>; default: ProblemResponse };
    };
    patch: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<S["EntityPatch"]>;
      responses: { 200: Json<S["Entity"]>; default: ProblemResponse };
    };
  }>;
  "/entities/{id}/review": PathItem<{
    get: {
      parameters: PathOnly<{ id: string }>;
      requestBody?: never;
      responses: { 200: Json<S["ReviewBundle"]>; default: ProblemResponse };
    };
  }>;
  "/entities/{id}/history": PathItem<{
    get: {
      parameters: PathOnly<{ id: string }>;
      requestBody?: never;
      responses: { 200: Json<{ items: S["TierHistoryEntry"][] }>; default: ProblemResponse };
    };
  }>;
  "/entities/{id}/reanalyse": PathItem<{
    post: {
      parameters: PathOnly<{ id: string }>;
      /** `reason`: at least 3 characters. */
      requestBody: JsonBody<{ reason: string }>;
      responses: { 202: Json<S["JobAccepted"]>; default: ProblemResponse };
    };
  }>;
  "/entities/{id}/rescore": PathItem<{
    post: {
      parameters: PathOnly<{ id: string }>;
      requestBody?: never;
      responses: { 202: Json<S["JobAccepted"]>; default: ProblemResponse };
    };
  }>;
  "/assessments/{id}": PathItem<{
    get: {
      parameters: PathOnly<{ id: string }>;
      requestBody?: never;
      responses: { 200: Json<S["AssessmentDetail"]>; default: ProblemResponse };
    };
  }>;
  "/assessments/{id}/override": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      /** `reason`: at least 20 characters. */
      requestBody: JsonBody<{ tier: S["Tier"]; reason: string }>;
      /**
       * On a published row the override goes onto a NEW `in_review` assessment;
       * the response is that new row (a different `id`).
       */
      responses: { 200: Json<S["AssessmentDetail"]>; default: ProblemResponse };
    };
    delete: {
      parameters: IfMatch<{ id: string }>;
      requestBody?: never;
      responses: { 200: Json<S["AssessmentDetail"]>; default: ProblemResponse };
    };
  }>;
  "/assessments/{id}/approve": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<{ note?: string }>;
      responses: { 200: Json<S["AssessmentDetail"]>; default: ProblemResponse };
    };
  }>;
  "/assessments/{id}/mark-reviewed": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<{ note?: string }>;
      responses: { 200: Json<S["AssessmentDetail"]>; default: ProblemResponse };
    };
  }>;
  "/assessments/{id}/send-back": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<{ note: string }>;
      responses: { 200: Json<S["AssessmentDetail"]>; default: ProblemResponse };
    };
  }>;
  "/assessments/{id}/withdraw": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      /** `reason`: at least 5 characters. */
      requestBody: JsonBody<{ reason: string }>;
      responses: { 200: Json<S["AssessmentDetail"]>; default: ProblemResponse };
    };
  }>;
  "/assessments/{id}/republish": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      /** `reason`: at least 5 characters. */
      requestBody: JsonBody<{ reason: string }>;
      /** The response is the NEW published assessment (a different `id`). */
      responses: { 200: Json<S["AssessmentDetail"]>; default: ProblemResponse };
    };
  }>;
  /** Sets or clears `publish_hold` on a published row. */
  "/assessments/{id}/hold": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      /** `reason`: at least 5 characters. */
      requestBody: JsonBody<{ hold: boolean; reason: string }>;
      responses: { 200: Json<S["AssessmentDetail"]>; default: ProblemResponse };
    };
  }>;

  // ── Claims ──────────────────────────────────────────────────────────────
  "/claims": PathItem<{
    post: {
      parameters: NoParams;
      requestBody: JsonBody<S["ManualClaimRequest"]>;
      responses: { 201: Json<S["Claim"]>; default: ProblemResponse };
    };
  }>;
  /** Claims rejected as `wrong_subject` in the last `days` days (1–365, default 30). */
  "/claims/rejected-subject": PathItem<{
    get: {
      parameters: QueryOnly<Page & { days?: number }>;
      requestBody?: never;
      responses: { 200: Json<S["RejectedSubjectPage"]>; default: ProblemResponse };
    };
  }>;
  "/claims/{id}": PathItem<{
    get: {
      parameters: PathOnly<{ id: string }>;
      requestBody?: never;
      responses: { 200: Json<S["ClaimDetail"]>; default: ProblemResponse };
    };
  }>;
  "/claims/{id}/review": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<S["ClaimReviewRequest"]>;
      /** 201 carries the NEW claim when `corrected` was sent with `approved`. */
      responses: { 200: Json<S["Claim"]>; 201: Json<S["Claim"]>; default: ProblemResponse };
    };
  }>;
  "/claims/{id}/translation-flag": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<{ wrong: boolean; note?: string }>;
      responses: { 200: Json<S["Claim"]>; default: ProblemResponse };
    };
  }>;
  "/claims/{id}/reclassify": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<{
        claim_type: S["ClaimType"];
        polarity: S["Polarity"];
        note: string;
      }>;
      /** The NEW reviewer-authored claim; the old one is rejected. */
      responses: { 201: Json<S["Claim"]>; default: ProblemResponse };
    };
  }>;
  "/documents/{doc_id}/claims/reject": PathItem<{
    post: {
      parameters: PathOnly<{ doc_id: string }>;
      requestBody: JsonBody<{ reason_code: S["RejectReasonCode"]; note: string }>;
      responses: { 200: Json<S["BulkRejectResult"]>; default: ProblemResponse };
    };
  }>;

  // ── Documents and snapshots ─────────────────────────────────────────────
  /** Manual upload: JSON with the file as standard base64 (at most 25 MiB decoded). */
  "/documents": PathItem<{
    post: {
      parameters: NoParams;
      requestBody: JsonBody<S["ManualUploadRequest"]>;
      /** 409 when the same body is already stored for the URL. */
      responses: { 201: Json<S["ManualUploadResult"]>; default: ProblemResponse };
    };
  }>;
  "/documents/{doc_id}": PathItem<{
    get: {
      parameters: PathOnly<{ doc_id: string }>;
      requestBody?: never;
      responses: { 200: Json<S["Document"]>; default: ProblemResponse };
    };
  }>;
  "/documents/{doc_id}/chunks/{chunk_id}": PathItem<{
    get: {
      /** `highlight=<claim id>`: only that claim's quote becomes a claim segment. */
      parameters: PathAndQuery<{ doc_id: string; chunk_id: string }, { highlight?: string }>;
      requestBody?: never;
      responses: { 200: Json<S["ChunkSegments"]>; default: ProblemResponse };
    };
  }>;
  /** Sanitised HTML for a sandboxed iframe (at most 8 MiB of the body). 410 when the snapshot is gone. */
  "/documents/{doc_id}/snapshot/rendered": PathItem<{
    get: {
      parameters: PathOnly<{ doc_id: string }>;
      requestBody?: never;
      responses: {
        200: { headers: Hdrs; content: { "text/html": string } };
        default: ProblemResponse;
      };
    };
  }>;
  "/documents/{doc_id}/snapshot/raw": PathItem<{
    get: {
      parameters: PathOnly<{ doc_id: string }>;
      requestBody?: never;
      responses: {
        200: { headers: Hdrs; content: { "text/plain": string } };
        default: ProblemResponse;
      };
    };
  }>;
  "/documents/{doc_id}/snapshot/verify": PathItem<{
    get: {
      parameters: PathOnly<{ doc_id: string }>;
      requestBody?: never;
      responses: { 200: Json<S["SnapshotVerify"]>; default: ProblemResponse };
    };
  }>;

  // ── Spot checks ─────────────────────────────────────────────────────────
  "/spot-checks": PathItem<{
    get: {
      /** `pending=true`: unanswered and unexpired; `false`: the others; absent: all. */
      parameters: QueryOnly<Page & { pending?: boolean }>;
      requestBody?: never;
      responses: { 200: Json<S["SpotCheckPage"]>; default: ProblemResponse };
    };
  }>;
  "/spot-checks/{id}/answer": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<S["SpotCheckAnswerRequest"]>;
      responses: { 200: Json<S["SpotCheckAnswered"]>; default: ProblemResponse };
    };
  }>;

  // ── Models ──────────────────────────────────────────────────────────────
  "/models": PathItem<{
    get: {
      /** Not paged: at most 200 rows, `next_cursor` is always null. */
      parameters: QueryOnly<{ status?: S["ModelStatus"] }>;
      requestBody?: never;
      responses: { 200: Json<S["ModelVersionPage"]>; default: ProblemResponse };
    };
  }>;
  "/models/{version}": PathItem<{
    get: {
      parameters: PathOnly<{ version: string }>;
      requestBody?: never;
      responses: { 200: Json<S["ModelDetail"]>; default: ProblemResponse };
    };
  }>;
  /** Admin, step-up. */
  "/models/{version}/approve": PathItem<{
    post: {
      parameters: IfMatch<{ version: string }>;
      requestBody: JsonBody<{ note?: string }>;
      responses: { 200: Json<S["ModelDetail"]>; default: ProblemResponse };
    };
  }>;
  /** Admin, step-up. */
  "/models/{version}/reject": PathItem<{
    post: {
      parameters: IfMatch<{ version: string }>;
      requestBody: JsonBody<{ note: string }>;
      responses: { 200: Json<S["ModelDetail"]>; default: ProblemResponse };
    };
  }>;

  // ── Merges ──────────────────────────────────────────────────────────────
  "/merge-candidates": PathItem<{
    get: {
      /** Default `pending`; `all` lists every status. */
      parameters: QueryOnly<Page & { status?: S["MergeStatus"] | "all" }>;
      requestBody?: never;
      responses: { 200: Json<S["MergeCandidatePage"]>; default: ProblemResponse };
    };
  }>;
  "/merge-candidates/{id}/decide": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<{
        decision: "merged" | "distinct" | "deferred";
        survivor_id?: string;
        note?: string;
      }>;
      responses: { 200: Json<S["MergeDecisionResult"]>; default: ProblemResponse };
    };
  }>;
  "/merges/{merge_log_id}/undo": PathItem<{
    post: {
      parameters: PathOnly<{ merge_log_id: string }>;
      /** `reason`: at least 5 characters. */
      requestBody: JsonBody<{ reason: string }>;
      responses: { 200: Json<S["MergeUndoResult"]>; default: ProblemResponse };
    };
  }>;

  // ── Disputes and tips ───────────────────────────────────────────────────
  "/disputes": PathItem<{
    get: {
      /** `status`: one status or several separated by commas; absent: all. */
      parameters: QueryOnly<Page & { status?: string; overdue?: boolean }>;
      requestBody?: never;
      responses: { 200: Json<S["DisputePage"]>; default: ProblemResponse };
    };
  }>;
  "/disputes/{id}": PathItem<{
    get: {
      parameters: PathOnly<{ id: string }>;
      requestBody?: never;
      responses: { 200: Json<S["DisputeDetail"]>; default: ProblemResponse };
    };
  }>;
  /** Step-up; reviewers only for disputes they handle. */
  "/disputes/{id}/reveal-contact": PathItem<{
    post: {
      parameters: PathOnly<{ id: string }>;
      /** `reason`: at least 5 characters. */
      requestBody: JsonBody<{ reason: string }>;
      responses: { 200: Json<{ email: string }>; default: ProblemResponse };
    };
  }>;
  "/disputes/{id}/transition": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<S["DisputeTransitionRequest"]>;
      responses: { 200: Json<S["DisputeDetail"]>; default: ProblemResponse };
    };
  }>;
  "/tips": PathItem<{
    get: {
      /** Default `new`; `all` lists every status. */
      parameters: QueryOnly<Page & { status?: S["TipStatus"] | "all" }>;
      requestBody?: never;
      responses: { 200: Json<S["TipPage"]>; default: ProblemResponse };
    };
  }>;
  "/tips/{id}/triage": PathItem<{
    post: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<{
        decision: "accept" | "discard";
        entity_id?: string;
        note?: string;
      }>;
      responses: { 200: Json<S["TipTriageResult"]>; default: ProblemResponse };
    };
  }>;
  "/tips/bulk-discard": PathItem<{
    post: {
      parameters: NoParams;
      /** 1–200 IDs. */
      requestBody: JsonBody<{ ids: string[]; note: string }>;
      responses: { 200: Json<{ discarded: number }>; default: ProblemResponse };
    };
  }>;

  // ── Configuration data ──────────────────────────────────────────────────
  "/lexicon": PathItem<{
    get: {
      parameters: QueryOnly<Page & { lang?: string; category?: string; active?: boolean }>;
      requestBody?: never;
      responses: { 200: Json<S["LexiconPage"]>; default: ProblemResponse };
    };
    /** Admins create a term; a reviewer's term is created inactive (a proposal). */
    post: {
      parameters: NoParams;
      requestBody: JsonBody<S["LexiconTermCreate"]>;
      responses: { 201: Json<S["LexiconTerm"]>; default: ProblemResponse };
    };
  }>;
  "/lexicon/{id}": PathItem<{
    patch: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<S["LexiconTermPatch"]>;
      responses: { 200: Json<S["LexiconTerm"]>; default: ProblemResponse };
    };
  }>;
  /** Publishes every draft as the next lexicon version. 409 `no_drafts`. */
  "/lexicon/publish": PathItem<{
    post: {
      parameters: NoParams;
      requestBody?: never;
      responses: { 200: Json<S["LexiconPublishResult"]>; default: ProblemResponse };
    };
  }>;
  /** How many chunks ONE term would match, with samples. Reads only. */
  "/lexicon/dry-run": PathItem<{
    post: {
      parameters: NoParams;
      /** `term`: at least 2 characters. */
      requestBody: JsonBody<{ term: string }>;
      responses: { 200: Json<S["LexiconDryRun"]>; default: ProblemResponse };
    };
  }>;
  "/source-domains": PathItem<{
    get: {
      /** `q`: substring of the domain. */
      parameters: QueryOnly<Page & { reputation?: S["Reputation"]; q?: string }>;
      requestBody?: never;
      responses: { 200: Json<S["SourceDomainPage"]>; default: ProblemResponse };
    };
  }>;
  /** Saves at once (there is no dry run); the response carries the affected counts. */
  "/source-domains/{domain}": PathItem<{
    patch: {
      parameters: IfMatch<{ domain: string }>;
      requestBody: JsonBody<S["SourceDomainPatch"]>;
      responses: { 200: Json<S["SourceDomainPatchResult"]>; default: ProblemResponse };
    };
  }>;
  "/source-domains/{domain}/rescore": PathItem<{
    post: {
      parameters: PathOnly<{ domain: string }>;
      requestBody?: never;
      responses: { 202: Json<S["SourceDomainRescoreResult"]>; default: ProblemResponse };
    };
  }>;

  // ── Staff, audit, jobs ──────────────────────────────────────────────────
  "/staff": PathItem<{
    get: {
      parameters: NoParams;
      requestBody?: never;
      responses: { 200: Json<S["StaffPage"]>; default: ProblemResponse };
    };
    /** Step-up. 409 when the subject already exists. */
    post: {
      parameters: NoParams;
      requestBody: JsonBody<{
        oidc_sub: string;
        email?: string;
        display_name?: string;
        role: S["Role"];
      }>;
      responses: { 201: Json<S["StaffUser"]>; default: ProblemResponse };
    };
  }>;
  /** Step-up. */
  "/staff/{id}": PathItem<{
    patch: {
      parameters: IfMatch<{ id: string }>;
      requestBody: JsonBody<{ role?: S["Role"]; active?: boolean }>;
      responses: { 200: Json<S["StaffUser"]>; default: ProblemResponse };
    };
  }>;
  "/audit": PathItem<{
    get: {
      parameters: QueryOnly<{
        /** Exact actor: `staff:<id>`, `system:<component>` or `public`. */
        actor?: string;
        /** Exact action, or an area prefix (`claim` matches `claim.*`). */
        action?: string;
        target_type?: string;
        target_id?: string;
        entity_id?: string;
        /** RFC 3339 time or `YYYY-MM-DD`. */
        from?: string;
        to?: string;
        /** Default 50, at most 200. */
        limit?: number;
        cursor?: string;
      }>;
      requestBody?: never;
      responses: { 200: Json<S["AuditPage"]>; default: ProblemResponse };
    };
  }>;
  "/audit/verify": PathItem<{
    get: {
      parameters: NoParams;
      requestBody?: never;
      responses: { 200: Json<S["AuditVerify"]>; default: ProblemResponse };
    };
  }>;
  /** JSON Lines download, oldest first, ending in a `{trailer, rows, last_id}` line. */
  "/audit/export": PathItem<{
    get: {
      parameters: QueryOnly<{ from?: string; to?: string }>;
      requestBody?: never;
      responses: {
        200: { headers: Hdrs; content: { "application/x-ndjson": string } };
        default: ProblemResponse;
      };
    };
  }>;
  /** Read-only: queue depths and the newest jobs of one status (default `dead`). */
  "/jobs": PathItem<{
    get: {
      /** `limit`: default 50, at most 200. Not paged. */
      parameters: QueryOnly<{ status?: S["JobState"]; kind?: string; limit?: number }>;
      requestBody?: never;
      responses: { 200: Json<S["JobsOverview"]>; default: ProblemResponse };
    };
  }>;
}

export type webhooks = Record<string, never>;

export interface components {
  schemas: {
    // ── Errors ────────────────────────────────────────────────────────────
    /** RFC 9457 problem document (crates/bb-api/src/error.rs). */
    Problem: {
      /** `/problems/<slug>` or `https://<host>/problems/<slug>`. */
      type: string;
      title: string;
      status: number;
      detail?: string;
      /**
       * Machine code, when the handler sets one (`reauth_required`, `locked`,
       * `rescore_pending`, `permission_denied`, …); else the slug of `type`.
       */
      code?: string;
      /** 422 only. */
      errors?: components["schemas"]["FieldError"][];
      /** 409 `locked`: the ID of the staff user who holds the lock. */
      locked_by?: string;
      /** 409 `locked`. */
      locked_until?: string;
      /** 412: the item's current ETag. */
      current_etag?: string;
      /** 403 `permission_denied`: the permission name. */
      permission?: string;
      /** 409 `blocking_review_reasons`: the review reasons. */
      reasons?: string[];
      /** 403 `login_denied`: why. */
      reason?: string;
    };
    FieldError: { field: string; code: string; message: string };

    // ── Enumerations (bb_core::enums) ─────────────────────────────────────
    Tier: 0 | 1 | 2 | 3 | 4;
    Role: "admin" | "reviewer" | "viewer";
    EntityKind: "band" | "person" | "label" | "festival" | "release" | "org";
    EntityStatus: "active" | "merged" | "hidden";
    EdgeKind:
      | "member_of"
      | "released_on"
      | "split_with"
      | "played_at"
      | "member_of_org"
      | "collab"
      | "released"
      | "appears_on"
      | "sublabel_of";
    DatePrecision: "day" | "month" | "year" | "unknown";
    EffectiveSource: "event" | "published" | "first_seen";
    ClaimType:
      | "self_identification"
      | "lyrics"
      | "imagery"
      | "statement"
      | "member_org_membership"
      | "conviction"
      | "label_affiliation"
      | "festival"
      | "split"
      | "disavowal"
      | "accusation_only"
      | "denial";
    Polarity: "supports" | "refutes" | "neutral";
    Verdict: "supported" | "unsupported" | "wrong_subject" | "unclear";
    ReviewStatus: "pending" | "approved" | "rejected";
    ClaimRole: "decisive" | "supporting" | "context";
    RejectReasonCode:
      | "wrong_subject"
      | "quote_out_of_context"
      | "not_supported"
      | "source_unreliable"
      | "satire_or_fiction"
      | "duplicate"
      | "stale"
      | "other";
    AssessmentStatus:
      | "draft"
      | "in_review"
      | "published"
      | "superseded"
      | "disputed"
      | "withdrawn";
    Reputation: "primary" | "reference" | "journalism" | "research" | "crowd" | "unknown";
    /** `rule_trace.temporal.trajectory` (bb-analysis temporal.rs). */
    Trajectory: "contradicted_disavowal" | "disavowed" | "dormant" | "new" | "active" | "none";
    ChangeCause:
      | "new_evidence"
      | "evidence_removed"
      | "disavowal"
      | "disavowal_contradicted"
      | "review_decision"
      | "association_change"
      | "method_change"
      | "dormancy_noted";
    GpuMode: "inference" | "teacher" | "training";
    ReviewMode: "before" | "after";
    ModelStage: "s1" | "s2" | "s3" | "s4" | "s5" | "s6" | "scorer";
    ModelStatus: "candidate" | "awaiting_approval" | "active" | "retired" | "rejected";
    GateMode: "provisional" | "reviewed";
    DisputeStatus:
      | "open"
      | "investigating"
      | "upheld"
      | "partially_upheld"
      | "rejected"
      | "closed";
    TipStatus: "new" | "triaged" | "ingested" | "discarded";
    MergeStatus: "pending" | "merged" | "distinct" | "deferred";
    SpotCheckStream:
      | "random_t0"
      | "random_t2"
      | "hard_negative"
      | "teacher_disagreement"
      | "consistency_recheck";
    AccessBasis: "robots" | "api_terms" | "dump_licence" | "manual_upload";
    JobState: "ready" | "running" | "done" | "failed" | "dead";

    // ── Shared small objects ──────────────────────────────────────────────
    /** A staff user where the API resolves the name (assessment reviewers, tier history). */
    StaffRef: { id: string; display_name: string | null };
    /** `{id, name, kind, disambiguation, country}`: queue, assessment, dispute, tip. */
    EntityBrief: {
      id: string;
      name: string;
      kind: components["schemas"]["EntityKind"];
      disambiguation: string | null;
      country: string | null;
    };
    /** `{id, name, kind}`. */
    EntityRef: { id: string; name: string; kind: components["schemas"]["EntityKind"] };
    /** `{id, name}`: members and labels of the review bundle. */
    NamedRef: { id: string; name: string };
    ExternalId: {
      source: string;
      external_id: string;
      url: string | null;
      /** Only on `GET /entities/{id}`. */
      asserted_by?: string | null;
    };
    /** 202 of re-analyse and re-score. `job_id` is null when a live job already existed. */
    JobAccepted: { job_id: string | null; already_queued: boolean };
    /** Reviewed and total per effective tier, keyed by the tier as text (`"3"`). */
    TierCounts: { [tier: string]: { total: number; reviewed: number } };
    /** One `review_action` row (`GET /claims/{id}` history). */
    ReviewAction: {
      id: string;
      actor_id: string;
      actor_name: string | null;
      action: string;
      target_type: string;
      target_id: string | null;
      reason: string | null;
      before: { [key: string]: unknown } | null;
      /** Carries `decision` and `reason_code` for claim decisions. */
      after: { [key: string]: unknown } | null;
      dispute_id: string | null;
      at: string;
    };

    // ── Auth ──────────────────────────────────────────────────────────────
    Me: {
      id: string;
      display_name: string | null;
      email: string | null;
      role: components["schemas"]["Role"];
      csrf_token: string;
      /** RFC 3339. */
      login_at: string;
      /** `login_at` + 15 minutes: until when step-up actions are accepted. */
      step_up_until: string;
      /**
       * Names from `auth/permissions.rs`: `view`, `view_audit`, `claim_item`,
       * `review_claim`, `override`, `publish`, `unpublish`, `republish`,
       * `decide_merge`, `undo_merge`, `triage_tip`, `resolve_dispute`,
       * `reveal_contact`, `reanalyse`, `approve_model`, `dismiss_banner`,
       * `propose_lexicon`, `edit_lexicon`, `edit_sources`, `manage_staff`,
       * `export_audit`.
       */
      permissions: string[];
      /** True under the development bypass (no OIDC, no CSRF check). */
      dev_bypass: boolean;
    };

    // ── Dashboard ─────────────────────────────────────────────────────────
    QueueCount: { count: number; oldest_at: string | null };
    DashboardQueues: {
      assessments: components["schemas"]["QueueCount"];
      /** In-review assessments with a first approval, waiting for the second. */
      awaiting_second: number;
      unreviewed_results: components["schemas"]["QueueCount"];
      merge_candidates: components["schemas"]["QueueCount"];
      disputes: components["schemas"]["QueueCount"];
      tips: components["schemas"]["QueueCount"];
      spot_checks: components["schemas"]["QueueCount"];
      model_updates: components["schemas"]["QueueCount"];
      /** Unreviewed published results with the review reason `dormant_ties`. */
      dormant_ties: number;
    };
    Dashboard: {
      queues: components["schemas"]["DashboardQueues"];
      /** Published results per effective tier. */
      review_progress: components["schemas"]["TierCounts"];
      overdue_disputes: number;
      dead_jobs: number;
      rescore_backlog: number;
      analysis_backlog: number;
      gpu_mode: {
        desired: components["schemas"]["GpuMode"];
        actual: components["schemas"]["GpuMode"];
        changed_at: string;
      } | null;
      review_mode: components["schemas"]["ReviewMode"] | null;
      /** Active admins and reviewers. */
      active_reviewers: number;
      revisit_banner: boolean;
      review_backlog: { items: number; oldest_days: number; over_limit_weeks: number };
    };
    ReviewLoadWeek: {
      /** ISO week, `2026-W49`. */
      week: string;
      week_start: string;
      clicks: number;
      minutes_est: number;
      spot_checks_answered: number;
      spot_checks_offered: number;
      /** Only the current (last) week has a backlog figure. */
      backlog: number | null;
      oldest_backlog_days: number | null;
    };
    ReviewLoad: {
      /** Oldest week first. */
      weeks: components["schemas"]["ReviewLoadWeek"][];
      trigger: { over_limit_weeks: number; banner: boolean };
      limits: { items: number; days: number };
    };

    // ── Queue and results map ─────────────────────────────────────────────
    AssessmentQueueItem: {
      assessment_id: string;
      entity: components["schemas"]["EntityBrief"];
      proposed_tier: components["schemas"]["Tier"];
      published_tier: components["schemas"]["Tier"] | null;
      created_at: string;
      awaiting_second: boolean;
      /** Staff ID of the first approver. */
      first_approved_by: string | null;
      /** Staff ID of the lock holder; null when not locked (or the lock expired). */
      locked_by: string | null;
      locked_until: string | null;
      has_open_dispute: boolean;
      review_priority: number;
      /** ETag of the assessment. */
      etag: string;
    };
    AssessmentQueuePage: {
      items: components["schemas"]["AssessmentQueueItem"][];
      next_cursor: string | null;
    };
    ResultRow: {
      entity_id: string;
      name: string;
      kind: components["schemas"]["EntityKind"];
      country: string | null;
      /** Effective tier. */
      tier: components["schemas"]["Tier"];
      confidence: number;
      /** `assessment.score`. */
      p: number | null;
      reviewed: boolean;
      overridden: boolean;
      review_reasons: string[];
      /** Has a review reason other than `tier_requires_review`. */
      blocking: boolean;
      from_unreviewed: boolean;
      trajectory: components["schemas"]["Trajectory"] | null;
      last_change_cause: components["schemas"]["ChangeCause"] | null;
      assessment_id: string;
      scored_at: string;
      /** The published row, or the newest one in review when nothing is published. */
      status: "published" | "in_review";
    };
    ResultsPage: {
      items: components["schemas"]["ResultRow"][];
      next_cursor: string | null;
      /** Only on the first page (no `cursor`). */
      summary?: components["schemas"]["TierCounts"];
    };
    ClaimLock: { locked_until: string };

    // ── Entities ──────────────────────────────────────────────────────────
    EntityAlias: {
      id: string;
      alias: string;
      kind: string | null;
      lang: string | null;
      script: string | null;
      source: string | null;
      ambiguous: boolean;
    };
    EntityEdge: {
      id: string;
      kind: components["schemas"]["EdgeKind"];
      /** True when this entity is the source of the edge. */
      outgoing: boolean;
      start_date: string | null;
      end_date: string | null;
      source: string | null;
      other: components["schemas"]["EntityRef"];
    };
    MergeLogEntry: {
      /** The `merge_log_id` of `POST /merges/{merge_log_id}/undo`. */
      id: string;
      op: string;
      survivor_id: string;
      merged_id: string;
      /** Audit actor string, e.g. `staff:<id>`. */
      actor: string;
      at: string;
      undone_at: string | null;
    };
    /** An assessment as listed on `GET /entities/{id}`. No ETag: read `GET /assessments/{id}` before acting. */
    AssessmentSummary: {
      id: string;
      status: components["schemas"]["AssessmentStatus"];
      tier: components["schemas"]["Tier"];
      override_tier: components["schemas"]["Tier"] | null;
      effective_tier: components["schemas"]["Tier"];
      confidence: number;
      /** Staff IDs. */
      reviewed_by: string | null;
      second_reviewed_by: string | null;
      change_cause: components["schemas"]["ChangeCause"] | null;
      publish_hold: boolean;
      created_at: string;
      published_at: string | null;
      superseded_at: string | null;
    };
    EntityDisputeRef: {
      id: string;
      public_ref: string;
      status: components["schemas"]["DisputeStatus"];
      sla_due_at: string | null;
      /** Not in the review bundle. */
      created_at?: string;
    };
    EntityTipRef: {
      id: string;
      url: string | null;
      status: components["schemas"]["TipStatus"];
      created_at: string;
    };
    Entity: {
      id: string;
      kind: components["schemas"]["EntityKind"];
      name: string;
      disambiguation: string | null;
      country: string | null;
      begin_year: number | null;
      end_year: number | null;
      status: components["schemas"]["EntityStatus"];
      merged_into: string | null;
      in_scope: boolean;
      search_demand: number;
      last_crawled_at: string | null;
      last_analysed_at: string | null;
      created_at: string;
      updated_at: string;
      etag: string;
      aliases: components["schemas"]["EntityAlias"][];
      external_ids: components["schemas"]["ExternalId"][];
      /** At most 500. */
      edges: components["schemas"]["EntityEdge"][];
      /** Newest first. */
      merge_history: components["schemas"]["MergeLogEntry"][];
      /** Every status, newest first. */
      assessments: components["schemas"]["AssessmentSummary"][];
      /** Every dispute that is not `closed`. */
      open_disputes: components["schemas"]["EntityDisputeRef"][];
      /** Tips in `new` or `triaged`. */
      tips: components["schemas"]["EntityTipRef"][];
    };
    EntityPatch: {
      /** At most 200 characters. */
      disambiguation?: string;
      in_scope?: boolean;
      status?: "active" | "hidden";
      note?: string;
    };
    TierHistoryEntry: {
      /** `published_at`; null for rows that were never published. */
      from: string | null;
      to: string | null;
      tier: components["schemas"]["Tier"];
      overridden: boolean;
      change_cause: components["schemas"]["ChangeCause"] | null;
      note: string | null;
      assessment_id: string;
      status: components["schemas"]["AssessmentStatus"];
      created_at: string;
      withdrawn_reason: string | null;
      reviewed_by: components["schemas"]["StaffRef"] | null;
    };

    // ── Assessments and the review bundle ─────────────────────────────────
    /** ASSUMED: one entry of `rule_trace.rules` (JSONB written by bb-analysis rules.rs). */
    RuleEntry: {
      id: string;
      fired: boolean;
      variant?: string;
      inputs?: { [key: string]: unknown };
      effect?: { [key: string]: unknown };
      claims?: string[];
      why_not?: string;
    };
    /** ASSUMED: one entry of `rule_trace.association` (bb-analysis graph.rs). */
    AssociationContribution: {
      /** Entity ID of the neighbour. */
      neighbour: string;
      name?: string;
      kind?: components["schemas"]["EntityKind"];
      relation: string;
      edge_ids?: string[];
      tier?: components["schemas"]["Tier"];
      w?: number;
      rho?: number;
      hop?: number;
      contribution?: number;
      year?: number | null;
      from_unreviewed?: boolean;
    };
    /** ASSUMED (bb-analysis temporal.rs). */
    DatedRef: {
      date: string;
      precision: components["schemas"]["DatePrecision"];
      claim_id: string;
    };
    /** ASSUMED: `rule_trace.temporal` (bb-analysis temporal.rs, `public_json`). */
    Temporal: {
      latest_support: components["schemas"]["DatedRef"] | null;
      earliest_support?: components["schemas"]["DatedRef"] | null;
      latest_refute: components["schemas"]["DatedRef"] | null;
      by_year?: { year: number; supports: number; refutes: number }[];
      recent_activity?: { docs_last_24m: number; releases_last_24m: number };
      dormant: boolean;
      members_departed?: boolean;
      trajectory: components["schemas"]["Trajectory"];
    };
    /**
     * ASSUMED: `assessment.rule_trace` is passed through as stored. The API
     * itself reads `rules`, `review_reasons`, `association[].neighbour`,
     * `association[].from_unreviewed` and `temporal.trajectory`; every key may
     * be absent on old rows.
     */
    RuleTrace: {
      rules?: components["schemas"]["RuleEntry"][];
      review_reasons?: string[];
      association?: components["schemas"]["AssociationContribution"][];
      temporal?: components["schemas"]["Temporal"];
      /** Names persons; console only. */
      temporal_internal?: {
        implicated_members?: { person_id: string; left_year: number | null; claim_ids: string[] }[];
      };
      confidence_terms?: { [key: string]: number };
      fingerprint?: string;
      [key: string]: unknown;
    };
    /** ASSUMED (bb-analysis lifecycle.rs). */
    CoverageSource: {
      source: string;
      documents: number;
      languages?: string[];
      last_fetched_at: string | null;
    };
    /** ASSUMED: `assessment.coverage` is passed through as stored (bb-analysis lifecycle.rs). */
    Coverage: {
      sources_checked: components["schemas"]["CoverageSource"][];
      sources_not_checked: string[];
      documents_total: number;
      analysed_at: string;
      unused_leads?: number;
    };
    /** One assessment (`assessment_json_sql`), as in the review bundle. */
    Assessment: {
      id: string;
      entity_id: string;
      run_id: string | null;
      status: components["schemas"]["AssessmentStatus"];
      /** Tier from rules and scorer. */
      tier: components["schemas"]["Tier"];
      model_tier: components["schemas"]["Tier"] | null;
      override_tier: components["schemas"]["Tier"] | null;
      override_reason: string | null;
      effective_tier: components["schemas"]["Tier"];
      score: number | null;
      confidence: number;
      features: { [name: string]: unknown };
      rule_trace: components["schemas"]["RuleTrace"];
      /** Template summary with `[c:<claim_id>]` markers. */
      summary: string | null;
      coverage: components["schemas"]["Coverage"] | null;
      ruleset_version: number | string | null;
      scorer_version: string | null;
      summary_version: number | string | null;
      model_versions: { [stage: string]: string } | null;
      change_cause: components["schemas"]["ChangeCause"] | null;
      change_note: string | null;
      publish_hold: boolean;
      withdrawn_reason: string | null;
      /** First (or only) approver. */
      reviewed_by: components["schemas"]["StaffRef"] | null;
      second_reviewed_by: components["schemas"]["StaffRef"] | null;
      awaiting_second: boolean;
      published_at: string | null;
      superseded_at: string | null;
      created_at: string;
      updated_at: string;
      etag: string;
    };
    AssessmentCitedClaim: {
      claim_id: string;
      role: components["schemas"]["ClaimRole"];
      claim_type: components["schemas"]["ClaimType"];
      polarity: components["schemas"]["Polarity"];
      review_status: components["schemas"]["ReviewStatus"];
      quote: string;
    };
    /** `GET /assessments/{id}` and the response of every assessment action. */
    AssessmentDetail: components["schemas"]["Assessment"] & {
      entity: components["schemas"]["EntityBrief"];
      claims: components["schemas"]["AssessmentCitedClaim"][];
    };
    /** ASSUMED: `claim.verify_scores` is passed through as stored (bb-analysis s5_verify.rs). */
    VerifyScores: {
      /** The templated sentence S5 tested. */
      hypothesis?: string;
      p_entail?: number;
      p_neutral?: number;
      p_contra?: number;
      /** S4 subject distribution. */
      s4?: { yes: number; no: number; cannot_tell: number };
    };
    ClaimSource: {
      url: string;
      domain: string;
      title: string | null;
      language: string | null;
      published_at: string | null;
      fetched_at: string;
      first_seen_at: string;
      reputation: components["schemas"]["Reputation"];
      weight: number;
      independence_group: string;
      enabled: boolean;
    };
    /** One claim (`claim_json_sql`). */
    Claim: {
      id: string;
      run_id: string | null;
      subject_entity_id: string;
      claim_type: components["schemas"]["ClaimType"];
      polarity: components["schemas"]["Polarity"];
      quote: string;
      quote_lang: string;
      /**
       * Machine translation; null when there is none or after a reviewer
       * flagged it wrong (`POST /claims/{id}/translation-flag`).
       */
      translation: string | null;
      event_date: string | null;
      event_precision: components["schemas"]["DatePrecision"] | null;
      effective_date: string | null;
      effective_precision: components["schemas"]["DatePrecision"] | null;
      effective_source: components["schemas"]["EffectiveSource"] | null;
      doc_id: string;
      chunk_id: string;
      /** UTF-8 byte offsets into the chunk text. */
      quote_start: number;
      quote_end: number;
      attributed_to: string | null;
      related_entity_id: string | null;
      /** Calibrated S3 probability; null for reviewer-authored claims. */
      extract_confidence: number | null;
      verdict: components["schemas"]["Verdict"] | null;
      verify_scores: components["schemas"]["VerifyScores"] | null;
      review_status: components["schemas"]["ReviewStatus"];
      /** Staff ID. */
      reviewed_by: string | null;
      reviewed_at: string | null;
      review_note: string | null;
      public_hidden: boolean;
      /** `{"s1": …, "hyp": …}` or `{"author": "human"}`. */
      model_versions: { [stage: string]: string } | null;
      human_authored: boolean;
      created_at: string;
      etag: string;
      related_entity: components["schemas"]["EntityRef"] | null;
      source: components["schemas"]["ClaimSource"];
    };
    /** A claim in the review bundle: with its role in the bundle's assessment. */
    BundleClaim: components["schemas"]["Claim"] & {
      /** `assessment_claim.role`; null when the assessment does not cite the claim. */
      role: components["schemas"]["ClaimRole"] | null;
    };
    /** `GET /claims/{id}`. */
    ClaimDetail: components["schemas"]["Claim"] & {
      /** The chunk split around the quote; null when the offsets no longer fit. */
      context: {
        before: string;
        quote: string;
        after: string;
        heading_path: string | null;
      } | null;
      /** Review actions on the claim, newest first (at most 50). */
      history: components["schemas"]["ReviewAction"][];
    };
    RejectedSubjectPage: {
      items: (components["schemas"]["Claim"] & { rejected_at: string; rejected_by: string })[];
      next_cursor: string | null;
    };
    BulkRejectResult: { rejected: number; claim_ids: string[]; entities: number };
    ReviewEntity: {
      id: string;
      kind: components["schemas"]["EntityKind"];
      name: string;
      disambiguation: string | null;
      country: string | null;
      begin_year: number | null;
      end_year: number | null;
      status: components["schemas"]["EntityStatus"];
      in_scope: boolean;
      search_demand: number;
      etag: string;
      external_ids: components["schemas"]["ExternalId"][];
      /** Shown to the reviewer only; never on the public page (G-12). */
      members: components["schemas"]["NamedRef"][];
      labels: components["schemas"]["NamedRef"][];
      /** Number of other active entities with the same name and kind. */
      same_name_entities: number;
    };
    /** One association neighbour of the bundle's assessment. */
    ReviewNeighbour: {
      /** The `rule_trace.association` entry as stored. */
      contribution: components["schemas"]["AssociationContribution"];
      entity: components["schemas"]["EntityRef"] | null;
      /** The neighbour's published effective tier. */
      tier: components["schemas"]["Tier"] | null;
      /** Whether the neighbour's published result is reviewed; null when it has none. */
      reviewed: boolean | null;
    };
    ReviewBundle: {
      entity: components["schemas"]["ReviewEntity"];
      /** Newest draft or in-review assessment, else the published one; null when there is none. */
      assessment: components["schemas"]["Assessment"] | null;
      /** The currently public row (may be the same row as `assessment`). */
      published: {
        id: string;
        effective_tier: components["schemas"]["Tier"];
        reviewed: boolean;
        published_at: string | null;
        publish_hold: boolean;
      } | null;
      /** Every claim about the entity, keyed by claim type. */
      claims: { [claim_type: string]: components["schemas"]["BundleClaim"][] };
      neighbours: components["schemas"]["ReviewNeighbour"][];
      rescore_pending: boolean;
      analysis_pending: boolean;
      /** The unexpired soft lock, whoever holds it. */
      lock: { staff_user_id: string; locked_until: string } | null;
      /** Disputes in `open` or `investigating`. */
      open_disputes: components["schemas"]["EntityDisputeRef"][];
    };
    ClaimReviewRequest: {
      decision: "approved" | "rejected";
      /** Required with `rejected`. */
      reason_code?: components["schemas"]["RejectReasonCode"];
      /** Required for `stale`, `other`, and when changing an earlier decision. */
      note?: string;
      /** Only with `approved`: reclassifies (201 with the new claim). */
      corrected?: {
        claim_type: components["schemas"]["ClaimType"];
        polarity: components["schemas"]["Polarity"];
      };
    };
    ManualClaimRequest: {
      subject_entity_id: string;
      chunk_id: string;
      /** UTF-8 byte offsets into the chunk text, on character boundaries. */
      quote_start: number;
      quote_end: number;
      claim_type: components["schemas"]["ClaimType"];
      polarity: components["schemas"]["Polarity"];
      /** `YYYY-MM-DD`. */
      event_date?: string;
      event_precision?: components["schemas"]["DatePrecision"];
      attributed_to?: string;
      related_entity_id?: string;
      note: string;
    };

    // ── Spot checks ───────────────────────────────────────────────────────
    SpotCheckEntity: components["schemas"]["EntityBrief"] & {
      begin_year: number | null;
      end_year: number | null;
      /** Published effective tier. */
      tier: components["schemas"]["Tier"] | null;
      coverage: components["schemas"]["Coverage"] | null;
    };
    /** Present for items that come from a teacher label row; else null. */
    SpotCheckPayload: {
      train_label_id: string;
      chunk_id: string | null;
      teacher_version: string | null;
      /** ASSUMED: `train_label.payload`, passed through as stored. */
      label: unknown;
      /** ASSUMED: `train_label.located`, passed through as stored. */
      located: unknown;
      lang: string | null;
    };
    SpotCheck: {
      id: string;
      stream: components["schemas"]["SpotCheckStream"];
      issued_at: string;
      expires_at: string;
      expired: boolean;
      answered_at: string | null;
      /** The stored answer, once given. */
      answer: { answer: string; claim_id: string | null; note: string | null } | null;
      entity: components["schemas"]["SpotCheckEntity"] | null;
      claim: components["schemas"]["Claim"] | null;
      payload: components["schemas"]["SpotCheckPayload"] | null;
      etag: string;
      /** The values `answer` accepts for this stream. */
      answers: string[];
    };
    SpotCheckPage: {
      items: components["schemas"]["SpotCheck"][];
      next_cursor: string | null;
    };
    SpotCheckAnswerRequest: {
      /** One of the item's `answers`. */
      answer: string;
      /** Stored with the answer; does not change the claim. */
      claim_id?: string;
      note?: string;
    };
    SpotCheckAnswered: { id: string; answer: string; answered_at: string };

    // ── Models ────────────────────────────────────────────────────────────
    /** A model version as listed by `GET /models` (no ETag). */
    ModelVersion: {
      id: string;
      version: string;
      stage: components["schemas"]["ModelStage"];
      status: components["schemas"]["ModelStatus"];
      /**
       * `metrics.gate_mode` / `metrics.provisional` as stored. The gate writes
       * its report under `metrics.gate`, so these are usually null; read
       * `ModelDetail.gate.gate_mode` instead.
       */
      gate_mode: components["schemas"]["GateMode"] | null;
      provisional: boolean | null;
      teacher_version: string | null;
      /** RFC 3339. */
      created_at: string;
      promoted_at: string | null;
      retired_at: string | null;
      /** Staff ID. */
      approved_by: string | null;
    };
    ModelVersionPage: {
      items: components["schemas"]["ModelVersion"][];
      /** Always null. */
      next_cursor: string | null;
    };
    GateCheckStatus: "pass" | "fail" | "needs_approval" | "skipped";
    /** ASSUMED: one check of `metrics.gate.checks` (bb-analysis learning/gate.rs). */
    GateCheck: {
      /** `P1` … `P6`, or `artefact`. */
      id: string;
      status: components["schemas"]["GateCheckStatus"];
      /** Numbers behind the result; free-form. */
      detail: unknown;
    };
    /** ASSUMED: `metrics.gate` as the evaluator stored it (bb-analysis learning/gate.rs). */
    GateReport: {
      version: string;
      stage: string;
      gate_mode: components["schemas"]["GateMode"];
      checks: components["schemas"]["GateCheck"][];
      outcome: "promoted" | "awaiting_approval" | "rejected" | "skipped";
      evaluated_at: string;
    };
    /** `GET /models/{version}` and the response of approve and reject. */
    ModelDetail: components["schemas"]["ModelVersion"] & {
      /** `model_version.metrics` as stored. */
      metrics: { [key: string]: unknown };
      /** `metrics.gate`; null before the gate ran. */
      gate: components["schemas"]["GateReport"] | null;
      /** ASSUMED: `metrics.tier_changes` as stored; `[]` when absent. Nothing defines the item shape. */
      tier_changes: unknown[];
      /** ASSUMED: `metrics.reviewed_disagreements` as stored; `{count: 0, examples: []}` when absent. */
      reviewed_disagreements: { count?: number; examples?: unknown[] };
      data_manifest: unknown;
      /** The active version of the same stage, with its metrics. */
      active: { version: string; metrics: { [key: string]: unknown } } | null;
      etag: string | null;
    };

    // ── Documents ─────────────────────────────────────────────────────────
    DocumentVersion: {
      id: string;
      fetched_at: string;
      /** SHA-256 of the uncompressed body, hex. */
      content_hash: string;
      is_latest: boolean;
      supersedes: string | null;
    };
    ChunkRef: {
      id: string;
      seq: number;
      heading_path: string | null;
      lang: string;
      token_count: number | null;
      /** Number of claims on the chunk. */
      claims: number;
    };
    Document: {
      id: string;
      url: string;
      url_canonical: string;
      domain: string;
      connector: string;
      fetched_at: string;
      http_status: number | null;
      content_type: string | null;
      /** SHA-256 of the uncompressed body, hex. */
      content_hash: string;
      /** Compressed size of the stored snapshot. */
      snapshot_bytes: number | null;
      language: string | null;
      title: string | null;
      published_at: string | null;
      first_seen_at: string;
      robots_ok: boolean | null;
      access_basis: components["schemas"]["AccessBasis"];
      /** Staff ID of the uploader (manual uploads). */
      uploaded_by: string | null;
      parse_status: string | null;
      pinned: boolean;
      supersedes: string | null;
      is_latest: boolean;
      domain_info: {
        reputation: components["schemas"]["Reputation"];
        weight: number;
        independence_group: string;
        enabled: boolean;
      } | null;
      /** Every stored version of the same canonical URL, newest first. */
      versions: components["schemas"]["DocumentVersion"][];
      chunks: components["schemas"]["ChunkRef"][];
      entities: (components["schemas"]["EntityRef"] & { relation: string })[];
      pending_claims: number;
    };
    ChunkSegments: {
      chunk_id: string;
      doc_id: string;
      seq: number;
      lang: string;
      heading_path: string | null;
      /** The segments concatenate to the chunk text. */
      segments: { text: string; claim_id?: string }[];
    };
    SnapshotVerify: { stored_hash: string; computed_hash: string; match: boolean };
    ManualUploadRequest: {
      /** The http(s) URL the document came from. */
      url: string;
      /** The file, standard base64; 1 byte to 25 MiB decoded. */
      content_base64: string;
      content_type?: string;
      title?: string;
      /** BCP 47, at most 16 characters. */
      language?: string;
      /** RFC 3339 time or `YYYY-MM-DD`. */
      published_at?: string;
      entity_id?: string;
      /** Required, at least 5 characters. */
      note: string;
    };
    ManualUploadResult: { doc_id: string; content_hash: string; job_id: string | null };

    // ── Merges ────────────────────────────────────────────────────────────
    MergeSideEdge: {
      kind: components["schemas"]["EdgeKind"];
      outgoing: boolean;
      start_date: string | null;
      other_id: string;
      /** Name of the other entity. */
      other: string;
      other_kind: components["schemas"]["EntityKind"];
    };
    MergeSide: {
      id: string;
      name: string;
      kind: components["schemas"]["EntityKind"];
      disambiguation: string | null;
      country: string | null;
      begin_year: number | null;
      end_year: number | null;
      status: components["schemas"]["EntityStatus"];
      created_at: string;
      external_ids: components["schemas"]["ExternalId"][];
      aliases: string[];
      published_tier: components["schemas"]["Tier"] | null;
      /** At most 200. Members, labels and releases are edges of this list. */
      edges: components["schemas"]["MergeSideEdge"][];
    };
    MergeCandidate: {
      id: string;
      score: number;
      features: { [name: string]: unknown };
      status: components["schemas"]["MergeStatus"];
      /** Staff ID. */
      decided_by: string | null;
      decided_at: string | null;
      created_at: string;
      a: components["schemas"]["MergeSide"];
      b: components["schemas"]["MergeSide"];
      etag: string;
    };
    MergeCandidatePage: {
      items: components["schemas"]["MergeCandidate"][];
      next_cursor: string | null;
    };
    MergeDecisionResult:
      | { status: "merged"; merge_log_id: string; survivor_id: string; reanalysis_queued: boolean }
      | { status: "distinct" }
      | { status: "deferred" };
    MergeUndoResult: { status: "undone"; survivor_id: string; restored_id: string };

    // ── Disputes and tips ─────────────────────────────────────────────────
    /** One dispute (`dispute_json_sql`). Never carries contact data. */
    DisputeListItem: {
      id: string;
      public_ref: string;
      entity_id: string;
      entity: components["schemas"]["EntityBrief"];
      assessment_id: string | null;
      claim_ids: string[];
      claimant_role: "band_member" | "representative" | "third_party";
      category: string | null;
      has_contact: boolean;
      status: components["schemas"]["DisputeStatus"];
      sla_due_at: string | null;
      statutory_due_at: string | null;
      /** Staff IDs. */
      handled_by: string | null;
      resolved_by: string | null;
      reply_sent_at: string | null;
      resolution: string | null;
      resolution_public: string | null;
      created_at: string;
      updated_at: string;
      resolved_at: string | null;
      overdue: boolean;
      /** `none` once resolved; `amber` from day 10; `red` once `sla_due_at` has passed. */
      sla_state: "none" | "green" | "amber" | "red";
      etag: string;
    };
    DisputePage: {
      items: components["schemas"]["DisputeListItem"][];
      next_cursor: string | null;
    };
    DisputeClaim: {
      id: string;
      claim_type: components["schemas"]["ClaimType"];
      polarity: components["schemas"]["Polarity"];
      quote: string;
      review_status: components["schemas"]["ReviewStatus"];
      doc_id: string;
      chunk_id: string;
    };
    /** One `review_action` on the disputed entity since the dispute was opened. */
    DisputeTimelineEntry: {
      id: string;
      actor_id: string;
      action: string;
      target_type: string;
      target_id: string | null;
      reason: string | null;
      at: string;
      /** True when the action was taken for this dispute (`X-BB-Dispute`). */
      linked: boolean | null;
    };
    DisputeDetail: components["schemas"]["DisputeListItem"] & {
      /** The submitter's objection; rendered as text. */
      body: string;
      evidence_urls: string[];
      assessment: {
        id: string;
        status: components["schemas"]["AssessmentStatus"];
        effective_tier: components["schemas"]["Tier"];
        published_at: string | null;
      } | null;
      claims: components["schemas"]["DisputeClaim"][];
      /** Oldest first. */
      timeline: components["schemas"]["DisputeTimelineEntry"][];
    };
    DisputeTransitionRequest: {
      to: components["schemas"]["DisputeStatus"];
      /** Required (at least 10 characters) for `upheld`, `partially_upheld`, `rejected`. */
      resolution?: string;
      /** Shown to the submitter on the status page. */
      resolution_public?: string;
      /** Required `true` to close a dispute that has a contact address. */
      reply_sent?: boolean;
    };
    Tip: {
      id: string;
      entity_id: string | null;
      entity: components["schemas"]["EntityBrief"] | null;
      /** The band name as the submitter typed it. */
      entity_name_text: string | null;
      url: string | null;
      note: string | null;
      status: components["schemas"]["TipStatus"];
      /** Staff ID. */
      triaged_by: string | null;
      created_at: string;
      updated_at: string;
      /** Host of `url`, lower-case, without `www.`. */
      domain: string | null;
      /** Null when the domain is not a known source domain. */
      domain_reputation: components["schemas"]["Reputation"] | null;
      etag: string;
    };
    TipPage: { items: components["schemas"]["Tip"][]; next_cursor: string | null };
    TipTriageResult:
      | { status: "triaged"; job_id: string | null }
      | { status: "discarded" };

    // ── Lexicon and source domains ────────────────────────────────────────
    LexiconTermCreate: {
      term: string;
      /** BCP 47 or `und` (the default). */
      lang?: string;
      category: string;
      /** 0–1, default 1. */
      weight?: number;
      ambiguous?: boolean;
      is_prefix?: boolean;
      notes?: string;
      /** Admins only; a reviewer's term is always created inactive. */
      active?: boolean;
    };
    LexiconTermPatch: Partial<components["schemas"]["LexiconTermCreate"]>;
    LexiconTerm: {
      id: string;
      term: string;
      term_norm: string;
      lang: string;
      category: string;
      weight: number;
      ambiguous: boolean;
      is_prefix: boolean;
      notes: string | null;
      active: boolean;
      lexicon_version: number;
      /** Null until the term was part of a published lexicon version. */
      published_version: number | null;
      /** True when the row differs from the published version. */
      draft: boolean;
      /** True for a reviewer's proposal (never published, inactive). */
      proposal: boolean;
      /** Staff IDs. */
      proposed_by: string | null;
      updated_by: string | null;
      updated_by_name: string | null;
      updated_at: string;
      etag: string;
    };
    LexiconPage: {
      items: components["schemas"]["LexiconTerm"][];
      next_cursor: string | null;
      /** The three fields below are only on the first page (no `cursor`). */
      published_version?: number;
      /** Number of unpublished changes. */
      drafts?: number;
      categories?: string[];
    };
    LexiconPublishResult: {
      /** The lexicon version just published. */
      version: number;
      /** Number of terms published. */
      terms: number;
      job_id: string | null;
    };
    LexiconDryRun: {
      /** Matching chunks, counted up to `capped_at`. */
      chunks: number;
      capped_at: number;
      /** Up to ten; the match is marked `[[…]]` in `context`. Rendered as text. */
      samples: { chunk_id: string; doc_id: string; context: string }[];
    };
    SourceDomain: {
      domain: string;
      reputation: components["schemas"]["Reputation"];
      weight: number;
      independence_group: string;
      min_delay_ms: number;
      strict: boolean;
      breaker_trips: number;
      daily_cap: number | null;
      /** Set while the crawler's circuit breaker blocks the domain. */
      blocked_until: string | null;
      enabled: boolean;
      notes: string | null;
      updated_at: string;
      etag: string;
      documents: number;
      claims_approved: number;
      claims_rejected: number;
      /** At least 10 claim decisions, at least 30 % of them rejections. */
      review_reputation: boolean;
    };
    SourceDomainPage: {
      items: components["schemas"]["SourceDomain"][];
      next_cursor: string | null;
    };
    SourceDomainPatch: {
      reputation?: components["schemas"]["Reputation"];
      /** 0–1. */
      weight?: number;
      independence_group?: string;
      enabled?: boolean;
      /** 0–600000. */
      min_delay_ms?: number;
      notes?: string;
    };
    /** The saved domain, with what a re-score would touch. */
    SourceDomainPatchResult: components["schemas"]["SourceDomain"] & {
      /** Entities with non-rejected claims from the domain. */
      affected_entities: number;
      /** Of those, entities with a published assessment. */
      affected_published: number;
      rescore_offered: boolean;
    };
    SourceDomainRescoreResult: { entities: number; enqueued: number; capped: boolean };

    // ── Staff, audit, jobs ────────────────────────────────────────────────
    StaffUser: {
      id: string;
      oidc_sub: string;
      email: string | null;
      display_name: string | null;
      role: components["schemas"]["Role"];
      active: boolean;
      /** RFC 3339. */
      created_at: string;
      updated_at: string;
      last_login_at: string | null;
      etag: string;
    };
    StaffPage: {
      items: components["schemas"]["StaffUser"][];
      /** Always null. */
      next_cursor: string | null;
    };
    AuditRow: {
      id: number;
      at: string;
      /** `staff:<id>`, `system:<component>` or `public`. */
      actor: string;
      action: string;
      target_type: string | null;
      target_id: string | null;
      payload: { [key: string]: unknown } | null;
      /** Hex. */
      hash: string;
    };
    AuditPage: { items: components["schemas"]["AuditRow"][]; next_cursor: string | null };
    AuditVerify: {
      checked: number;
      ok: boolean;
      first_bad_id: number | null;
      from_id: number;
      last_id: number | null;
    };
    QueueDepth: {
      queue: string;
      /** `ready` jobs due now. */
      ready: number;
      /** `ready` jobs scheduled for later. */
      scheduled: number;
      running: number;
      dead: number;
      /** Age of the oldest due `ready` job, in seconds. */
      oldest_ready_secs: number;
    };
    Job: {
      id: string;
      queue: string;
      kind: string;
      status: components["schemas"]["JobState"];
      priority: number;
      attempts: number;
      max_attempts: number;
      last_error: string | null;
      dedup_key: string | null;
      /** RFC 3339. */
      run_at: string;
      created_at: string;
      finished_at: string | null;
    };
    JobsOverview: {
      queues: components["schemas"]["QueueDepth"][];
      /** The status `jobs` lists. */
      status: components["schemas"]["JobState"];
      /** Newest jobs of that status. */
      jobs: components["schemas"]["Job"][];
    };
  };
  responses: never;
  parameters: never;
  requestBodies: never;
  headers: never;
  pathItems: never;
}

export type $defs = Record<string, never>;
export type operations = Record<string, never>;
