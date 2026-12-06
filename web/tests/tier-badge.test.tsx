import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { TierBadge, TierMeaning } from "@/shared/ui/TierBadge";
import { badgeWording, wording } from "@/shared/wording";

describe("badge wording", () => {
  it("uses the contract label and meaning for every tier", () => {
    for (const entry of wording.tier) {
      const badge = badgeWording("published", entry.tier);
      expect(badge.label).toBe(entry.label);
      expect(badge.meaning).toBe(entry.meaning);
      expect(badge.variant).toBe(`t${entry.tier}`);
    }
  });

  it("shows the unrated states, never a tier, when nothing is published", () => {
    expect(badgeWording("none", null).label).toBe(wording.states.none_label);
    expect(badgeWording("pending", null).label).toBe(wording.states.pending_label);
    // A tier that leaks in with a non-published state is ignored.
    expect(badgeWording("none", 4).variant).toBe("none");
    expect(badgeWording("pending", 0).variant).toBe("pending");
  });

  it("treats a published state without a usable tier as pending", () => {
    expect(badgeWording("published", null).variant).toBe("pending");
    expect(badgeWording("published", 9).variant).toBe("pending");
  });

  it("never words tier 0 or an unrated state as an absence of ties", () => {
    const texts = [
      badgeWording("published", 0),
      badgeWording("none", null),
      badgeWording("pending", null),
    ].flatMap((badge) => [badge.label, badge.meaning]);
    for (const text of texts) {
      expect(text).not.toMatch(/\b(clean|safe|cleared|innocent|verified|no ties)\b/i);
    }
  });
});

describe("<TierBadge>", () => {
  it("renders the label as text together with an icon", () => {
    const { container } = render(<TierBadge state="published" tier={3} />);
    expect(screen.getByText("Documented ties")).toBeInTheDocument();
    expect(container.querySelector("svg")).not.toBeNull();
    expect(container.querySelector("[data-variant='t3']")).not.toBeNull();
  });

  it("gives each variant a different icon shape", () => {
    const shapes = new Set<string>();
    const cases: ["published" | "none" | "pending", number | null][] = [
      ["published", 0],
      ["published", 1],
      ["published", 2],
      ["published", 3],
      ["published", 4],
      ["none", null],
      ["pending", null],
    ];
    for (const [state, tier] of cases) {
      const { container, unmount } = render(<TierBadge state={state} tier={tier} />);
      shapes.add(container.querySelector("svg")?.innerHTML ?? "");
      unmount();
    }
    expect(shapes.size).toBe(cases.length);
  });

  it("renders the state label for an unanalysed band", () => {
    render(<TierBadge state="none" />);
    expect(screen.getByText(wording.states.none_label)).toBeInTheDocument();
  });

  it("renders the meaning line from the contract", () => {
    render(<TierMeaning state="published" tier={0} />);
    expect(
      screen.getByText(wording.tier.find((t) => t.tier === 0)?.meaning ?? ""),
    ).toBeInTheDocument();
  });
});
