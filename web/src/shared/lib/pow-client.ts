/**
 * Runs the proof-of-work solver off the main thread.
 *
 * Order of preference:
 *   1. the module Web Worker (`pow.worker.ts`);
 *   2. the same solver on the main thread in short slices, when a worker
 *      cannot be started (very old browser, blocked by policy, unit tests);
 *   3. WebCrypto digests, only if the built-in SHA-256 fails its self-test.
 */
import {
  POW_MAX_ATTEMPTS,
  challengeToken,
  leadingZeroBits,
  parseChallenge,
  solveRange,
  type ParsedChallenge,
  type PowSolution,
} from "./pow";
import { latin1Bytes, sha256SelfTest } from "./sha256";

export interface PowWorkerRequest {
  type: "solve";
  challenge: string;
  maxAttempts: number;
}

export type PowWorkerResponse =
  | { type: "progress"; hashes: number }
  | { type: "solved"; nonce: string; token: string; hashes: number }
  | { type: "error"; reason: string };

export interface SolveOptions {
  signal?: AbortSignal;
  onProgress?: (hashes: number) => void;
  /** Set to false to force the main-thread path. */
  useWorker?: boolean;
  maxAttempts?: number;
}

export class PowAbortedError extends Error {
  constructor() {
    super("proof-of-work cancelled");
    this.name = "AbortError";
  }
}

export class PowFailedError extends Error {
  constructor(reason: string) {
    super(`proof-of-work failed: ${reason}`);
    this.name = "PowFailedError";
  }
}

const MAIN_THREAD_SLICE = 20_000;
const WEBCRYPTO_SLICE = 500;

function nextTask(): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, 0);
  });
}

function createWorker(): Worker | null {
  if (typeof Worker === "undefined") return null;
  try {
    return new Worker(new URL("./pow.worker.ts", import.meta.url), { type: "module" });
  } catch {
    return null;
  }
}

type WorkerOutcome = { kind: "solved"; solution: PowSolution } | { kind: "fallback" };

function solveInWorker(
  worker: Worker,
  challenge: string,
  maxAttempts: number,
  options: SolveOptions,
): Promise<WorkerOutcome> {
  return new Promise<WorkerOutcome>((resolve, reject) => {
    const signal = options.signal;
    const finish = (): void => {
      worker.terminate();
      signal?.removeEventListener("abort", onAbort);
    };
    const onAbort = (): void => {
      finish();
      reject(new PowAbortedError());
    };
    signal?.addEventListener("abort", onAbort);

    worker.onmessage = (event: MessageEvent<PowWorkerResponse>): void => {
      const message = event.data;
      if (message.type === "progress") {
        options.onProgress?.(message.hashes);
        return;
      }
      finish();
      if (message.type === "solved") {
        resolve({
          kind: "solved",
          solution: { nonce: message.nonce, token: message.token, hashes: message.hashes },
        });
      } else if (message.reason === "exhausted") {
        reject(new PowFailedError("no solution found"));
      } else {
        // Self-test failure or an unexpected error inside the worker.
        resolve({ kind: "fallback" });
      }
    };
    // The worker script failed to load or threw at top level.
    worker.onerror = (): void => {
      finish();
      resolve({ kind: "fallback" });
    };

    const request: PowWorkerRequest = { type: "solve", challenge, maxAttempts };
    worker.postMessage(request);
  });
}

async function solveOnMainThread(
  parsed: ParsedChallenge,
  maxAttempts: number,
  options: SolveOptions,
): Promise<PowSolution> {
  for (let start = 0; start < maxAttempts; start += MAIN_THREAD_SLICE) {
    if (options.signal?.aborted) throw new PowAbortedError();
    const nonce = solveRange(parsed, start, MAIN_THREAD_SLICE);
    if (nonce !== null) {
      return {
        nonce,
        token: challengeToken(parsed.raw, nonce),
        hashes: Number.parseInt(nonce, 10) + 1,
      };
    }
    options.onProgress?.(start + MAIN_THREAD_SLICE);
    await nextTask();
  }
  throw new PowFailedError("no solution found");
}

async function solveWithWebCrypto(
  parsed: ParsedChallenge,
  maxAttempts: number,
  options: SolveOptions,
): Promise<PowSolution> {
  if (typeof crypto === "undefined" || crypto.subtle === undefined) {
    throw new PowFailedError("no SHA-256 implementation available");
  }
  for (let n = 0; n < maxAttempts; n += 1) {
    if (n % WEBCRYPTO_SLICE === 0) {
      if (options.signal?.aborted) throw new PowAbortedError();
      if (n > 0) options.onProgress?.(n);
    }
    const nonce = String(n);
    const nonceBytes = latin1Bytes(nonce);
    const message = new Uint8Array(parsed.salt.length + nonceBytes.length);
    message.set(parsed.salt, 0);
    message.set(nonceBytes, parsed.salt.length);
    const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", message));
    if (leadingZeroBits(digest) >= parsed.difficulty) {
      return { nonce, token: challengeToken(parsed.raw, nonce), hashes: n + 1 };
    }
  }
  throw new PowFailedError("no solution found");
}

/**
 * Solves `challenge` and resolves with the header token. Rejects with a
 * `ChallengeFormatError` for a malformed challenge, an `AbortError` when
 * cancelled and a `PowFailedError` when no solution could be computed.
 */
export async function solveChallengeAsync(
  challenge: string,
  options: SolveOptions = {},
): Promise<PowSolution> {
  const parsed = parseChallenge(challenge);
  const maxAttempts = options.maxAttempts ?? POW_MAX_ATTEMPTS;
  if (options.signal?.aborted) throw new PowAbortedError();

  if (!sha256SelfTest()) {
    return solveWithWebCrypto(parsed, maxAttempts, options);
  }
  if (options.useWorker !== false) {
    const worker = createWorker();
    if (worker !== null) {
      const outcome = await solveInWorker(worker, challenge, maxAttempts, options);
      if (outcome.kind === "solved") return outcome.solution;
    }
  }
  return solveOnMainThread(parsed, maxAttempts, options);
}
