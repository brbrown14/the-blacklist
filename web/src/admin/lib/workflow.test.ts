import { describe, expect, it } from "vitest";

import type { MergeSide, ReviewMode } from "../api/types";
import { parseSummary } from "./citations";
import { allowedTransitions, canTransition, hasLinkedAction, slaClock } from "./disputes";
import { confidenceBand, formatPercent, formatProbability, publicConfidenceBand } from "./format";
import {
  landsOnResults,
  LOGIN_RETRY_GUARD_MS,
  readLoginAttempt,
  shouldAutoRedirect,
  writeLoginAttempt,
} from "./landing";
import { INITIAL_LOCK, lockAllowsEditing, lockReducer, type LockState } from "./lock";
import { defaultSurvivor, isShared, matchScalar, sharedItems } from "./merges";
import { highRejection, isSensitiveChange, rejectionRate, sortTierChanges } from "./models";
import { can, isReadOnly, roleAllows } from "./permissions";
import { parseAuditSearch } from "./search";
import { answerForKey, progressLine, SPOT_ANSWERS } from "./spotChecks";
import { staffChangeBlocker } from "./staff";
import {
  claimDecisionError,
  disputeTransitionError,
  isCorrection,
  isDomainName,
  overrideDirection,
  overrideReasonError,
  overrideReasonRemaining,
  reasonLength,
  tierSeverity,
  UPLOAD_MAX_BYTES,
  uploadFileError,
} from "./validators";

const DAY = 24 * 60 * 60 * 1000;

describe("validators", () => {
  it("requires 20 characters for an override reason, counted after trimming", () => {
    expect(overrideReasonError("too short")).not.toBeNull();
    expect(overrideReasonError("   " + "x".repeat(19) + "   ")).not.toBeNull();
    expect(overrideReasonError("x".repeat(20))).toBeNull();
    expect(overrideReasonRemaining("x".repeat(15))).toBe(5);
    expect(overrideReasonRemaining("x".repeat(40))).toBe(0);
    expect(reasonLength("  ééé  ")).toBe(3);
  });

  it("needs a reason code to reject, and a note for stale/other and for changed decisions", () => {
    const base = { decision: "rejected" as const, note: "", changesEarlierDecision: false };
    expect(claimDecisionError({ ...base, reasonCode: null })).not.toBeNull();
    expect(claimDecisionError({ ...base, reasonCode: "wrong_subject" })).toBeNull();
    expect(claimDecisionError({ ...base, reasonCode: "other" })).not.toBeNull();
    expect(
      claimDecisionError({ ...base, reasonCode: "stale", note: "band split in 1999" }),
    ).toBeNull();
    expect(
      claimDecisionError({
        decision: "approved",
        reasonCode: null,
        note: " ",
        changesEarlierDecision: true,
      }),
    ).not.toBeNull();
    expect(
      claimDecisionError({
        decision: "approved",
        reasonCode: null,
        note: "",
        changesEarlierDecision: false,
      }),
    ).toBeNull();
  });

  it("orders tiers by seriousness, with T1 above T2", () => {
    expect([0, 2, 1, 3, 4].map((t) => tierSeverity(t as 0 | 1 | 2 | 3 | 4))).toEqual([
      0, 1, 2, 3, 4,
    ]);
    expect(overrideDirection(2, 1)).toBe("up");
    expect(overrideDirection(3, 2)).toBe("down");
    expect(overrideDirection(4, 4)).toBe("same");
  });

  it("detects a correction", () => {
    const original = { claim_type: "membership" as never, polarity: "supports" as const };
    expect(isCorrection(original, { ...original })).toBe(false);
    expect(isCorrection(original, { ...original, polarity: "refutes" })).toBe(true);
  });

  it("checks dispute resolutions", () => {
    expect(disputeTransitionError("rejected", " ", false)).not.toBeNull();
    expect(disputeTransitionError("rejected", "Evidence stands.", false)).toBeNull();
    expect(disputeTransitionError("upheld", "Withdrawn.", false)).not.toBeNull();
    expect(disputeTransitionError("upheld", "Withdrawn.", true)).toBeNull();
    expect(disputeTransitionError("closed", "", false)).toBeNull();
  });

  it("checks upload files and domain names", () => {
    expect(uploadFileError({ size: 0, type: "text/html", name: "a.html" })).not.toBeNull();
    expect(
      uploadFileError({ size: UPLOAD_MAX_BYTES + 1, type: "text/html", name: "a.html" }),
    ).not.toBeNull();
    expect(uploadFileError({ size: 10, type: "image/png", name: "a.png" })).not.toBeNull();
    expect(uploadFileError({ size: 10, type: "", name: "saved.PDF" })).toBeNull();
    expect(uploadFileError({ size: UPLOAD_MAX_BYTES, type: "text/plain", name: "a" })).toBeNull();
    expect(isDomainName("example.org")).toBe(true);
    expect(isDomainName("sub.example.co.uk ")).toBe(true);
    expect(isDomainName("https://example.org")).toBe(false);
    expect(isDomainName("localhost")).toBe(false);
  });
});

describe("disputes", () => {
  it("follows the state machine", () => {
    expect(allowedTransitions("open")).toEqual(["investigating", "rejected"]);
    expect(canTransition("open", "upheld")).toBe(false);
    expect(canTransition("investigating", "partially_upheld")).toBe(true);
    expect(allowedTransitions("closed")).toEqual([]);
  });

  it("recognises linked actions", () => {
    expect(hasLinkedAction([{ action: "claim.approve" }])).toBe(false);
    expect(hasLinkedAction([{ action: "claim.approve" }, { action: "assessment.withdraw" }])).toBe(
      true,
    );
  });

  it("turns amber at 10 days and red at 14 or when due", () => {
    const created = Date.parse("2026-03-01T00:00:00Z");
    const d = {
      status: "open" as const,
      created_at: "2026-03-01T00:00:00Z",
      sla_due_at: "2026-03-15T00:00:00Z",
    };
    expect(slaClock(d, created + 2 * DAY)).toMatchObject({ level: "ok", ageDays: 2, daysLeft: 12 });
    expect(slaClock(d, created + 10 * DAY).level).toBe("amber");
    expect(slaClock(d, created + 14 * DAY)).toMatchObject({ level: "red", label: "Overdue" });
    expect(slaClock(d, created + 16 * DAY).label).toBe("Overdue by 2 d");
    expect(slaClock({ ...d, status: "closed" }, created + 30 * DAY).level).toBe("done");
  });
});

describe("lock reducer", () => {
  it("acquires, keeps a held lock through heartbeats and failed heartbeats, and releases", () => {
    let state: LockState = lockReducer(INITIAL_LOCK, { type: "acquire" });
    expect(state.status).toBe("acquiring");
    state = lockReducer(state, { type: "acquired", lockedUntil: "t1" });
    expect(state).toEqual({ status: "held", lockedUntil: "t1" });
    expect(lockReducer(state, { type: "acquire" })).toBe(state);
    expect(lockReducer(state, { type: "failed", message: "x" })).toBe(state);
    expect(lockReducer(state, { type: "released" })).toEqual({ status: "idle" });
  });

  it("blocks editing only when someone else holds the lock", () => {
    const blocked = lockReducer(INITIAL_LOCK, {
      type: "conflict",
      lockedBy: "u2",
      lockedUntil: "t",
    });
    expect(lockAllowsEditing(blocked)).toBe(false);
    expect(lockAllowsEditing(lockReducer(INITIAL_LOCK, { type: "failed", message: "x" }))).toBe(
      true,
    );
    expect(lockAllowsEditing(INITIAL_LOCK)).toBe(true);
  });
});

describe("permissions", () => {
  it("follows the role matrix", () => {
    expect(roleAllows("viewer", "view")).toBe(true);
    expect(roleAllows("viewer", "review_claim")).toBe(false);
    expect(roleAllows("reviewer", "publish")).toBe(true);
    expect(roleAllows("reviewer", "approve_model")).toBe(false);
    expect(roleAllows("reviewer", "edit_lexicon")).toBe(false);
    expect(roleAllows("reviewer", "edit_sources")).toBe(false);
    expect(roleAllows("reviewer", "export_audit")).toBe(false);
    expect(roleAllows("reviewer", "republish")).toBe(false);
    expect(roleAllows("reviewer", "propose_lexicon")).toBe(true);
    expect(roleAllows("reviewer", "view_audit")).toBe(true);
    expect(roleAllows("admin", "manage_staff")).toBe(true);
  });

  it("prefers the server's permission list over the role", () => {
    expect(can({ role: "admin", permissions: ["view"] }, "manage_staff")).toBe(false);
    expect(can({ role: "viewer", permissions: ["view", "review_claim"] }, "review_claim")).toBe(
      true,
    );
    expect(can({ role: "reviewer", permissions: ["view", "reanalyse"] }, "reanalyse")).toBe(true);
    expect(can({ role: "reviewer", permissions: [] }, "override")).toBe(true);
    expect(can({ role: "reviewer", permissions: ["view"] }, "override")).toBe(false);
    expect(isReadOnly({ role: "viewer", permissions: [] })).toBe(true);
    expect(isReadOnly({ role: "reviewer", permissions: [] })).toBe(false);
  });
});

describe("citations", () => {
  it("splits text and markers, numbering each claim once", () => {
    expect(parseSummary("A [c:aa-1] and [c:bb-2], again [c:aa-1].")).toEqual([
      { kind: "text", text: "A " },
      { kind: "cite", claimId: "aa-1", number: 1 },
      { kind: "text", text: " and " },
      { kind: "cite", claimId: "bb-2", number: 2 },
      { kind: "text", text: ", again " },
      { kind: "cite", claimId: "aa-1", number: 1 },
      { kind: "text", text: "." },
    ]);
    expect(parseSummary("<b>no markers</b>")).toEqual([
      { kind: "text", text: "<b>no markers</b>" },
    ]);
    expect(parseSummary("")).toEqual([]);
  });
});

describe("landing", () => {
  it("lands on the results map only on first arrival in review-after mode", () => {
    const after: ReviewMode = "after";
    expect(landsOnResults(after, "/", false)).toBe(true);
    expect(landsOnResults(after, "/", true)).toBe(false);
    expect(landsOnResults(after, "/queue", false)).toBe(false);
    expect(landsOnResults("before", "/", false)).toBe(false);
    expect(landsOnResults(undefined, "/", false)).toBe(false);
  });

  it("guards against a sign-in redirect loop", () => {
    expect(shouldAutoRedirect(null, 1000)).toBe(true);
    expect(shouldAutoRedirect(1000, 1000 + LOGIN_RETRY_GUARD_MS)).toBe(false);
    expect(shouldAutoRedirect(1000, 1001 + LOGIN_RETRY_GUARD_MS)).toBe(true);
    const store = new Map<string, string>();
    const storage = {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => {
        store.set(key, value);
      },
    };
    expect(readLoginAttempt(storage)).toBeNull();
    expect(writeLoginAttempt(storage, 4242)).toBe(true);
    expect(readLoginAttempt(storage)).toBe(4242);
    const broken = {
      getItem: (): string | null => {
        throw new Error("denied");
      },
      setItem: (): void => {
        throw new Error("denied");
      },
    };
    expect(readLoginAttempt(broken)).toBeNull();
    expect(writeLoginAttempt(broken, 1)).toBe(false);
  });
});

describe("merges", () => {
  const side = (id: string, created: string, sources: string[]): MergeSide =>
    ({
      id,
      created_at: created,
      external_ids: sources.map((source) => ({ source, external_id: "x", url: null })),
    }) as MergeSide;

  it("prefers the side with a MusicBrainz ID, then the older one", () => {
    expect(
      defaultSurvivor(side("a", "2026-02-01", []), side("b", "2026-03-01", ["musicbrainz"])),
    ).toBe("b");
    expect(defaultSurvivor(side("a", "2026-02-01", ["mb"]), side("b", "2026-01-01", ["MB"]))).toBe(
      "b",
    );
    expect(defaultSurvivor(side("a", "2026-01-01", []), side("b", "2026-01-01", []))).toBe("a");
  });

  it("compares facts without calling a missing value a conflict", () => {
    expect(matchScalar("NO", " no ")).toBe("same");
    expect(matchScalar(1990, 1991)).toBe("conflict");
    expect(matchScalar(null, "NO")).toBe("unknown");
    expect(sharedItems(["Alpha", "Beta"], ["beta ", "Gamma"])).toEqual(["Beta"]);
    expect(isShared(" BETA", ["Beta"])).toBe(true);
  });
});

describe("format", () => {
  it("uses the console bands for shading and the public bands for the preview", () => {
    expect([0.39, 0.4, 0.69, 0.7].map(confidenceBand)).toEqual(["low", "medium", "medium", "high"]);
    expect([0.49, 0.5, 0.74, 0.75].map(publicConfidenceBand)).toEqual([
      "low",
      "medium",
      "medium",
      "high",
    ]);
  });

  it("formats numbers defensively", () => {
    expect(formatProbability(null)).toBe("—");
    expect(formatProbability(0.456)).toBe("0.46");
    expect(formatPercent(3, 10)).toBe("30%");
    expect(formatPercent(1, 0)).toBe("0%");
  });
});

describe("search parsing", () => {
  it("keeps only known text filters for the audit log", () => {
    expect(
      parseAuditSearch({ actor: "staff:1", action: "claim.reject", bogus: "x", from: 5 }),
    ).toMatchObject({
      actor: "staff:1",
      action: "claim.reject",
    });
    expect(parseAuditSearch({ bogus: "x" })).toEqual({});
  });
});

describe("spot checks", () => {
  it("maps keys 1–3 to the stream's answers in order", () => {
    expect(answerForKey("random_t0", 0)?.value).toBe("agree");
    expect(answerForKey("random_t0", 1)?.value).toBe("higher");
    expect(answerForKey("random_t0", 2)).toBeNull();
    expect(SPOT_ANSWERS.random_t2.map((a) => a.value)).toEqual(["agree", "too_high", "too_low"]);
    expect(SPOT_ANSWERS.teacher_disagreement.map((a) => a.value)).toEqual(["a", "b", "neither"]);
    expect(answerForKey("hard_negative", 1)?.value).toBe("disagree");
  });

  it("words progress as optional, never as a backlog", () => {
    expect(progressLine(3, 12)).toBe("Optional. 3 of 12 answered this week.");
    expect(progressLine(undefined, 12)).toBe("Optional.");
  });
});

describe("model updates and sources", () => {
  it("puts changes into or out of T1, T3, T4 first", () => {
    expect(isSensitiveChange({ from: 0, to: 2 })).toBe(false);
    expect(isSensitiveChange({ from: 2, to: 3 })).toBe(true);
    expect(isSensitiveChange({ from: 1, to: 0 })).toBe(true);
    const changes = [
      { entity_id: "1", name: "Zeta", from: 0 as const, to: 2 as const },
      { entity_id: "2", name: "Beta", from: 2 as const, to: 4 as const },
      { entity_id: "3", name: "Alpha", from: 2 as const, to: 0 as const },
      { entity_id: "4", name: "Alpha", from: 3 as const, to: 2 as const },
    ];
    expect(sortTierChanges(changes).map((c) => c.entity_id)).toEqual(["4", "2", "3", "1"]);
    expect(changes[0]?.entity_id).toBe("1");
  });

  it("flags a domain at 30 % rejections of at least 10 decisions", () => {
    expect(rejectionRate(0, 0)).toBeNull();
    expect(highRejection(2, 3)).toBe(false);
    expect(highRejection(7, 3)).toBe(true);
    expect(highRejection(8, 2)).toBe(false);
  });
});

describe("staff guards", () => {
  const admin = { id: "a", role: "admin" as const, active: true };
  const admin2 = { id: "b", role: "admin" as const, active: true };
  const reviewer = { id: "r", role: "reviewer" as const, active: true };

  it("refuses changes to yourself", () => {
    expect(staffChangeBlocker(admin, { role: "reviewer" }, [admin, admin2], "a")).not.toBeNull();
    expect(staffChangeBlocker(admin, { active: false }, [admin, admin2], "a")).not.toBeNull();
  });

  it("refuses to remove the last active admin", () => {
    expect(staffChangeBlocker(admin, { active: false }, [admin, reviewer], "r")).toBe(
      "This is the last active admin.",
    );
    expect(
      staffChangeBlocker(admin, { role: "viewer" }, [admin, { ...admin2, active: false }], "r"),
    ).not.toBeNull();
    expect(staffChangeBlocker(admin, { active: false }, [admin, admin2], "b")).toBeNull();
    expect(staffChangeBlocker(reviewer, { active: false }, [admin, reviewer], "a")).toBeNull();
    expect(staffChangeBlocker(reviewer, { role: "admin" }, [admin, reviewer], "a")).toBeNull();
  });
});
