/**
 * Short names for the admin API schemas, so screens do not spell out
 * `components["schemas"][…]`.
 */
import type { components } from "@/shared/api/admin";

type S = components["schemas"];

export type Tier = S["Tier"];
export type Role = S["Role"];
export type EntityKind = S["EntityKind"];
export type EntityStatus = S["EntityStatus"];
export type EdgeKind = S["EdgeKind"];
export type DatePrecision = S["DatePrecision"];
export type EffectiveSource = S["EffectiveSource"];
export type ClaimType = S["ClaimType"];
export type Polarity = S["Polarity"];
export type Verdict = S["Verdict"];
export type ReviewStatus = S["ReviewStatus"];
export type ClaimRole = S["ClaimRole"];
export type RejectReasonCode = S["RejectReasonCode"];
export type AssessmentStatus = S["AssessmentStatus"];
export type Reputation = S["Reputation"];
export type Trajectory = S["Trajectory"];
export type ChangeCause = S["ChangeCause"];
export type GpuMode = S["GpuMode"];
export type ReviewMode = S["ReviewMode"];
export type ModelStage = S["ModelStage"];
export type ModelStatus = S["ModelStatus"];
export type GateMode = S["GateMode"];
export type DisputeStatus = S["DisputeStatus"];
export type TipStatus = S["TipStatus"];
export type MergeStatus = S["MergeStatus"];
export type SpotCheckStream = S["SpotCheckStream"];
export type AccessBasis = S["AccessBasis"];
export type JobState = S["JobState"];

export type StaffRef = S["StaffRef"];
export type EntityBrief = S["EntityBrief"];
export type EntityRef = S["EntityRef"];
export type NamedRef = S["NamedRef"];
export type ExternalId = S["ExternalId"];
export type JobAccepted = S["JobAccepted"];
export type TierCounts = S["TierCounts"];
export type ReviewAction = S["ReviewAction"];
export type Me = S["Me"];
export type QueueCount = S["QueueCount"];
export type DashboardQueues = S["DashboardQueues"];
export type Dashboard = S["Dashboard"];
export type ReviewLoad = S["ReviewLoad"];
export type ReviewLoadWeek = S["ReviewLoadWeek"];
export type AssessmentQueueItem = S["AssessmentQueueItem"];
export type AssessmentQueuePage = S["AssessmentQueuePage"];
export type ResultRow = S["ResultRow"];
export type ResultsPage = S["ResultsPage"];
export type ClaimLock = S["ClaimLock"];
export type Entity = S["Entity"];
export type EntityAlias = S["EntityAlias"];
export type EntityEdge = S["EntityEdge"];
export type EntityPatch = S["EntityPatch"];
export type EntityDisputeRef = S["EntityDisputeRef"];
export type EntityTipRef = S["EntityTipRef"];
export type MergeLogEntry = S["MergeLogEntry"];
export type AssessmentSummary = S["AssessmentSummary"];
export type TierHistoryEntry = S["TierHistoryEntry"];
export type RuleEntry = S["RuleEntry"];
export type RuleTrace = S["RuleTrace"];
export type AssociationContribution = S["AssociationContribution"];
export type Temporal = S["Temporal"];
export type Coverage = S["Coverage"];
export type Assessment = S["Assessment"];
export type AssessmentDetail = S["AssessmentDetail"];
export type AssessmentCitedClaim = S["AssessmentCitedClaim"];
export type VerifyScores = S["VerifyScores"];
export type ClaimSource = S["ClaimSource"];
export type Claim = S["Claim"];
export type BundleClaim = S["BundleClaim"];
export type ClaimDetail = S["ClaimDetail"];
export type BulkRejectResult = S["BulkRejectResult"];
export type ReviewEntity = S["ReviewEntity"];
export type ReviewNeighbour = S["ReviewNeighbour"];
export type ReviewBundle = S["ReviewBundle"];
export type ClaimReviewRequest = S["ClaimReviewRequest"];
export type ManualClaimRequest = S["ManualClaimRequest"];
export type SpotCheck = S["SpotCheck"];
export type SpotCheckEntity = S["SpotCheckEntity"];
export type SpotCheckPage = S["SpotCheckPage"];
export type SpotCheckPayload = S["SpotCheckPayload"];
export type SpotCheckAnswerRequest = S["SpotCheckAnswerRequest"];
export type SpotCheckAnswered = S["SpotCheckAnswered"];
export type ModelVersion = S["ModelVersion"];
export type ModelVersionPage = S["ModelVersionPage"];
export type ModelDetail = S["ModelDetail"];
export type GateCheck = S["GateCheck"];
export type GateCheckStatus = S["GateCheckStatus"];
export type GateReport = S["GateReport"];
export type DocumentRecord = S["Document"];
export type DocumentVersion = S["DocumentVersion"];
export type ChunkRef = S["ChunkRef"];
export type ChunkSegments = S["ChunkSegments"];
export type SnapshotVerify = S["SnapshotVerify"];
export type ManualUploadRequest = S["ManualUploadRequest"];
export type ManualUploadResult = S["ManualUploadResult"];
export type MergeSide = S["MergeSide"];
export type MergeSideEdge = S["MergeSideEdge"];
export type MergeCandidate = S["MergeCandidate"];
export type MergeCandidatePage = S["MergeCandidatePage"];
export type MergeDecisionResult = S["MergeDecisionResult"];
export type MergeUndoResult = S["MergeUndoResult"];
export type DisputeListItem = S["DisputeListItem"];
export type DisputePage = S["DisputePage"];
export type DisputeDetail = S["DisputeDetail"];
export type DisputeClaim = S["DisputeClaim"];
export type DisputeTimelineEntry = S["DisputeTimelineEntry"];
export type DisputeTransitionRequest = S["DisputeTransitionRequest"];
export type Tip = S["Tip"];
export type TipPage = S["TipPage"];
export type TipTriageResult = S["TipTriageResult"];
export type LexiconTerm = S["LexiconTerm"];
export type LexiconTermCreate = S["LexiconTermCreate"];
export type LexiconTermPatch = S["LexiconTermPatch"];
export type LexiconPage = S["LexiconPage"];
export type LexiconPublishResult = S["LexiconPublishResult"];
export type LexiconDryRun = S["LexiconDryRun"];
export type SourceDomain = S["SourceDomain"];
export type SourceDomainPage = S["SourceDomainPage"];
export type SourceDomainPatch = S["SourceDomainPatch"];
export type SourceDomainPatchResult = S["SourceDomainPatchResult"];
export type SourceDomainRescoreResult = S["SourceDomainRescoreResult"];
export type StaffUser = S["StaffUser"];
export type StaffPage = S["StaffPage"];
export type AuditRow = S["AuditRow"];
export type AuditPage = S["AuditPage"];
export type AuditVerify = S["AuditVerify"];
export type QueueDepth = S["QueueDepth"];
export type Job = S["Job"];
export type JobsOverview = S["JobsOverview"];

export const TIERS: readonly Tier[] = [0, 1, 2, 3, 4];

/** Reviewed and total of one tier, as the screens list them. */
export interface TierProgress {
  tier: Tier;
  reviewed: number;
  total: number;
}

/**
 * The API's per-tier counts (`{"3": {total, reviewed}}`, tiers without rows
 * absent) as one entry per tier, in tier order.
 */
export function tierProgress(counts: TierCounts | undefined): TierProgress[] {
  return TIERS.map((tier) => {
    const entry = counts?.[String(tier)];
    return { tier, reviewed: entry?.reviewed ?? 0, total: entry?.total ?? 0 };
  });
}

export const CLAIM_TYPES: readonly ClaimType[] = [
  "self_identification",
  "lyrics",
  "imagery",
  "statement",
  "member_org_membership",
  "conviction",
  "label_affiliation",
  "festival",
  "split",
  "disavowal",
  "accusation_only",
  "denial",
];

export const POLARITIES: readonly Polarity[] = ["supports", "refutes", "neutral"];

export const REPUTATIONS: readonly Reputation[] = [
  "primary",
  "reference",
  "journalism",
  "research",
  "crowd",
  "unknown",
];

export const ROLES: readonly Role[] = ["admin", "reviewer", "viewer"];

/** How a staff user is shown when the API gives a name, an ID, or neither. */
export function staffLabel(
  staff: { id: string; display_name: string | null } | string | null | undefined,
): string {
  if (staff === null || staff === undefined) return "—";
  if (typeof staff === "string") return `staff ${staff.slice(0, 8)}`;
  return staff.display_name !== null && staff.display_name.length > 0
    ? staff.display_name
    : `staff ${staff.id.slice(0, 8)}`;
}
