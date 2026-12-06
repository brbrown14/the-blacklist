/**
 * Public API types (`/api/v1`).
 *
 * HAND-WRITTEN MIRROR of docs/06-public-api-web/api-spec.md, in the shape that
 * `openapi-typescript` v7 emits (`paths`, `components["schemas"]`,
 * `operations`). `npm run gen:api` replaces this file with the generated one
 * as soon as `bb-cli openapi export` exists; the schema names used by the app
 * are re-exported from `./types.ts`, so only that file needs adjusting if the
 * generator picks different names.
 *
 * Paths are relative to the server base `/api/v1`.
 */

export interface paths {
  "/bands": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    get: operations["search_bands"];
    put?: never;
    post?: never;
    delete?: never;
    options?: never;
    head?: never;
    patch?: never;
    trace?: never;
  };
  "/bands/{id}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    get: operations["get_band"];
    put?: never;
    post?: never;
    delete?: never;
    options?: never;
    head?: never;
    patch?: never;
    trace?: never;
  };
  "/bands/{id}/evidence": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    get: operations["get_band_evidence"];
    put?: never;
    post?: never;
    delete?: never;
    options?: never;
    head?: never;
    patch?: never;
    trace?: never;
  };
  "/bands/{id}/graph": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    get: operations["get_band_graph"];
    put?: never;
    post?: never;
    delete?: never;
    options?: never;
    head?: never;
    patch?: never;
    trace?: never;
  };
  "/bands/{id}/history": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    get: operations["get_band_history"];
    put?: never;
    post?: never;
    delete?: never;
    options?: never;
    head?: never;
    patch?: never;
    trace?: never;
  };
  "/bands/{id}/request-analysis": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    get?: never;
    put?: never;
    post: operations["request_analysis"];
    delete?: never;
    options?: never;
    head?: never;
    patch?: never;
    trace?: never;
  };
  "/disputes": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    get?: never;
    put?: never;
    post: operations["create_dispute"];
    delete?: never;
    options?: never;
    head?: never;
    patch?: never;
    trace?: never;
  };
  "/disputes/{public_ref}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    get: operations["get_dispute_status"];
    put?: never;
    post?: never;
    delete?: never;
    options?: never;
    head?: never;
    patch?: never;
    trace?: never;
  };
  "/tips": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    get?: never;
    put?: never;
    post: operations["create_tip"];
    delete?: never;
    options?: never;
    head?: never;
    patch?: never;
    trace?: never;
  };
  "/sources/{doc_id}": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    get: operations["get_source"];
    put?: never;
    post?: never;
    delete?: never;
    options?: never;
    head?: never;
    patch?: never;
    trace?: never;
  };
  "/challenge": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    get: operations["get_challenge"];
    put?: never;
    post?: never;
    delete?: never;
    options?: never;
    head?: never;
    patch?: never;
    trace?: never;
  };
  "/meta": {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    get: operations["get_meta"];
    put?: never;
    post?: never;
    delete?: never;
    options?: never;
    head?: never;
    patch?: never;
    trace?: never;
  };
}

export type webhooks = Record<string, never>;

export interface components {
  schemas: {
    /** Public analysis state (W-01). */
    AnalysisState: "published" | "pending" | "none";
    ConfidenceBand: "low" | "medium" | "high";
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
    ClaimRole: "decisive" | "supporting" | "context";
    DatePrecision: "day" | "month" | "year" | "unknown";
    EffectiveSource: "event" | "published" | "first_seen";
    Reputation: "primary" | "reference" | "journalism" | "research" | "crowd" | "unknown";
    /** Persons and releases are never returned as nodes (G-12). */
    NodeKind: "band" | "label" | "festival" | "org";
    /** `shared_members` is the collapsed person-mediated band–band edge. */
    GraphEdgeKind:
      | "released_on"
      | "split_with"
      | "played_at"
      | "shared_members"
      | "collab"
      | "member_of_org"
      | "sublabel_of";
    ChangeCause:
      | "new_evidence"
      | "evidence_removed"
      | "disavowal"
      | "disavowal_contradicted"
      | "review_decision"
      | "association_change"
      | "method_change"
      | "dormancy_noted";
    ClaimantRole: "band_member" | "representative" | "third_party";
    DisputeState:
      | "open"
      | "investigating"
      | "upheld"
      | "partially_upheld"
      | "rejected"
      | "closed";
    MethodStatus: "provisional" | "reviewed";

    BandSearchItem: {
      /** Format: uuid */
      id: string;
      name: string;
      slug: string;
      matched_alias?: string | null;
      disambiguation?: string | null;
      /** ISO 3166-1 alpha-2 */
      country?: string | null;
      begin_year?: number | null;
      end_year?: number | null;
      analysis_state: components["schemas"]["AnalysisState"];
      /** Null unless `analysis_state = "published"`. */
      tier?: number | null;
      tier_label?: string | null;
      reviewed: boolean;
      same_name_count: number;
    };
    BandSearchPage: {
      items: components["schemas"]["BandSearchItem"][];
      next_cursor?: string | null;
    };

    Alias: {
      alias: string;
      script?: string | null;
      kind: string;
    };
    SameNameBand: {
      /** Format: uuid */
      id: string;
      name: string;
      disambiguation?: string | null;
      country?: string | null;
    };
    ExternalLink: {
      /** `mb`, `ma`, `discogs`, `wikidata`, … */
      source: string;
      url: string;
    };
    BasisItem: {
      rule: string;
      text: string;
      claim_ids?: string[];
    };
    CoverageSource: {
      source: string;
      documents: number;
      languages?: string[];
      /** Format: date-time */
      last_fetched_at?: string | null;
    };
    Coverage: {
      sources_checked: components["schemas"]["CoverageSource"][];
      sources_not_checked: string[];
      documents_total: number;
      /** Format: date-time */
      analysed_at: string;
    };
    Temporal: {
      latest_support_year?: number | null;
      latest_refute_year?: number | null;
      dormant: boolean;
      members_departed: boolean;
    };
    Versions: {
      ruleset: number;
      scorer: string;
      models: { [key: string]: string };
      summary: string;
      methodology_url: string;
    };
    Assessment: {
      /** Format: uuid */
      id: string;
      tier: number;
      tier_label: string;
      confidence: number;
      confidence_band: components["schemas"]["ConfidenceBand"];
      reviewed: boolean;
      /** Format: date-time */
      published_at: string;
      under_dispute: boolean;
      /** Carries citation markers `[c:<claim_id>]`. */
      summary: string;
      claim_counts: { [key: string]: number };
      basis: components["schemas"]["BasisItem"][];
      coverage: components["schemas"]["Coverage"];
      temporal: components["schemas"]["Temporal"];
      versions: components["schemas"]["Versions"];
    };
    Band: {
      /** Format: uuid */
      id: string;
      name: string;
      slug: string;
      aliases: components["schemas"]["Alias"][];
      disambiguation?: string | null;
      country?: string | null;
      begin_year?: number | null;
      end_year?: number | null;
      same_name: components["schemas"]["SameNameBand"][];
      external_links: components["schemas"]["ExternalLink"][];
      analysis_state: components["schemas"]["AnalysisState"];
      /** Present only when `analysis_state = "published"`. */
      assessment?: components["schemas"]["Assessment"] | null;
    };

    RelatedEntity: {
      /** Format: uuid */
      id: string;
      kind: string;
      name: string;
    };
    EvidenceSource: {
      /** Format: uuid */
      doc_id: string;
      url: string;
      domain: string;
      title?: string | null;
      reputation: components["schemas"]["Reputation"];
      /** Format: date-time */
      published_at?: string | null;
      /** Format: date-time */
      fetched_at: string;
      source_record: string;
    };
    EvidenceItem: {
      /** Format: uuid */
      claim_id: string;
      claim_type: components["schemas"]["ClaimType"];
      polarity: components["schemas"]["Polarity"];
      role: components["schemas"]["ClaimRole"];
      quote: string;
      quote_lang?: string | null;
      /** Present only when the faithfulness check passed. */
      translation?: string | null;
      translation_kind?: "machine" | null;
      translation_model?: string | null;
      /** Format: date */
      event_date?: string | null;
      event_precision?: components["schemas"]["DatePrecision"] | null;
      /** Format: date */
      effective_date?: string | null;
      effective_precision?: components["schemas"]["DatePrecision"] | null;
      effective_source?: components["schemas"]["EffectiveSource"] | null;
      attributed_to?: string | null;
      related_entity?: components["schemas"]["RelatedEntity"] | null;
      human_reviewed: boolean;
      source: components["schemas"]["EvidenceSource"];
    };
    EvidencePage: {
      /** Format: uuid */
      assessment_id: string;
      items: components["schemas"]["EvidenceItem"][];
      next_cursor?: string | null;
    };

    GraphNode: {
      /** Format: uuid */
      id: string;
      kind: components["schemas"]["NodeKind"];
      name: string;
      /** Shown only when the node has a published assessment. */
      tier?: number | null;
      analysis_state: components["schemas"]["AnalysisState"];
      hop: number;
    };
    GraphEdge: {
      /** Format: uuid */
      src: string;
      /** Format: uuid */
      dst: string;
      kind: components["schemas"]["GraphEdgeKind"];
      start_year?: number | null;
      end_year?: number | null;
      /** Release text, e.g. "Album Title (2001)". */
      via?: string | null;
      /** Only on `shared_members`. */
      count?: number | null;
      source?: string | null;
    };
    GraphLimits: {
      max_nodes: number;
      max_edges: number;
    };
    Graph: {
      /** Format: uuid */
      center: string;
      nodes: components["schemas"]["GraphNode"][];
      edges: components["schemas"]["GraphEdge"][];
      truncated: boolean;
      limits: components["schemas"]["GraphLimits"];
    };

    HistoryItem: {
      /** Format: date-time */
      from: string;
      /** Format: date-time */
      to?: string | null;
      tier: number;
      change_cause?: components["schemas"]["ChangeCause"] | null;
      note?: string | null;
    };
    HistoryPage: {
      items: components["schemas"]["HistoryItem"][];
    };

    RequestAnalysisBody: Record<string, never>;
    RequestAnalysisAccepted: {
      analysis_state: components["schemas"]["AnalysisState"];
      message: string;
    };

    DisputeCreate: {
      /** Format: uuid */
      entity_id: string;
      /** Format: uuid */
      assessment_id: string;
      claim_ids?: string[];
      claimant_role: components["schemas"]["ClaimantRole"];
      contact_email?: string | null;
      body: string;
      evidence_urls?: string[];
      consent: boolean;
    };
    DisputeCreated: {
      public_ref: string;
      status: components["schemas"]["DisputeState"];
      /** Format: date-time */
      sla_due_at: string;
      status_url: string;
    };
    DisputeStatus: {
      public_ref: string;
      status: components["schemas"]["DisputeState"];
      /** Format: date-time */
      created_at: string;
      /** Format: date-time */
      sla_due_at: string;
      /** Format: date-time */
      resolved_at?: string | null;
      resolution_summary?: string | null;
    };

    TipCreate: {
      /** Format: uuid */
      entity_id?: string | null;
      entity_name?: string | null;
      url: string;
      note?: string | null;
    };
    TipAccepted: {
      received: boolean;
    };

    SourceExcerpt: {
      /** Format: uuid */
      claim_id: string;
      before: string;
      quote: string;
      after: string;
      heading_path?: string | null;
    };
    SourceRecord: {
      /** Format: uuid */
      doc_id: string;
      url: string;
      domain: string;
      title?: string | null;
      language?: string | null;
      /** Format: date-time */
      published_at?: string | null;
      /** Format: date-time */
      archived_at: string;
      content_sha256: string;
      still_latest: boolean;
      excerpts: components["schemas"]["SourceExcerpt"][];
    };

    Challenge: {
      /** `v1.<issued_at>.<difficulty>.<salt>.<mac>` */
      challenge: string;
      algorithm: string;
      difficulty: number;
      /** Format: date-time */
      expires_at: string;
    };

    MetaTier: {
      tier: number;
      label: string;
      short: string;
      requires_review: boolean;
    };
    MetaClaimType: {
      type: string;
      label: string;
    };
    MetaChangeCause: {
      cause: string;
      label: string;
    };
    MetaStats: {
      bands_in_scope: number;
      bands_analysed: number;
      by_tier: { [key: string]: number };
      /** Format: date-time */
      updated_at: string;
    };
    Meta: {
      tiers: components["schemas"]["MetaTier"][];
      claim_types: components["schemas"]["MetaClaimType"][];
      wording_version: number;
      change_causes: components["schemas"]["MetaChangeCause"][];
      method_status: components["schemas"]["MethodStatus"];
      stats: components["schemas"]["MetaStats"];
      methodology_version: string;
      excluded_sources: string[];
    };

    FieldError: {
      field: string;
      code: string;
      message: string;
    };
    /** RFC 9457 problem details. */
    Problem: {
      type: string;
      title: string;
      status: number;
      detail?: string | null;
      instance?: string | null;
      request_id?: string | null;
      errors?: components["schemas"]["FieldError"][];
    };
  };
  responses: {
    Problem: {
      headers: { [name: string]: unknown };
      content: { "application/problem+json": components["schemas"]["Problem"] };
    };
  };
  parameters: never;
  requestBodies: never;
  headers: never;
  pathItems: never;
}

export type $defs = Record<string, never>;

export interface operations {
  search_bands: {
    parameters: {
      query: {
        /** 2–100 characters after trimming. */
        q: string;
        /** 1–50, default 20. */
        limit?: number;
        cursor?: string;
        /** ISO 3166-1 alpha-2. */
        country?: string;
      };
      header?: never;
      path?: never;
      cookie?: never;
    };
    requestBody?: never;
    responses: {
      200: {
        headers: { [name: string]: unknown };
        content: { "application/json": components["schemas"]["BandSearchPage"] };
      };
      default: components["responses"]["Problem"];
    };
  };
  get_band: {
    parameters: {
      query?: never;
      header?: never;
      path: { id: string };
      cookie?: never;
    };
    requestBody?: never;
    responses: {
      200: {
        headers: { [name: string]: unknown };
        content: { "application/json": components["schemas"]["Band"] };
      };
      default: components["responses"]["Problem"];
    };
  };
  get_band_evidence: {
    parameters: {
      query?: {
        /** 1–50, default 25. */
        limit?: number;
        cursor?: string;
        /** Repeatable. */
        type?: components["schemas"]["ClaimType"][];
        polarity?: components["schemas"]["Polarity"];
      };
      header?: never;
      path: { id: string };
      cookie?: never;
    };
    requestBody?: never;
    responses: {
      200: {
        headers: { [name: string]: unknown };
        content: { "application/json": components["schemas"]["EvidencePage"] };
      };
      default: components["responses"]["Problem"];
    };
  };
  get_band_graph: {
    parameters: {
      query?: {
        /** 1 or 2, default 1. */
        depth?: number;
        /** Repeatable; default all. */
        kinds?: components["schemas"]["GraphEdgeKind"][];
      };
      header?: never;
      path: { id: string };
      cookie?: never;
    };
    requestBody?: never;
    responses: {
      200: {
        headers: { [name: string]: unknown };
        content: { "application/json": components["schemas"]["Graph"] };
      };
      default: components["responses"]["Problem"];
    };
  };
  get_band_history: {
    parameters: {
      query?: never;
      header?: never;
      path: { id: string };
      cookie?: never;
    };
    requestBody?: never;
    responses: {
      200: {
        headers: { [name: string]: unknown };
        content: { "application/json": components["schemas"]["HistoryPage"] };
      };
      default: components["responses"]["Problem"];
    };
  };
  request_analysis: {
    parameters: {
      query?: never;
      /** Optional in the type because `[api].captcha = "off"` is a valid profile. */
      header?: { "X-BB-Challenge"?: string };
      path: { id: string };
      cookie?: never;
    };
    requestBody: {
      content: { "application/json": components["schemas"]["RequestAnalysisBody"] };
    };
    responses: {
      202: {
        headers: { [name: string]: unknown };
        content: { "application/json": components["schemas"]["RequestAnalysisAccepted"] };
      };
      default: components["responses"]["Problem"];
    };
  };
  create_dispute: {
    parameters: {
      query?: never;
      header?: { "X-BB-Challenge"?: string };
      path?: never;
      cookie?: never;
    };
    requestBody: {
      content: { "application/json": components["schemas"]["DisputeCreate"] };
    };
    responses: {
      201: {
        headers: { [name: string]: unknown };
        content: { "application/json": components["schemas"]["DisputeCreated"] };
      };
      default: components["responses"]["Problem"];
    };
  };
  get_dispute_status: {
    parameters: {
      query?: never;
      header?: never;
      path: { public_ref: string };
      cookie?: never;
    };
    requestBody?: never;
    responses: {
      200: {
        headers: { [name: string]: unknown };
        content: { "application/json": components["schemas"]["DisputeStatus"] };
      };
      default: components["responses"]["Problem"];
    };
  };
  create_tip: {
    parameters: {
      query?: never;
      header?: { "X-BB-Challenge"?: string };
      path?: never;
      cookie?: never;
    };
    requestBody: {
      content: { "application/json": components["schemas"]["TipCreate"] };
    };
    responses: {
      202: {
        headers: { [name: string]: unknown };
        content: { "application/json": components["schemas"]["TipAccepted"] };
      };
      default: components["responses"]["Problem"];
    };
  };
  get_source: {
    parameters: {
      query?: never;
      header?: never;
      path: { doc_id: string };
      cookie?: never;
    };
    requestBody?: never;
    responses: {
      200: {
        headers: { [name: string]: unknown };
        content: { "application/json": components["schemas"]["SourceRecord"] };
      };
      default: components["responses"]["Problem"];
    };
  };
  get_challenge: {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    requestBody?: never;
    responses: {
      200: {
        headers: { [name: string]: unknown };
        content: { "application/json": components["schemas"]["Challenge"] };
      };
      default: components["responses"]["Problem"];
    };
  };
  get_meta: {
    parameters: { query?: never; header?: never; path?: never; cookie?: never };
    requestBody?: never;
    responses: {
      200: {
        headers: { [name: string]: unknown };
        content: { "application/json": components["schemas"]["Meta"] };
      };
      default: components["responses"]["Problem"];
    };
  };
}
