/**
 * Web Worker that solves one proof-of-work challenge. Loaded as a module
 * worker from the same origin (`worker-src 'self'`). Protocol in
 * `pow-client.ts`.
 */
import { challengeToken, parseChallenge, solveRange } from "./pow";
import type { PowWorkerRequest, PowWorkerResponse } from "./pow-client";
import { sha256SelfTest } from "./sha256";

/** Nonces tried between two progress messages. */
const SLICE = 50_000;

interface WorkerScope {
  postMessage(message: PowWorkerResponse): void;
  addEventListener(
    type: "message",
    listener: (event: MessageEvent<PowWorkerRequest>) => void,
  ): void;
}

const scope = self as unknown as WorkerScope;

scope.addEventListener("message", (event: MessageEvent<PowWorkerRequest>) => {
  const request = event.data;
  if (request.type !== "solve") return;
  try {
    if (!sha256SelfTest()) {
      scope.postMessage({ type: "error", reason: "self-test" });
      return;
    }
    const parsed = parseChallenge(request.challenge);
    let start = 0;
    for (;;) {
      const nonce = solveRange(parsed, start, SLICE);
      if (nonce !== null) {
        scope.postMessage({
          type: "solved",
          nonce,
          token: challengeToken(request.challenge, nonce),
          hashes: Number.parseInt(nonce, 10) + 1,
        });
        return;
      }
      start += SLICE;
      if (start >= request.maxAttempts) {
        scope.postMessage({ type: "error", reason: "exhausted" });
        return;
      }
      scope.postMessage({ type: "progress", hashes: start });
    }
  } catch (cause) {
    scope.postMessage({
      type: "error",
      reason: cause instanceof Error ? cause.message : "failed",
    });
  }
});
