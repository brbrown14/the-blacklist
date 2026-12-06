/**
 * Proof-of-work challenge (abuse-protection.md, ADR W-09).
 *
 * Challenge string:  `v1.<issued_at>.<difficulty>.<salt_b64>.<mac_b64>`
 * Task:              find a nonce such that SHA-256(salt || nonce) has at
 *                    least `difficulty` leading zero bits.
 * Request header:    `X-BB-Challenge: <challenge>.<nonce>`
 *
 * As implemented by the server (`crates/bb-api/src/public/challenge.rs`):
 *   - `salt` in the hash input is the salt TEXT exactly as it appears in the
 *     challenge (base64url, not decoded); its ASCII bytes are hashed.
 *   - `nonce` is 1–64 characters of [A-Za-z0-9_-]; this solver uses decimal
 *     counters ("0", "1", …). Its ASCII bytes follow the salt bytes.
 *   - The header is the challenge string exactly as issued, a dot, the nonce.
 *
 * Everything here is pure and synchronous so that it runs unchanged in the
 * Web Worker, on the main thread (fallback) and in unit tests.
 */
import { SHA256_IV, latin1Bytes, sha256, sha256Compress } from "./sha256";

export const POW_ALGORITHM = "sha256-leading-zero-bits";

/** Difficulty is capped at 26 bits by the server; refuse anything absurd. */
export const POW_MAX_DIFFICULTY = 32;

export interface ParsedChallenge {
  /** The challenge exactly as issued. */
  raw: string;
  version: string;
  /** Unix seconds. */
  issuedAt: number;
  difficulty: number;
  /** ASCII bytes of the salt text (hashed as text, not decoded). */
  salt: Uint8Array;
}

export interface PowSolution {
  nonce: string;
  /** Value for the `X-BB-Challenge` header. */
  token: string;
  /** Number of hashes tried. */
  hashes: number;
}

export class ChallengeFormatError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "ChallengeFormatError";
  }
}

export function parseChallenge(challenge: string): ParsedChallenge {
  const parts = challenge.split(".");
  if (parts.length !== 5) {
    throw new ChallengeFormatError("challenge must have five dot-separated parts");
  }
  const [version, issuedAtText, difficultyText, saltText] = parts;
  if (version !== "v1") {
    throw new ChallengeFormatError(`unsupported challenge version ${String(version)}`);
  }
  if (!/^\d{1,12}$/.test(issuedAtText ?? "") || !/^\d{1,3}$/.test(difficultyText ?? "")) {
    throw new ChallengeFormatError("challenge fields are not numeric");
  }
  const difficulty = Number.parseInt(difficultyText ?? "", 10);
  if (difficulty > POW_MAX_DIFFICULTY) {
    throw new ChallengeFormatError(`difficulty ${difficulty} is out of range`);
  }
  if (!/^[A-Za-z0-9_\-+/=]+$/.test(saltText ?? "")) {
    throw new ChallengeFormatError("salt is empty or not base64 text");
  }
  const salt = latin1Bytes(saltText ?? "");
  return {
    raw: challenge,
    version: "v1",
    issuedAt: Number.parseInt(issuedAtText ?? "", 10),
    difficulty,
    salt,
  };
}

/** Number of leading zero bits of a byte string (a 32-byte digest gives 0–256). */
export function leadingZeroBits(bytes: Uint8Array): number {
  let bits = 0;
  for (let i = 0; i < bytes.length; i += 1) {
    const byte = bytes[i];
    if (byte === 0) {
      bits += 8;
      continue;
    }
    return bits + (Math.clz32(byte) - 24);
  }
  return bits;
}

function leadingZeroBitsOfState(state: Uint32Array): number {
  let bits = 0;
  for (let i = 0; i < state.length; i += 1) {
    const word = state[i];
    if (word === 0) {
      bits += 32;
      continue;
    }
    return bits + Math.clz32(word);
  }
  return bits;
}

/** Reference (slow) path: hashes `salt || nonce` with the general routine. */
export function powZeroBits(salt: Uint8Array, nonce: string): number {
  const nonceBytes = latin1Bytes(nonce);
  const message = new Uint8Array(salt.length + nonceBytes.length);
  message.set(salt, 0);
  message.set(nonceBytes, salt.length);
  return leadingZeroBits(sha256(message));
}

/**
 * Returns a function that gives the leading zero bits of
 * SHA-256(salt || nonce). Messages that fit one block (≤ 55 bytes, always
 * the case for a 22-character salt) reuse one buffer and skip all allocation.
 */
export function createZeroBitCounter(salt: Uint8Array): (nonce: string) => number {
  const block = new Uint8Array(64);
  const state = new Uint32Array(8);
  const saltLength = salt.length;
  return (nonce: string): number => {
    const total = saltLength + nonce.length;
    if (total > 55) return powZeroBits(salt, nonce);
    block.fill(0);
    block.set(salt, 0);
    for (let i = 0; i < nonce.length; i += 1) {
      block[saltLength + i] = nonce.charCodeAt(i) & 0xff;
    }
    block[total] = 0x80;
    const bitLength = total * 8;
    block[62] = (bitLength >>> 8) & 0xff;
    block[63] = bitLength & 0xff;
    state.set(SHA256_IV);
    sha256Compress(state, block, 0);
    return leadingZeroBitsOfState(state);
  };
}

/**
 * Tries the nonces `start … start + count - 1`. Returns the first that meets
 * the difficulty, or null. Callers run it in slices so they can report
 * progress and stay cancellable.
 */
export function solveRange(parsed: ParsedChallenge, start: number, count: number): string | null {
  const zeroBits = createZeroBitCounter(parsed.salt);
  const end = start + count;
  for (let n = start; n < end; n += 1) {
    const nonce = String(n);
    if (zeroBits(nonce) >= parsed.difficulty) return nonce;
  }
  return null;
}

export function challengeToken(challenge: string, nonce: string): string {
  return `${challenge}.${nonce}`;
}

/** Hard stop: 2^32 attempts is ~4,000 times the expected work at 20 bits. */
export const POW_MAX_ATTEMPTS = 0x100000000;

/**
 * Solves a challenge synchronously. `maxAttempts` bounds the search; null
 * means no solution was found within it.
 */
export function solveChallenge(
  challenge: string,
  maxAttempts: number = POW_MAX_ATTEMPTS,
): PowSolution | null {
  const parsed = parseChallenge(challenge);
  const zeroBits = createZeroBitCounter(parsed.salt);
  for (let n = 0; n < maxAttempts; n += 1) {
    const nonce = String(n);
    if (zeroBits(nonce) >= parsed.difficulty) {
      return { nonce, token: challengeToken(challenge, nonce), hashes: n + 1 };
    }
  }
  return null;
}

/** Checks a nonce with the reference path (used by tests and as a final guard). */
export function verifySolution(challenge: string, nonce: string): boolean {
  const parsed = parseChallenge(challenge);
  return /^\d+$/.test(nonce) && powZeroBits(parsed.salt, nonce) >= parsed.difficulty;
}
