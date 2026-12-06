/**
 * Screen 16: spot checks. Optional cards; each answer is a label. Keys 1–3
 * answer the focused card, j/k move, o opens the band.
 */
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState, type ReactElement } from "react";

import { answerSpotCheck, getReviewLoad, listSpotChecks } from "../api/endpoints";
import { keys } from "../api/keys";
import type { SpotCheck, SpotCheckAnswered, SpotCheckEntity, SpotCheckPayload } from "../api/types";
import { ClaimSummary } from "../components/ClaimSummary";
import { ShortcutLegend } from "../components/ShortcutHelp";
import { TierBadge } from "../components/TierBadge";
import {
  Badge,
  Button,
  cx,
  EmptyState,
  ErrorNotice,
  Loading,
  Notice,
  PageHeader,
} from "../components/ui";
import { formatUntil, formatYears } from "../lib/format";
import { useCan } from "../lib/me";
import { SPOT_CHECK_SHORTCUTS } from "../lib/shortcuts";
import {
  answerForKey,
  currentWeek,
  offeredAnswers,
  progressLine,
  STREAM_LABELS,
  STREAM_QUESTIONS,
} from "../lib/spotChecks";
import { useShortcuts } from "../lib/useShortcuts";

/** The review-load query the dashboard also uses; its last week has the spot-check counts. */
const LOAD_WEEKS = 12;

interface AnswerInput {
  card: SpotCheck;
  answer: string;
}

/** Stored JSON shown as text; the API passes these values through as stored. */
function jsonText(value: unknown): string | null {
  if (value === null || value === undefined) return null;
  if (typeof value === "string") return value.length > 0 ? value : null;
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return null;
  }
}

/** Which entity the card is about. */
function EntityLine({ entity }: { entity: SpotCheckEntity }): ReactElement {
  return (
    <div className="mb-2 rounded border-2 border-slate-700 bg-white p-2">
      <p>
        <Link
          to="/review/$entityId"
          params={{ entityId: entity.id }}
          className="font-semibold text-blue-800 underline"
        >
          {entity.name}
        </Link>{" "}
        <span className="text-slate-700">({entity.kind})</span>
      </p>
      <p className="text-sm text-slate-700">
        {entity.country ?? "country unknown"} · {formatYears(entity.begin_year, entity.end_year)}
        {entity.disambiguation ? ` · ${entity.disambiguation}` : ""}
      </p>
    </div>
  );
}

/**
 * The teacher label row behind a card. The API passes `label` and `located`
 * through as stored, so they are shown as text, never interpreted.
 */
function TeacherLabel({ payload }: { payload: SpotCheckPayload }): ReactElement {
  const label = jsonText(payload.label);
  const located = jsonText(payload.located);
  return (
    <div className="mb-2 rounded border border-slate-400 p-2 text-sm">
      <p className="font-semibold">
        Teacher label{payload.teacher_version ? ` (${payload.teacher_version})` : ""}
        {payload.lang ? ` · language ${payload.lang}` : ""}
      </p>
      {label !== null ? (
        <pre className="bb-evidence mt-1 whitespace-pre-wrap break-words">{label}</pre>
      ) : (
        <p className="text-slate-700">No label stored.</p>
      )}
      {located !== null ? (
        <>
          <p className="mt-1 font-semibold">Located in the text</p>
          <pre className="bb-evidence mt-1 whitespace-pre-wrap break-words">{located}</pre>
        </>
      ) : null}
    </div>
  );
}

function Card({
  card,
  focused,
  canAnswer,
  busy,
  now,
  onFocus,
  onAnswer,
}: {
  card: SpotCheck;
  focused: boolean;
  canAnswer: boolean;
  busy: boolean;
  now: number;
  onFocus: () => void;
  onAnswer: (input: AnswerInput) => void;
}): ReactElement {
  const answers = offeredAnswers(card.stream, card.answers);
  return (
    <li>
      <article
        aria-current={focused ? "true" : undefined}
        className={cx(
          "rounded border bg-white p-3",
          focused ? "border-2 border-blue-700" : "border-slate-300",
        )}
        onFocus={onFocus}
        onClick={onFocus}
      >
        <div className="mb-2 flex flex-wrap items-center gap-2">
          <Badge tone="neutral">{STREAM_LABELS[card.stream]}</Badge>
          {focused ? <Badge tone="info">focused card</Badge> : null}
          {card.entity && card.entity.tier !== null ? (
            <TierBadge tier={card.entity.tier} compact />
          ) : null}
          <span className="text-sm text-slate-700">
            expires {formatUntil(card.expires_at, now)}
          </span>
        </div>
        <p className="mb-2 font-medium">{STREAM_QUESTIONS[card.stream]}</p>
        {card.entity ? <EntityLine entity={card.entity} /> : null}
        {card.claim ? (
          <div className="mb-2">
            <ClaimSummary claim={card.claim} />
          </div>
        ) : null}
        {/*
          A teacher_disagreement item carries only the teacher's label row:
          the API has no pair of labels to show side by side, so "a" is the
          teacher's label above and "b" the model's label on the claim.
        */}
        {card.payload ? <TeacherLabel payload={card.payload} /> : null}
        {card.stream === "teacher_disagreement" ? (
          <p className="mb-2 text-sm text-slate-700">
            Label A is the teacher label shown above; label B is the model’s label
            {card.claim ? " on the claim" : ""}.
          </p>
        ) : null}
        {canAnswer ? (
          <div className="flex flex-wrap gap-2">
            {answers.map((answer, index) => (
              <Button
                key={answer.value}
                busy={busy}
                onClick={() => {
                  onAnswer({ card, answer: answer.value });
                }}
              >
                {index + 1}. {answer.label}
              </Button>
            ))}
          </div>
        ) : null}
      </article>
    </li>
  );
}

export function SpotChecksScreen(): ReactElement {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  // The API asks for `review_claim` on `POST /spot-checks/{id}/answer`.
  const canAnswer = useCan("review_claim");
  const page = useQuery({ queryKey: keys.spotChecks, queryFn: () => listSpotChecks() });
  // `GET /spot-checks` has no weekly counts; `GET /review-load` has them per week.
  const load = useQuery({
    queryKey: keys.reviewLoad(LOAD_WEEKS),
    queryFn: () => getReviewLoad(LOAD_WEEKS),
  });
  const [focus, setFocus] = useState(0);
  const [last, setLast] = useState<SpotCheckAnswered | null>(null);

  // `pending=true` already excludes these; the filter guards a stale cache.
  const cards = (page.data?.items ?? []).filter(
    (card) => card.answered_at === null && !card.expired,
  );
  const index = Math.min(focus, Math.max(cards.length - 1, 0));
  const current = cards[index] ?? null;
  const week = currentWeek(load.data?.weeks);
  const now = Date.now();

  const answer = useMutation({
    mutationFn: (input: AnswerInput) =>
      answerSpotCheck(input.card.id, input.card.etag, { answer: input.answer }),
    onSuccess: (result) => {
      setLast(result);
      void queryClient.invalidateQueries({ queryKey: keys.spotChecks });
      void queryClient.invalidateQueries({ queryKey: keys.reviewLoad(LOAD_WEEKS) });
      void queryClient.invalidateQueries({ queryKey: keys.dashboard });
    },
  });

  useShortcuts(
    SPOT_CHECK_SHORTCUTS,
    (action) => {
      if (action === "card.next") setFocus(Math.min(index + 1, Math.max(cards.length - 1, 0)));
      else if (action === "card.previous") setFocus(Math.max(index - 1, 0));
      else if (action === "open.band") {
        if (current?.entity) {
          void navigate({ to: "/review/$entityId", params: { entityId: current.entity.id } });
        }
      } else if (current !== null && canAnswer && !answer.isPending) {
        const key = action === "answer.1" ? 0 : action === "answer.2" ? 1 : 2;
        const picked = answerForKey(current.stream, key, current.answers);
        if (picked !== null) answer.mutate({ card: current, answer: picked.value });
      }
    },
    { enabled: cards.length > 0 },
  );

  return (
    <div>
      <PageHeader
        title="Spot checks"
        description={progressLine(week?.spot_checks_answered, week?.spot_checks_offered)}
      />
      <p className="mb-3 max-w-4xl text-slate-700">
        Each answer is recorded as a label and helps measure how well the system does. Cards expire
        on their own; nothing here blocks publication.
      </p>
      {last ? (
        <div className="mb-3">
          <Notice tone="ok" title="Answer recorded">
            {`Recorded as “${last.answer.replaceAll("_", " ")}”.`}
          </Notice>
        </div>
      ) : null}
      {answer.isError ? (
        <div className="mb-3">
          {/* 409 `already_answered` / `expired` and 412: reload the list. */}
          <ErrorNotice
            error={answer.error}
            onReload={() => {
              answer.reset();
              void page.refetch();
            }}
          />
        </div>
      ) : null}
      {page.isPending ? <Loading /> : null}
      {page.isError ? (
        <ErrorNotice
          error={page.error}
          onRetry={() => {
            void page.refetch();
          }}
        />
      ) : null}
      {page.isSuccess && cards.length === 0 ? (
        <EmptyState>No spot checks are waiting. That is fine: they are optional.</EmptyState>
      ) : null}
      <ul className="space-y-3">
        {cards.map((card, i) => (
          <Card
            key={card.id}
            card={card}
            focused={i === index}
            canAnswer={canAnswer}
            busy={answer.isPending && answer.variables.card.id === card.id}
            now={now}
            onFocus={() => {
              setFocus(i);
            }}
            onAnswer={(input) => {
              answer.mutate(input);
            }}
          />
        ))}
      </ul>
      <div className="mt-3">
        <ShortcutLegend bindings={SPOT_CHECK_SHORTCUTS} />
      </div>
    </div>
  );
}
