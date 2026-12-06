/**
 * Proof-of-work for the public POSTs. `prepare()` is called when the visitor
 * first focuses a form, so the token is usually ready by submit;
 * `getToken()` waits for it (and fetches a fresh challenge when the old one
 * is used up or about to expire). A token is single-use.
 */
import { useCallback, useEffect, useRef, useState } from "react";

import { ProblemError } from "@/shared/api/client";
import { fetchChallenge } from "@/shared/api/public-queries";
import type { Challenge } from "@/shared/api/types";
import { sleep } from "@/shared/lib/misc";
import { solveChallengeAsync } from "@/shared/lib/pow-client";

export type ChallengeStatus = "idle" | "working" | "ready" | "error";

/** Minimum time between challenge issue and submit (abuse-protection.md). */
const MIN_FILL_MS = 3000;
/** A token this close to expiry is not used. */
const EXPIRY_MARGIN_MS = 15_000;

interface Solved {
  /** Null when the server runs without a challenge (`captcha = "off"`). */
  token: string | null;
  fetchedAt: number;
  expiresAt: number;
}

interface Job {
  promise: Promise<Solved>;
  controller: AbortController;
  solved: Solved | null;
}

export interface ChallengeHandle {
  status: ChallengeStatus;
  /** Starts fetching and solving in the background. Idempotent. */
  prepare: () => void;
  /** Resolves with the header value (or null when no challenge is in use). */
  getToken: () => Promise<string | null>;
}

async function fetchAndSolve(signal: AbortSignal): Promise<Solved> {
  const fetchedAt = Date.now();
  let challenge: Challenge;
  try {
    challenge = await fetchChallenge(signal);
  } catch (error) {
    // No challenge endpoint: the deployment does not use one.
    if (error instanceof ProblemError && error.status === 404) {
      return { token: null, fetchedAt, expiresAt: Number.POSITIVE_INFINITY };
    }
    throw error;
  }
  const solution = await solveChallengeAsync(challenge.challenge, { signal });
  const expires = Date.parse(challenge.expires_at);
  return {
    token: solution.token,
    fetchedAt,
    expiresAt: Number.isNaN(expires) ? fetchedAt + 240_000 : expires,
  };
}

export function useChallenge(): ChallengeHandle {
  const [status, setStatus] = useState<ChallengeStatus>("idle");
  const jobRef = useRef<Job | null>(null);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      jobRef.current?.controller.abort();
      jobRef.current = null;
    };
  }, []);

  const start = useCallback((): Job => {
    const controller = new AbortController();
    const job: Job = { controller, solved: null, promise: fetchAndSolve(controller.signal) };
    jobRef.current = job;
    setStatus("working");
    job.promise.then(
      (solved) => {
        job.solved = solved;
        if (mounted.current && jobRef.current === job) setStatus("ready");
      },
      () => {
        if (mounted.current && jobRef.current === job) {
          jobRef.current = null;
          setStatus("error");
        }
      },
    );
    return job;
  }, []);

  const prepare = useCallback((): void => {
    if (jobRef.current === null) start();
  }, [start]);

  const getToken = useCallback(async (): Promise<string | null> => {
    let job = jobRef.current;
    if (
      job === null ||
      (job.solved !== null && job.solved.expiresAt - Date.now() < EXPIRY_MARGIN_MS)
    ) {
      job?.controller.abort();
      job = start();
    }
    const solved = await job.promise;
    const wait = MIN_FILL_MS - (Date.now() - solved.fetchedAt);
    if (wait > 0) await sleep(wait);
    // Single use: the next call fetches a new challenge.
    if (jobRef.current === job) {
      jobRef.current = null;
      if (mounted.current) setStatus("idle");
    }
    return solved.token;
  }, [start]);

  return { status, prepare, getToken };
}

/**
 * Runs a challenged POST. If the server rejects the token (expired, replayed
 * or a rotated secret), one more attempt is made with a fresh challenge.
 */
export async function withChallenge<T>(
  challenge: ChallengeHandle,
  send: (token: string | null) => Promise<T>,
): Promise<T> {
  const token = await challenge.getToken();
  try {
    return await send(token);
  } catch (error) {
    if (error instanceof ProblemError && error.isChallengeFailure) {
      return send(await challenge.getToken());
    }
    throw error;
  }
}
