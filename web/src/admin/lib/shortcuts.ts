/**
 * Keyboard shortcuts, exactly as docs/05-review-moderation/console-ux.md
 * lists them. Pure data and a small matcher; the React hook is in
 * useShortcuts.ts.
 *
 * Deliberately absent: any single-key shortcut for publish or override.
 */

export interface ShortcutBinding<A extends string> {
  /** One key (`"j"`) or a sequence (`["g", "q"]`), compared with `KeyboardEvent.key`. */
  keys: readonly string[];
  action: A;
  /** Shown in the `?` help dialog. */
  label: string;
}

export type WorkspaceAction =
  | "claim.next"
  | "claim.previous"
  | "claim.approve"
  | "claim.reject"
  | "claim.correct"
  | "claim.translationWrong"
  | "tab.1"
  | "tab.2"
  | "tab.3"
  | "tab.4"
  | "go.queue"
  | "help";

/** Workspace: `j`/`k`, `a`, `r`, `c`, `t`, `1`–`4`, `g q`, `?`. */
export const WORKSPACE_SHORTCUTS: readonly ShortcutBinding<WorkspaceAction>[] = [
  { keys: ["j"], action: "claim.next", label: "Next claim" },
  { keys: ["k"], action: "claim.previous", label: "Previous claim" },
  { keys: ["a"], action: "claim.approve", label: "Approve claim" },
  { keys: ["r"], action: "claim.reject", label: "Reject claim (opens the reason menu)" },
  { keys: ["c"], action: "claim.correct", label: "Correct type / polarity" },
  { keys: ["t"], action: "claim.translationWrong", label: "Translation wrong (toggle)" },
  { keys: ["1"], action: "tab.1", label: "Tab: extracted text" },
  { keys: ["2"], action: "tab.2", label: "Tab: rendered snapshot" },
  { keys: ["3"], action: "tab.3", label: "Tab: raw" },
  { keys: ["4"], action: "tab.4", label: "Tab: source info" },
  { keys: ["g", "q"], action: "go.queue", label: "Go to the queue" },
  { keys: ["?"], action: "help", label: "Show this help" },
];

export type ResultsAction = "next.unreviewed" | "open.workspace" | "focus.filters";

/** Results map: `n`, `o`, `f`. */
export const RESULTS_SHORTCUTS: readonly ShortcutBinding<ResultsAction>[] = [
  { keys: ["n"], action: "next.unreviewed", label: "Next unreviewed" },
  { keys: ["o"], action: "open.workspace", label: "Open in review workspace" },
  { keys: ["f"], action: "focus.filters", label: "Focus filters" },
];

export type SpotCheckAction =
  | "answer.1"
  | "answer.2"
  | "answer.3"
  | "card.next"
  | "card.previous"
  | "open.band";

/** Spot checks: `1`–`3` answer, `j`/`k` move, `o` opens the band. */
export const SPOT_CHECK_SHORTCUTS: readonly ShortcutBinding<SpotCheckAction>[] = [
  { keys: ["1"], action: "answer.1", label: "First answer" },
  { keys: ["2"], action: "answer.2", label: "Second answer" },
  { keys: ["3"], action: "answer.3", label: "Third answer" },
  { keys: ["j"], action: "card.next", label: "Next card" },
  { keys: ["k"], action: "card.previous", label: "Previous card" },
  { keys: ["o"], action: "open.band", label: "Open the band in the review workspace" },
];

/** What the matcher needs to know about a key event. */
export interface KeyInput {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  /** True when focus is in a field where typing must not trigger shortcuts. */
  inEditable: boolean;
  /** Milliseconds; any monotonic clock. */
  time: number;
}

export interface ShortcutMatcher<A extends string> {
  /** Feeds one key; returns the action it completes, or null. */
  feed(input: KeyInput): A | null;
  reset(): void;
}

/** A second key of a sequence must arrive within this long. */
export const SEQUENCE_TIMEOUT_MS = 1000;

function startsWith(sequence: readonly string[], prefix: readonly string[]): boolean {
  if (prefix.length > sequence.length) return false;
  return prefix.every((key, index) => sequence[index] === key);
}

export function createShortcutMatcher<A extends string>(
  bindings: readonly ShortcutBinding<A>[],
): ShortcutMatcher<A> {
  let pending: string[] = [];
  let pendingAt = 0;

  function feed(input: KeyInput): A | null {
      if (input.inEditable || input.ctrlKey || input.metaKey || input.altKey) {
        pending = [];
        return null;
      }
      // Modifier keys alone (Shift for "?") are not part of a sequence.
      if (input.key === "Shift" || input.key === "Control" || input.key === "Alt" || input.key === "Meta") {
        return null;
      }
      if (pending.length > 0 && input.time - pendingAt > SEQUENCE_TIMEOUT_MS) {
        pending = [];
      }

      const attempt = [...pending, input.key];
      const exact = bindings.find(
        (b) => b.keys.length === attempt.length && startsWith(b.keys, attempt),
      );
      if (exact) {
        pending = [];
        return exact.action;
      }
      const isPrefix = bindings.some((b) => b.keys.length > attempt.length && startsWith(b.keys, attempt));
      if (isPrefix) {
        pending = attempt;
        pendingAt = input.time;
        return null;
      }
      if (pending.length > 0) {
        // The sequence broke; the key may still start or be a binding by itself.
        pending = [];
        return feed(input);
      }
      return null;
  }

  return {
    feed,
    reset() {
      pending = [];
    },
  };
}

/** Whether an event target is a text-entry element. */
export function isEditableTarget(target: EventTarget | null): boolean {
  if (target === null || typeof (target as Partial<HTMLElement>).tagName !== "string") return false;
  const element = target as HTMLElement;
  const tag = element.tagName.toUpperCase();
  if (tag === "TEXTAREA" || tag === "SELECT") return true;
  if (tag === "INPUT") {
    const type = (element as HTMLInputElement).type;
    return type !== "checkbox" && type !== "radio" && type !== "button" && type !== "submit";
  }
  return element.isContentEditable === true;
}

/** Human form of a binding for the help dialog: `g q`, `?`. */
export function formatKeys(keys: readonly string[]): string {
  return keys.join(" ");
}
