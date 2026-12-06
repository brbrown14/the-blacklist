/**
 * Spot-check answers per stream (`answers_for` in
 * crates/bb-api/src/admin/learning.rs; `POST /spot-checks/{id}/answer`).
 * Keys 1–3 pick the answers in this order.
 */
import type { ReviewLoadWeek, SpotCheckStream } from "../api/types";

export interface SpotAnswer {
  /** The value sent as `answer`. */
  value: string;
  label: string;
}

const AGREE_DISAGREE: readonly SpotAnswer[] = [
  { value: "agree", label: "Agree" },
  { value: "disagree", label: "Disagree" },
];

export const SPOT_ANSWERS: Record<SpotCheckStream, readonly SpotAnswer[]> = {
  random_t0: [
    { value: "agree", label: "T0 is right" },
    { value: "higher", label: "Should be higher" },
  ],
  random_t2: [
    { value: "agree", label: "T2 is right" },
    { value: "too_high", label: "Too high" },
    { value: "too_low", label: "Too low" },
  ],
  hard_negative: AGREE_DISAGREE,
  consistency_recheck: AGREE_DISAGREE,
  teacher_disagreement: [
    { value: "a", label: "Label A" },
    { value: "b", label: "Label B" },
    { value: "neither", label: "Neither" },
  ],
};

export const STREAM_LABELS: Record<SpotCheckStream, string> = {
  random_t0: "Random T0 sample",
  random_t2: "Random T2 sample",
  hard_negative: "Hard negative",
  teacher_disagreement: "Teacher and model disagree",
  consistency_recheck: "Consistency re-check",
};

export const STREAM_QUESTIONS: Record<SpotCheckStream, string> = {
  random_t0: "The system found nothing usable for this band. Is “no evidence found” right?",
  random_t2: "The system rated this band T2 from weak signals. Is that right?",
  hard_negative: "The system decided this text is not evidence about the band. Do you agree?",
  teacher_disagreement:
    "The teacher's label and the model's label for this text differ. Which one is right?",
  consistency_recheck:
    "This claim was reviewed before. Looking at it fresh, is the model's label right?",
};

/**
 * The answers to offer on a card: the values the server lists in the item's
 * `answers`, in the server's order, with this file's wording where it has
 * one. A value this file does not know is offered under its own name.
 */
export function offeredAnswers(stream: SpotCheckStream, allowed: readonly string[]): SpotAnswer[] {
  const known = SPOT_ANSWERS[stream];
  return allowed.map(
    (value) =>
      known.find((answer) => answer.value === value) ?? {
        value,
        label: value.replaceAll("_", " "),
      },
  );
}

/**
 * The answer for key 1, 2 or 3 on a card of this stream; null when the card
 * has fewer. With `allowed` (the item's `answers`) only those are counted.
 */
export function answerForKey(
  stream: SpotCheckStream,
  index: number,
  allowed?: readonly string[],
): SpotAnswer | null {
  const answers = allowed === undefined ? SPOT_ANSWERS[stream] : offeredAnswers(stream, allowed);
  return answers[index] ?? null;
}

/** "Optional. N of M answered this week." Never phrased as a backlog. */
export function progressLine(answered: number | undefined, offered: number | undefined): string {
  if (answered === undefined || offered === undefined) return "Optional.";
  return `Optional. ${answered} of ${offered} answered this week.`;
}

/**
 * The current week of `GET /review-load` (weeks are oldest first); the
 * spot-check list itself carries no weekly counts.
 */
export function currentWeek(
  weeks: readonly ReviewLoadWeek[] | undefined,
): ReviewLoadWeek | undefined {
  return weeks === undefined || weeks.length === 0 ? undefined : weeks[weeks.length - 1];
}
