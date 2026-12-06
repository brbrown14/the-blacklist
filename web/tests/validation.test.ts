import { describe, expect, it } from "vitest";

import {
  LIMITS,
  buildDisputeBody,
  buildTipBody,
  charCount,
  isPublicHost,
  isSearchableQuery,
  normaliseCountry,
  normaliseDisputeRef,
  parseUrlLines,
  validateClaimIds,
  validateClaimantRole,
  validateConsent,
  validateDisputeBody,
  validateEntityName,
  validateEvidenceUrls,
  validateHttpUrl,
  validateOptionalEmail,
  validateTipNote,
  validateTipUrl,
} from "@/shared/lib/validation";
import { safeHttpUrl } from "@/shared/lib/url";

describe("dispute body", () => {
  it("requires 50 to 5,000 characters after trimming", () => {
    expect(validateDisputeBody("   ")).toEqual({ code: "required" });
    expect(validateDisputeBody("x".repeat(49))).toEqual({ code: "too_short", limit: 50 });
    expect(validateDisputeBody(`  ${"x".repeat(50)}  `)).toBeNull();
    expect(validateDisputeBody("x".repeat(5000))).toBeNull();
    expect(validateDisputeBody("x".repeat(5001))).toEqual({ code: "too_long", limit: 5000 });
  });

  it("counts characters, not UTF-16 units", () => {
    expect(charCount("𝔅𝔩𝔞𝔠𝔨")).toBe(5);
    expect(charCount("é")).toBe(1);
  });
});

describe("contact e-mail", () => {
  it("is optional and checked for syntax and length", () => {
    expect(validateOptionalEmail("")).toBeNull();
    expect(validateOptionalEmail("name@example.org")).toBeNull();
    expect(validateOptionalEmail("name@example")).toEqual({ code: "email_invalid" });
    expect(validateOptionalEmail("no at sign")).toEqual({ code: "email_invalid" });
    expect(validateOptionalEmail(`${"a".repeat(250)}@example.org`)).toEqual({
      code: "too_long",
      limit: LIMITS.emailMax,
    });
  });
});

describe("URLs", () => {
  it("accepts http and https on public hosts only", () => {
    expect(validateHttpUrl("https://example.org/statement")).toBeNull();
    expect(validateHttpUrl("http://example.org")).toBeNull();
    expect(validateHttpUrl("")).toEqual({ code: "required" });
    expect(validateHttpUrl("not a url")).toEqual({ code: "url_invalid" });
    expect(validateHttpUrl("ftp://example.org/x")).toEqual({ code: "url_scheme" });
    expect(validateHttpUrl("javascript:alert(1)")).toEqual({ code: "url_scheme" });
    expect(validateHttpUrl("http://localhost/x")).toEqual({ code: "url_host" });
    expect(validateHttpUrl("http://127.0.0.1/x")).toEqual({ code: "url_host" });
    expect(validateHttpUrl("http://[::1]/x")).toEqual({ code: "url_host" });
    expect(validateHttpUrl("http://intranet/x")).toEqual({ code: "url_host" });
    expect(validateHttpUrl(`https://example.org/${"a".repeat(500)}`)).toEqual({
      code: "too_long",
      limit: 500,
    });
  });

  it("knows public hosts", () => {
    expect(isPublicHost("example.org")).toBe(true);
    expect(isPublicHost("printer.local")).toBe(false);
    expect(isPublicHost("10.0.0.1")).toBe(false);
  });

  it("validates the evidence list line by line", () => {
    expect(parseUrlLines(" https://a.example/1 \n\n https://b.example/2\r\n")).toEqual([
      "https://a.example/1",
      "https://b.example/2",
    ]);
    expect(validateEvidenceUrls("")).toBeNull();
    expect(validateEvidenceUrls("https://a.example/1\nnope")).toEqual({
      code: "url_invalid",
      line: 2,
    });
    const eleven = Array.from({ length: 11 }, (_, i) => `https://a.example/${i}`).join("\n");
    expect(validateEvidenceUrls(eleven)).toEqual({ code: "too_many", limit: 10 });
  });

  it("refuses tips that point at excluded platforms", () => {
    expect(validateTipUrl("https://example.org/interview")).toBeNull();
    expect(validateTipUrl("https://x.com/someone/status/1")).toEqual({ code: "url_excluded" });
    expect(validateTipUrl("https://www.instagram.com/p/abc")).toEqual({ code: "url_excluded" });
    expect(validateTipUrl("https://m.facebook.com/page")).toEqual({ code: "url_excluded" });
    expect(validateTipUrl("https://rateyourmusic.com/artist/x")).toEqual({ code: "url_excluded" });
    expect(validateTipUrl("https://notx.com/page")).toBeNull();
    expect(validateTipUrl("https://x.com/a", [])).toBeNull();
  });

  it("only turns http(s) URLs into links", () => {
    expect(safeHttpUrl("https://example.org/a")).toBe("https://example.org/a");
    expect(safeHttpUrl("javascript:alert(1)")).toBeNull();
    expect(safeHttpUrl("data:text/html,x")).toBeNull();
    expect(safeHttpUrl(null)).toBeNull();
  });
});

describe("other dispute and tip fields", () => {
  it("checks role, consent and claim count", () => {
    expect(validateClaimantRole("")).toEqual({ code: "required" });
    expect(validateClaimantRole("band_member")).toBeNull();
    expect(validateClaimantRole("journalist")).toEqual({ code: "role_invalid" });
    expect(validateConsent(false)).toEqual({ code: "consent_required" });
    expect(validateConsent(true)).toBeNull();
    expect(validateClaimIds(Array.from({ length: 20 }, (_, i) => String(i)))).toBeNull();
    expect(validateClaimIds(Array.from({ length: 21 }, (_, i) => String(i)))).toEqual({
      code: "too_many",
      limit: 20,
    });
  });

  it("checks the tip note and entity name", () => {
    expect(validateTipNote("")).toBeNull();
    expect(validateTipNote("x".repeat(1001))).toEqual({ code: "too_long", limit: 1000 });
    expect(validateEntityName(" ")).toEqual({ code: "required" });
    expect(validateEntityName("x".repeat(201))).toEqual({ code: "too_long", limit: 200 });
    expect(validateEntityName("Example Band")).toBeNull();
  });

  it("builds the dispute body the API expects", () => {
    const body = buildDisputeBody({
      entityId: "e",
      assessmentId: "a",
      claimIds: ["c1"],
      claimantRole: "third_party",
      contactEmail: " name@example.org ",
      body: `  ${"x".repeat(60)}  `,
      evidenceUrls: "https://example.org/1\n",
      consent: true,
    });
    expect(body).toEqual({
      entity_id: "e",
      assessment_id: "a",
      claim_ids: ["c1"],
      claimant_role: "third_party",
      contact_email: "name@example.org",
      body: "x".repeat(60),
      evidence_urls: ["https://example.org/1"],
      consent: true,
    });
    expect(
      buildDisputeBody({
        entityId: "e",
        assessmentId: "a",
        claimIds: [],
        claimantRole: "third_party",
        contactEmail: "",
        body: "x".repeat(60),
        evidenceUrls: "",
        consent: false,
      }),
    ).toBeNull();
  });

  it("builds the tip body with either an ID or a name", () => {
    expect(
      buildTipBody({ entityId: "e", entityName: "ignored", url: " https://a.example ", note: "" }),
    ).toEqual({
      entity_id: "e",
      entity_name: null,
      url: "https://a.example",
      note: null,
    });
    expect(
      buildTipBody({ entityId: null, entityName: " Band ", url: "https://a.example", note: " n " }),
    ).toEqual({
      entity_id: null,
      entity_name: "Band",
      url: "https://a.example",
      note: "n",
    });
  });
});

describe("search and references", () => {
  it("needs 2 to 100 characters", () => {
    expect(isSearchableQuery(" a ")).toBe(false);
    expect(isSearchableQuery("ab")).toBe(true);
    expect(isSearchableQuery("x".repeat(101))).toBe(false);
  });

  it("normalises country codes", () => {
    expect(normaliseCountry(" pl ")).toBe("PL");
    expect(normaliseCountry("Poland")).toBeNull();
    expect(normaliseCountry(undefined)).toBeNull();
  });

  it("normalises dispute references as typed", () => {
    expect(normaliseDisputeRef("D-7K3M-9QXT-2HFA")).toBe("D-7K3M-9QXT-2HFA");
    expect(normaliseDisputeRef(" d7k3m 9qxt 2hfa ")).toBe("D-7K3M-9QXT-2HFA");
    expect(normaliseDisputeRef("7K3M-9QXT-2HFA")).toBe("D-7K3M-9QXT-2HFA");
    expect(normaliseDisputeRef("D-OK3M-9QXT-2HFI")).toBe("D-0K3M-9QXT-2HF1");
    expect(normaliseDisputeRef("D-7K3M-9QXT")).toBeNull();
    expect(normaliseDisputeRef("D-7K3M-9QXT-2HFU")).toBeNull();
  });
});
