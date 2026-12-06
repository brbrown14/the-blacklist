import { describe, expect, it } from "vitest";

import {
  ChallengeFormatError,
  challengeToken,
  createZeroBitCounter,
  leadingZeroBits,
  parseChallenge,
  powZeroBits,
  solveChallenge,
  solveRange,
  verifySolution,
} from "@/shared/lib/pow";
import { solveChallengeAsync } from "@/shared/lib/pow-client";
import { latin1Bytes, sha256, sha256SelfTest, toHex } from "@/shared/lib/sha256";

const SALT = "q83vEjRWeJCrze8SNFZ4kA";
const challenge = (bits: number): string => `v1.1741000000.${bits}.${SALT}.bWFjLXBsYWNlaG9sZGVy`;

describe("sha256", () => {
  it("matches the FIPS 180-4 vectors", () => {
    expect(toHex(sha256(new Uint8Array(0)))).toBe(
      "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    );
    expect(toHex(sha256(latin1Bytes("abc")))).toBe(
      "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    );
    expect(sha256SelfTest()).toBe(true);
  });

  it("handles messages around the block boundary", () => {
    // 55, 56 and 64 bytes exercise one-block and two-block padding.
    for (const length of [55, 56, 64, 119, 120]) {
      const digest = sha256(latin1Bytes("a".repeat(length)));
      expect(digest).toHaveLength(32);
    }
    expect(
      toHex(sha256(latin1Bytes("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"))),
    ).toBe("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
  });
});

describe("leadingZeroBits", () => {
  it("counts bits across bytes", () => {
    expect(leadingZeroBits(new Uint8Array([0x80]))).toBe(0);
    expect(leadingZeroBits(new Uint8Array([0x01]))).toBe(7);
    expect(leadingZeroBits(new Uint8Array([0x00, 0x10]))).toBe(11);
    expect(leadingZeroBits(new Uint8Array([0x00, 0x00, 0x00]))).toBe(24);
  });
});

describe("parseChallenge", () => {
  it("reads the fields and keeps the salt as text bytes", () => {
    const parsed = parseChallenge(challenge(20));
    expect(parsed.version).toBe("v1");
    expect(parsed.issuedAt).toBe(1741000000);
    expect(parsed.difficulty).toBe(20);
    expect(Array.from(parsed.salt)).toEqual(Array.from(latin1Bytes(SALT)));
  });

  it("rejects malformed challenges", () => {
    expect(() => parseChallenge("v1.1.20.salt")).toThrow(ChallengeFormatError);
    expect(() => parseChallenge(`v2.1741000000.20.${SALT}.mac`)).toThrow(ChallengeFormatError);
    expect(() => parseChallenge(`v1.abc.20.${SALT}.mac`)).toThrow(ChallengeFormatError);
    expect(() => parseChallenge(`v1.1741000000.99.${SALT}.mac`)).toThrow(ChallengeFormatError);
    expect(() => parseChallenge("v1.1741000000.20..mac")).toThrow(ChallengeFormatError);
  });
});

describe("solver", () => {
  it("fast path agrees with the reference hash", () => {
    const salt = latin1Bytes(SALT);
    const fast = createZeroBitCounter(salt);
    for (const nonce of ["0", "1", "42", "999999", "1234567890"]) {
      expect(fast(nonce)).toBe(powZeroBits(salt, nonce));
    }
  });

  it("finds a nonce that meets the difficulty", () => {
    const solution = solveChallenge(challenge(10));
    expect(solution).not.toBeNull();
    if (solution === null) return;
    expect(solution.token).toBe(`${challenge(10)}.${solution.nonce}`);
    expect(verifySolution(challenge(10), solution.nonce)).toBe(true);
    expect(powZeroBits(latin1Bytes(SALT), solution.nonce)).toBeGreaterThanOrEqual(10);
    // The first hit is returned: no smaller nonce solves it.
    expect(solveRange(parseChallenge(challenge(10)), 0, Number(solution.nonce))).toBeNull();
  });

  it("accepts any nonce at difficulty 0 and gives up within the bound", () => {
    expect(solveChallenge(challenge(0))?.nonce).toBe("0");
    expect(solveChallenge(challenge(30), 50)).toBeNull();
  });

  it("builds the header token and rejects non-numeric nonces", () => {
    expect(challengeToken("c", "7")).toBe("c.7");
    expect(verifySolution(challenge(0), "abc")).toBe(false);
  });

  it("solves asynchronously without a worker", async () => {
    const solution = await solveChallengeAsync(challenge(8), { useWorker: false });
    expect(verifySolution(challenge(8), solution.nonce)).toBe(true);
  });

  it("rejects when aborted", async () => {
    const controller = new AbortController();
    controller.abort();
    await expect(
      solveChallengeAsync(challenge(8), { signal: controller.signal, useWorker: false }),
    ).rejects.toMatchObject({ name: "AbortError" });
  });
});
