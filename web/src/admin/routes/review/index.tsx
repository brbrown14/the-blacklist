/**
 * Screen 3: the review workspace. Left column: header with the pinned
 * disambiguation block, rule trace, evidence timeline, claims, associations,
 * draft summary. Right column: the snapshot viewer with the selected claim's
 * quote highlighted. Sticky action bar at the bottom.
 */
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useCallback, useMemo, useState, type ReactElement } from "react";

import {
  approveAssessment,
  clearOverride,
  flagTranslation,
  getReviewBundle,
  markReviewed,
  reanalyseEntity,
  republishAssessment,
  sendBackAssessment,
  setOverride,
  setPublishHold,
  withdrawAssessment,
} from "../../api/endpoints";
import { invalidateEntity, keys } from "../../api/keys";
import { needsStepUp } from "../../api/session";
import { staffLabel } from "../../api/types";
import type { Assessment, BundleClaim, Claim, ReviewBundle, Tier } from "../../api/types";
import { ConfirmDialog, Dialog } from "../../components/Dialog";
import { Disambiguation } from "../../components/Evidence";
import { PublicPreview } from "../../components/PublicPreview";
import { ReasonDialog } from "../../components/ReasonDialog";
import { StepUpHint } from "../../components/SessionDialog";
import { ShortcutHelp } from "../../components/ShortcutHelp";
import { SnapshotViewer, type ViewerTab } from "../../components/SnapshotViewer";
import { MaybeTier, TierBadge } from "../../components/TierBadge";
import {
  Badge,
  Button,
  ErrorNotice,
  Field,
  Loading,
  Notice,
  Panel,
  Select,
  TextArea,
  useNow,
} from "../../components/ui";
import { parseSummary } from "../../lib/citations";
import {
  CLAIM_TYPE_LABELS,
  confidenceBand,
  formatDateTime,
  formatProbability,
  formatUntil,
  yearOf,
} from "../../lib/format";
import { lockAllowsEditing } from "../../lib/lock";
import { useCan, useDeployment, useMe } from "../../lib/me";
import {
  approveState,
  countsOnce,
  groupClaims,
  markReviewedState,
  moveSelection,
  OVERRIDE_TIERS,
  reconcileSelection,
} from "../../lib/reviewState";
import { WORKSPACE_SHORTCUTS, type WorkspaceAction } from "../../lib/shortcuts";
import { useClaimLock } from "../../lib/useClaimLock";
import { useShortcuts } from "../../lib/useShortcuts";
import {
  overrideDirection,
  overrideReasonError,
  overrideReasonRemaining,
  OVERRIDE_REASON_MIN,
} from "../../lib/validators";
import { tierLabel } from "../../lib/wording";
import type { PreviewInput } from "../../lib/wording";
import {
  Associations,
  ClaimCard,
  DraftSummary,
  EvidenceTimeline,
  RuleTraceView,
  type PanelMode,
} from "./parts";

type DialogKind =
  | "override"
  | "approve"
  | "withdraw"
  | "sendBack"
  | "hold"
  | "markReviewed"
  | "republish"
  | "reanalyse"
  | "help";

/** Server minimum for withdraw, republish and hold reasons. */
const SHORT_REASON_MIN = 5;
/** Server minimum for a re-analysis reason. */
const REANALYSE_REASON_MIN = 3;

const TAB_BY_ACTION: Partial<Record<WorkspaceAction, ViewerTab>> = {
  "tab.1": "text",
  "tab.2": "rendered",
  "tab.3": "raw",
  "tab.4": "info",
};

function previewFor(
  bundle: ReviewBundle,
  assessment: Assessment,
  overrides: Partial<PreviewInput>,
): PreviewInput {
  return {
    state: "published",
    tier: assessment.effective_tier,
    reviewed: assessment.reviewed_by !== null,
    underDispute: bundle.open_disputes.length > 0,
    overrideReason: assessment.override_tier !== null ? assessment.override_reason : null,
    hasAssociationClaims: bundle.neighbours.length > 0,
    confidence: assessment.confidence,
    coverage: assessment.coverage,
    temporal: assessment.rule_trace.temporal ?? null,
    ...overrides,
  };
}

/** Override dialog: target tier, reason with the 20-character counter, public preview. */
function OverrideDialog({
  bundle,
  assessment,
  busy,
  error,
  onReload,
  onConfirm,
  onClose,
}: {
  bundle: ReviewBundle;
  assessment: Assessment;
  busy: boolean;
  error: unknown;
  onReload: () => void;
  onConfirm: (tier: Tier, reason: string) => void;
  onClose: () => void;
}): ReactElement {
  const [tier, setTier] = useState<Tier>(assessment.override_tier ?? assessment.tier);
  const [reason, setReason] = useState(assessment.override_reason ?? "");
  const [touched, setTouched] = useState(false);
  const reasonError = overrideReasonError(reason);
  const direction = overrideDirection(assessment.tier, tier);
  const sameTier = direction === "same";

  return (
    <Dialog
      open
      wide
      onClose={onClose}
      title="Override the tier"
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            variant="primary"
            busy={busy}
            onClick={() => {
              setTouched(true);
              if (reasonError === null && !sameTier) onConfirm(tier, reason.trim());
            }}
          >
            Set override
          </Button>
        </>
      }
    >
      <div className="grid grid-cols-2 gap-4">
        <div>
          <p className="mb-3">
            The rules computed <TierBadge tier={assessment.tier} />. An override is shown in the
            rule trace and on the public page as a reviewer decision, with your reason.
          </p>
          <Field
            label="Target tier"
            error={touched && sameTier ? "Choose a tier different from the computed one." : null}
            hint={
              direction === "up"
                ? "Upward: refused unless the hard rules for the target tier are met in the rule trace (for example two independent sources for T4)."
                : direction === "down"
                  ? "Downward: always allowed with a reason."
                  : undefined
            }
          >
            {({ id, describedBy, invalid }) => (
              <Select
                id={id}
                value={String(tier)}
                aria-describedby={describedBy}
                aria-invalid={invalid || undefined}
                onChange={(event) => {
                  const next = OVERRIDE_TIERS.find((t) => String(t) === event.target.value);
                  if (next !== undefined) setTier(next);
                }}
              >
                {OVERRIDE_TIERS.map((t) => (
                  <option key={t} value={t}>
                    T{t} — {tierLabel(t)}
                  </option>
                ))}
              </Select>
            )}
          </Field>
          <Field
            label="Reason"
            error={touched ? reasonError : null}
            hint="Shown publicly. Say what the evidence shows; do not characterise the band."
          >
            {({ id, describedBy, invalid }) => (
              <TextArea
                id={id}
                rows={5}
                value={reason}
                aria-describedby={describedBy}
                aria-invalid={invalid || undefined}
                onChange={(event) => {
                  setReason(event.target.value);
                }}
              />
            )}
          </Field>
          <p className="text-xs text-slate-700" aria-live="polite">
            {overrideReasonRemaining(reason) > 0
              ? `${overrideReasonRemaining(reason)} more characters needed (minimum ${OVERRIDE_REASON_MIN}).`
              : `Minimum of ${OVERRIDE_REASON_MIN} characters reached.`}
          </p>
        </div>
        <PublicPreview
          heading={`Public wording at T${tier}`}
          input={previewFor(bundle, assessment, {
            tier,
            overrideReason: reason,
            reviewed: true,
          })}
        />
      </div>
      {error !== null && error !== undefined ? (
        <div className="mt-3">
          <ErrorNotice error={error} onReload={onReload} />
        </div>
      ) : null}
    </Dialog>
  );
}

// There is no dry-run ("what-if") view of a model version: the API has no
// route that scores an entity with a candidate model.
export function ReviewWorkspace({ entityId }: { entityId: string }): ReactElement {
  const me = useMe();
  const now = useNow();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { reviewMode, secondApprovalActive } = useDeployment();
  const canReview = useCan("review_claim");
  const canClaimItem = useCan("claim_item");
  const canPublish = useCan("publish");
  const canOverride = useCan("override");
  const canUnpublish = useCan("unpublish");
  const canRepublish = useCan("republish");
  const canReanalyse = useCan("reanalyse");

  const bundleQuery = useQuery({
    queryKey: keys.review(entityId),
    queryFn: () => getReviewBundle(entityId),
    // While a re-score is pending the draft is about to be replaced: poll.
    refetchInterval: (query) => (query.state.data?.rescore_pending === true ? 3000 : false),
  });
  const { lock, retry: retryLock } = useClaimLock(entityId, canClaimItem);

  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [panel, setPanel] = useState<PanelMode | null>(null);
  const [tab, setTab] = useState<ViewerTab>("text");
  const [dialog, setDialog] = useState<DialogKind | null>(null);
  const [done, setDone] = useState<string | null>(null);

  const bundle = bundleQuery.data;
  const claimGroups = useMemo(() => (bundle ? groupClaims(bundle.claims) : []), [bundle]);
  const claims = useMemo(() => claimGroups.flatMap((group) => group.claims), [claimGroups]);
  const claimIds = useMemo(() => claims.map((c) => c.id), [claims]);
  const currentId = reconcileSelection(claimIds, selectedId);
  const current: BundleClaim | null = claims.find((c) => c.id === currentId) ?? null;
  const readOnly = !canReview || !lockAllowsEditing(lock);

  const citationNumbers = useMemo(() => {
    const map = new Map<string, number>();
    for (const part of parseSummary(bundle?.assessment?.summary ?? "")) {
      if (part.kind === "cite") map.set(part.claimId, part.number);
    }
    return map;
  }, [bundle]);

  const reload = useCallback((): void => {
    invalidateEntity(queryClient, entityId);
  }, [queryClient, entityId]);

  const selectClaim = useCallback((id: string): void => {
    setSelectedId(id);
    setPanel(null);
    setTab("text");
  }, []);

  /** One mutation for every assessment-level action; the variable is the call. */
  const act = useMutation({
    mutationFn: (job: { run: () => Promise<unknown>; message: string }) => job.run(),
    onSuccess: (_data, job) => {
      setDialog(null);
      setDone(job.message);
      reload();
    },
  });

  const translation = useMutation({
    // A shown translation is flagged wrong (it becomes null); without one, the
    // last flagged translation is restored (409 `not_flagged` when there is none).
    mutationFn: (claim: Claim) => flagTranslation(claim.id, claim.etag, claim.translation !== null),
    onSuccess: reload,
  });

  function openDialog(kind: DialogKind): void {
    act.reset();
    setDone(null);
    setDialog(kind);
  }

  useShortcuts(WORKSPACE_SHORTCUTS, (action) => {
    const nextTab = TAB_BY_ACTION[action];
    if (nextTab !== undefined) {
      setTab(nextTab);
      return;
    }
    switch (action) {
      case "claim.next":
      case "claim.previous": {
        const next = moveSelection(claimIds, currentId, action === "claim.next" ? 1 : -1);
        if (next !== null) selectClaim(next);
        return;
      }
      case "claim.approve":
        if (!readOnly && current && current.review_status !== "approved") setPanel("approve");
        return;
      case "claim.reject":
        if (!readOnly && current && current.review_status !== "rejected") setPanel("reject");
        return;
      case "claim.correct":
        if (!readOnly && current) setPanel("correct");
        return;
      case "claim.translationWrong":
        if (!readOnly && current && current.translation !== null && !translation.isPending) {
          translation.mutate(current);
        }
        return;
      case "go.queue":
        void navigate({ to: "/queue" });
        return;
      case "help":
        setDialog("help");
        return;
      default:
        return;
    }
  });

  if (bundleQuery.isPending) return <Loading label="Loading the review bundle" />;
  if (bundleQuery.isError) {
    return (
      <ErrorNotice
        error={bundleQuery.error}
        onRetry={() => {
          void bundleQuery.refetch();
        }}
      />
    );
  }
  const data = bundleQuery.data;
  const assessment = data.assessment;
  const trace = assessment ? assessment.rule_trace : null;
  const temporal = trace?.temporal ?? null;
  const stepUp = needsStepUp(me.login_at, now);
  // The lock in the bundle names its holder by staff ID only.
  const lockHolder =
    lock.status === "blocked" ? (lock.lockedBy ?? data.lock?.staff_user_id ?? null) : null;

  const approve = assessment
    ? approveState({
        assessment,
        claims,
        rescorePending: data.rescore_pending,
        userId: me.id,
        canPublish: canPublish && !readOnly,
        secondApprovalActive,
        stepUpNeeded: stepUp,
      })
    : null;
  const reviewedMark = assessment
    ? markReviewedState({ assessment, claims, canPublish: canPublish && !readOnly })
    : null;
  const canSendBack =
    assessment !== null &&
    assessment.awaiting_second &&
    canPublish &&
    !readOnly &&
    assessment.reviewed_by !== null &&
    assessment.reviewed_by.id !== me.id;
  const withdrawable =
    assessment !== null && (assessment.status === "in_review" || assessment.status === "published");

  return (
    <div className="flex h-[calc(100vh-5.5rem)] flex-col">
      {/* banners */}
      <div className="mb-2 space-y-2">
        {lock.status === "blocked" ? (
          <Notice
            tone="warn"
            title="Someone else is working on this band"
            actions={
              <Button size="sm" onClick={retryLock}>
                Try to claim it
              </Button>
            }
          >
            Claimed by {lockHolder !== null ? staffLabel(lockHolder) : "another reviewer"}
            {lock.lockedUntil ? ` (lock ends ${formatUntil(lock.lockedUntil, now)})` : ""}. The
            workspace is read-only until the lock is free.
          </Notice>
        ) : null}
        {lock.status === "error" ? (
          <Notice tone="warn" title="The item could not be claimed">
            {lock.message} You can keep working; another reviewer may open it at the same time.
          </Notice>
        ) : null}
        {data.rescore_pending ? (
          <Notice tone="info" title="Re-score pending">
            A claim decision or new evidence is being scored. The draft refreshes by itself in a few
            seconds; publishing waits for it.
          </Notice>
        ) : null}
        {data.analysis_pending ? (
          <Notice tone="info" title="Analysis pending">
            An analysis job for this entity is queued or running; new claims and a new draft may
            follow.
          </Notice>
        ) : null}
        {done !== null ? (
          <Notice tone="ok" title={done}>
            {null}
          </Notice>
        ) : null}
        {translation.isError ? <ErrorNotice error={translation.error} onReload={reload} /> : null}
      </div>

      <div className="flex min-h-0 flex-1 gap-3">
        {/* left column, 38% */}
        <div className="flex w-[38%] min-w-0 flex-col">
          <div className="mb-2 shrink-0 space-y-2">
            <Disambiguation entity={data.entity} />
            <div className="flex flex-wrap items-center gap-2">
              {assessment ? (
                <>
                  <TierBadge
                    tier={assessment.effective_tier}
                    prefix={assessment.status === "published" ? "Published" : "Proposed"}
                  />
                  {assessment.override_tier !== null ? (
                    <Badge tone="info" title={assessment.override_reason ?? undefined}>
                      override (rules: T{assessment.tier})
                    </Badge>
                  ) : null}
                  <span>
                    Confidence {formatProbability(assessment.confidence)} (
                    {confidenceBand(assessment.confidence)})
                  </span>
                  {assessment.score !== null ? (
                    <span>score {formatProbability(assessment.score)}</span>
                  ) : null}
                  <Badge tone={assessment.reviewed_by ? "ok" : "neutral"}>
                    {assessment.reviewed_by
                      ? `reviewed by ${staffLabel(assessment.reviewed_by)}`
                      : "not reviewed"}
                  </Badge>
                  {assessment.awaiting_second ? (
                    <Badge tone="info">awaiting second approval</Badge>
                  ) : null}
                  {assessment.publish_hold ? <Badge tone="warn">publish hold</Badge> : null}
                  {assessment.status === "withdrawn" ? (
                    <Badge tone="danger">withdrawn</Badge>
                  ) : null}
                </>
              ) : (
                <Badge tone="neutral">no assessment</Badge>
              )}
              {data.published ? (
                <span>
                  Public now: <MaybeTier tier={data.published.effective_tier} compact />
                </span>
              ) : assessment && assessment.status !== "published" ? (
                <span className="text-slate-700">Nothing public yet</span>
              ) : null}
              {data.published && !data.published.reviewed ? (
                <Badge tone="neutral">public result not reviewed</Badge>
              ) : null}
              {data.open_disputes.length > 0 ? <Badge tone="warn">under dispute</Badge> : null}
              <Link
                to="/entities/$id"
                params={{ id: entityId }}
                className="text-blue-800 underline"
              >
                Entity page
              </Link>
            </div>
            {temporal !== null && temporal.dormant ? (
              <Notice
                tone="info"
                title={`Dormant ties: latest evidence ${
                  temporal.latest_support
                    ? (yearOf(temporal.latest_support.date) ?? "unknown")
                    : "unknown"
                }`}
              >
                {temporal.members_departed === true ? "Implicated members departed. " : ""}
                Information only: dormancy never lowers a tier. If you judge evidence stale, reject
                the claim with reason “stale”, or override the tier with a written reason.
              </Notice>
            ) : null}
          </div>

          <div className="min-h-0 flex-1 space-y-3 overflow-y-auto pr-1">
            {assessment && trace ? (
              <Panel title="Rule trace">
                <RuleTraceView
                  trace={trace}
                  rulesetVersion={assessment.ruleset_version}
                  scorerVersion={assessment.scorer_version}
                />
              </Panel>
            ) : null}
            {temporal !== null ? (
              <Panel title="Evidence timeline">
                <EvidenceTimeline
                  temporal={temporal}
                  implicatedMembers={trace?.temporal_internal?.implicated_members}
                  onSelectClaim={selectClaim}
                />
              </Panel>
            ) : null}
            <Panel title={`Claims (${claims.length})`}>
              {claims.length === 0 ? <p className="text-slate-700">No claims.</p> : null}
              {claimGroups.map((group) => (
                <section key={group.claim_type} className="mb-3">
                  <h3 className="mb-1 text-sm font-semibold">
                    {CLAIM_TYPE_LABELS[group.claim_type]} ({group.claims.length})
                  </h3>
                  <div className="space-y-2">
                    {group.claims.map((claim) => (
                      <ClaimCard
                        key={claim.id}
                        claim={claim}
                        number={citationNumbers.get(claim.id) ?? null}
                        selected={claim.id === currentId}
                        countsOnce={countsOnce(claim, claims)}
                        readOnly={readOnly}
                        panel={claim.id === currentId ? panel : null}
                        translationBusy={translation.isPending}
                        onSelect={() => {
                          selectClaim(claim.id);
                        }}
                        onOpenPanel={setPanel}
                        onClosePanel={() => {
                          setPanel(null);
                        }}
                        onToggleTranslation={() => {
                          translation.mutate(claim);
                        }}
                        onDecided={() => {
                          setPanel(null);
                          reload();
                        }}
                        onReload={() => {
                          setPanel(null);
                          reload();
                        }}
                      />
                    ))}
                  </div>
                </section>
              ))}
            </Panel>
            <Panel title="Associations">
              <Associations items={data.neighbours} />
            </Panel>
            <Panel title="Draft summary (read-only, rebuilt from templates)">
              <DraftSummary summary={assessment?.summary ?? null} onSelectClaim={selectClaim} />
            </Panel>
            <p className="text-xs text-slate-700">
              Decisions here are also training and evaluation labels for the models. Reason codes
              matter; a changed decision replaces the earlier label. Press{" "}
              <kbd className="bb-kbd">?</kbd> for keyboard shortcuts.
            </p>
          </div>
        </div>

        {/* right column, 62% */}
        <div className="flex min-w-0 flex-1 flex-col rounded border border-slate-300 bg-white p-2">
          {current ? (
            <SnapshotViewer
              docId={current.doc_id}
              chunkId={current.chunk_id}
              claimId={current.id}
              tab={tab}
              onTabChange={setTab}
              manualClaim={
                readOnly
                  ? undefined
                  : {
                      entityId,
                      onCreated: (claim) => {
                        setDone("Manual claim created.");
                        setSelectedId(claim.id);
                        reload();
                      },
                    }
              }
            />
          ) : (
            <p className="p-4 text-slate-700">
              Select a claim to see its source. A band without claims has nothing to show here.
            </p>
          )}
        </div>
      </div>

      {/* sticky action bar */}
      <div
        role="toolbar"
        aria-label="Review actions"
        className="mt-2 flex shrink-0 flex-wrap items-center gap-2 rounded border border-slate-400 bg-white px-3 py-2"
      >
        <Button
          disabled={readOnly || current === null || current.review_status === "approved"}
          onClick={() => {
            setPanel("approve");
          }}
        >
          Approve claim
        </Button>
        <Button
          disabled={readOnly || current === null || current.review_status === "rejected"}
          onClick={() => {
            setPanel("reject");
          }}
        >
          Reject claim
        </Button>
        <span className="mx-1 h-5 border-l border-slate-300" aria-hidden="true" />
        {assessment && canOverride && !readOnly ? (
          <>
            <Button
              onClick={() => {
                openDialog("override");
              }}
            >
              Override
            </Button>
            {assessment.override_tier !== null ? (
              <Button
                busy={act.isPending && dialog === null}
                onClick={() => {
                  setDone(null);
                  act.mutate({
                    run: () => clearOverride(assessment.id, assessment.etag),
                    message: "Override cleared.",
                  });
                }}
              >
                Clear override
              </Button>
            ) : null}
          </>
        ) : null}
        {assessment && approve && assessment.status === "in_review" ? (
          <span className="flex items-center gap-2">
            <Button
              variant="primary"
              disabled={approve.disabledReason !== null}
              aria-describedby="approve-reason"
              onClick={() => {
                openDialog("approve");
              }}
            >
              {approve.label}
            </Button>
            <span id="approve-reason" className="text-xs text-slate-800">
              {approve.stepUpOnly ? (
                <StepUpHint what="Publishing at tier 4" />
              ) : (
                approve.disabledReason
              )}
            </span>
          </span>
        ) : null}
        {canSendBack ? (
          <Button
            onClick={() => {
              openDialog("sendBack");
            }}
          >
            Send back
          </Button>
        ) : null}
        {assessment && reviewedMark && reviewedMark.applicable ? (
          <span className="flex items-center gap-2">
            <Button
              variant="primary"
              disabled={reviewedMark.disabledReason !== null}
              aria-describedby="mark-reviewed-reason"
              onClick={() => {
                if (reviewedMark.needsConfirmation) openDialog("markReviewed");
                else {
                  setDone(null);
                  act.mutate({
                    run: () => markReviewed(assessment.id, assessment.etag),
                    message: "Marked reviewed.",
                  });
                }
              }}
            >
              Mark reviewed
            </Button>
            <span id="mark-reviewed-reason" className="text-xs text-slate-800">
              {reviewedMark.disabledReason}
            </span>
          </span>
        ) : null}
        {assessment && withdrawable && canUnpublish && !readOnly ? (
          <Button
            variant="danger"
            onClick={() => {
              openDialog("withdraw");
            }}
          >
            {assessment.status === "published" ? "Withdraw / unpublish" : "Reject draft"}
          </Button>
        ) : null}
        {assessment && canUnpublish && !readOnly ? (
          <Button
            onClick={() => {
              openDialog("hold");
            }}
          >
            {assessment.publish_hold ? "Clear publish hold" : "Hold"}
          </Button>
        ) : null}
        {assessment && assessment.status === "withdrawn" && canRepublish ? (
          <Button
            onClick={() => {
              openDialog("republish");
            }}
          >
            Republish
          </Button>
        ) : null}
        {canReanalyse ? (
          <Button
            onClick={() => {
              openDialog("reanalyse");
            }}
          >
            Re-analyse
          </Button>
        ) : null}
        <span className="ml-auto text-xs text-slate-600">
          {lock.status === "held" ? `Claimed by you (${formatUntil(lock.lockedUntil, now)})` : ""}
          {reviewMode === "after" ? " · review-after mode" : ""}
          {assessment ? ` · scored ${formatDateTime(assessment.created_at)}` : ""}
        </span>
        {act.isError && dialog === null ? (
          <div className="w-full">
            <ErrorNotice error={act.error} onReload={reload} />
          </div>
        ) : null}
      </div>

      {/* dialogs */}
      {assessment && dialog === "override" ? (
        <OverrideDialog
          bundle={data}
          assessment={assessment}
          busy={act.isPending}
          error={act.error}
          onReload={() => {
            setDialog(null);
            reload();
          }}
          onClose={() => {
            setDialog(null);
          }}
          onConfirm={(tier, reason) => {
            act.mutate({
              run: () => setOverride(assessment.id, assessment.etag, tier, reason),
              message: `Override set to T${tier}.`,
            });
          }}
        />
      ) : null}
      {assessment && approve ? (
        <ReasonDialog
          open={dialog === "approve"}
          title={approve.label}
          label="Note"
          required={false}
          confirmLabel={approve.label}
          busy={act.isPending}
          error={act.error}
          onReload={() => {
            setDialog(null);
            reload();
          }}
          onClose={() => {
            setDialog(null);
          }}
          onConfirm={(note) => {
            act.mutate({
              run: () =>
                approveAssessment(
                  assessment.id,
                  assessment.etag,
                  note.length > 0 ? note : undefined,
                ),
              message:
                approve.mode === "first_approval"
                  ? "First approval recorded. A different reviewer gives the second."
                  : "Approved and published.",
            });
          }}
        >
          {approve.mode === "first_approval" ? (
            <p className="mb-3">
              Tier 4 needs two approvals by different reviewers. This records the first; nothing is
              published yet.
            </p>
          ) : null}
          <PublicPreview
            heading={
              approve.mode === "first_approval"
                ? "Public wording after the second approval"
                : "Public wording after publishing"
            }
            input={previewFor(data, assessment, { reviewed: true })}
          />
        </ReasonDialog>
      ) : null}
      {assessment ? (
        <>
          <ReasonDialog
            open={dialog === "withdraw"}
            title={assessment.status === "published" ? "Withdraw / unpublish" : "Reject this draft"}
            label="Reason"
            minLength={SHORT_REASON_MIN}
            confirmLabel={assessment.status === "published" ? "Unpublish now" : "Reject draft"}
            danger
            busy={act.isPending}
            error={act.error}
            onReload={() => {
              setDialog(null);
              reload();
            }}
            onClose={() => {
              setDialog(null);
            }}
            onConfirm={(reason) => {
              act.mutate({
                run: () => withdrawAssessment(assessment.id, assessment.etag, reason),
                message: "Withdrawn.",
              });
            }}
          >
            {assessment.status === "published" ? (
              <>
                <p className="mb-3">
                  Takes effect at once (public responses are cached for at most 60 seconds). Any
                  reviewer may unpublish; only an admin may republish the same row.
                </p>
                <PublicPreview
                  heading="The public page afterwards"
                  input={previewFor(data, assessment, { state: "pending", tier: null })}
                />
              </>
            ) : (
              <p className="mb-3">
                For a draft that is wrong as a whole, typically a wrong-entity problem. Reject the
                offending claims as well (or request a split on the entity page), or the next
                re-score reproduces this draft. The currently published assessment, if any, stays
                public.
              </p>
            )}
          </ReasonDialog>
          <ReasonDialog
            open={dialog === "sendBack"}
            title="Send back to the first reviewer"
            label="Note"
            confirmLabel="Send back"
            busy={act.isPending}
            error={act.error}
            onReload={() => {
              setDialog(null);
              reload();
            }}
            onClose={() => {
              setDialog(null);
            }}
            onConfirm={(note) => {
              act.mutate({
                run: () => sendBackAssessment(assessment.id, assessment.etag, note),
                message: "Sent back; the first approval was cleared.",
              });
            }}
          >
            <p className="mb-3">Clears the first approval. Say what needs another look.</p>
          </ReasonDialog>
          <ReasonDialog
            open={dialog === "hold"}
            title={assessment.publish_hold ? "Clear the publish hold" : "Set a publish hold"}
            label="Reason"
            minLength={SHORT_REASON_MIN}
            confirmLabel={assessment.publish_hold ? "Clear hold" : "Set hold"}
            busy={act.isPending}
            error={act.error}
            onReload={() => {
              setDialog(null);
              reload();
            }}
            onClose={() => {
              setDialog(null);
            }}
            onConfirm={(reason) => {
              act.mutate({
                run: () =>
                  setPublishHold(assessment.id, assessment.etag, !assessment.publish_hold, reason),
                message: assessment.publish_hold ? "Publish hold cleared." : "Publish hold set.",
              });
            }}
          >
            <p className="mb-3">
              A hold keeps this assessment off the public site and blocks automatic publication for
              this band until a reviewer clears it.
            </p>
          </ReasonDialog>
          <ReasonDialog
            open={dialog === "republish"}
            title="Republish this withdrawn assessment"
            label="Reason"
            minLength={SHORT_REASON_MIN}
            confirmLabel="Republish"
            busy={act.isPending}
            error={act.error}
            onReload={() => {
              setDialog(null);
              reload();
            }}
            onClose={() => {
              setDialog(null);
            }}
            onConfirm={(reason) => {
              act.mutate({
                run: () => republishAssessment(assessment.id, assessment.etag, reason),
                message: "Republished.",
              });
            }}
          >
            <PublicPreview input={previewFor(data, assessment, {})} />
          </ReasonDialog>
          <ConfirmDialog
            open={dialog === "markReviewed"}
            title={`Mark this T${assessment.effective_tier} result reviewed?`}
            confirmLabel="Mark reviewed"
            busy={act.isPending}
            onClose={() => {
              setDialog(null);
            }}
            onConfirm={() => {
              act.mutate({
                run: () => markReviewed(assessment.id, assessment.etag),
                message: "Marked reviewed.",
              });
            }}
          >
            <p className="mb-3">
              You confirm that you looked at this result and agree with the tier. The public page
              then says it was reviewed by a person.
            </p>
            <PublicPreview input={previewFor(data, assessment, { reviewed: true })} />
            {act.isError ? (
              <div className="mt-3">
                <ErrorNotice
                  error={act.error}
                  onReload={() => {
                    setDialog(null);
                    reload();
                  }}
                />
              </div>
            ) : null}
          </ConfirmDialog>
        </>
      ) : null}
      <ReasonDialog
        open={dialog === "reanalyse"}
        title="Request re-analysis"
        label="Reason"
        minLength={REANALYSE_REASON_MIN}
        confirmLabel="Re-analyse"
        busy={act.isPending}
        error={act.error}
        onClose={() => {
          setDialog(null);
        }}
        onConfirm={(reason) => {
          act.mutate({
            run: () => reanalyseEntity(entityId, reason),
            message: "Re-analysis queued.",
          });
        }}
      >
        <p className="mb-3">Runs the full analysis for this entity again at high priority.</p>
      </ReasonDialog>
      <ShortcutHelp
        open={dialog === "help"}
        onClose={() => {
          setDialog(null);
        }}
        title="Keyboard shortcuts: review workspace"
        bindings={WORKSPACE_SHORTCUTS}
        note="There is deliberately no single-key shortcut for publish or override. Shortcuts are off while a text field has focus or a dialog is open."
      />
    </div>
  );
}
