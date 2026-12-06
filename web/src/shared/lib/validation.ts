/**
 * Client-side validation for the public forms. The rules mirror the API
 * (api-spec.md "POST /disputes", "POST /tips"; abuse-protection.md "Input
 * validation"); the server stays authoritative. Functions are pure and
 * return an issue code, which the forms map to catalogue messages.
 */
import type { DisputeCreate, TipCreate } from "../api/types";
import { hostMatchesDomain } from "./url";

export const LIMITS = {
  disputeBodyMin: 50,
  disputeBodyMax: 5000,
  emailMax: 254,
  urlMax: 500,
  evidenceUrlsMax: 10,
  claimIdsMax: 20,
  tipNoteMax: 1000,
  entityNameMax: 200,
  searchMin: 2,
  searchMax: 100,
} as const;

export type IssueCode =
  | "required"
  | "too_short"
  | "too_long"
  | "too_many"
  | "email_invalid"
  | "url_invalid"
  | "url_scheme"
  | "url_host"
  | "url_excluded"
  | "role_invalid"
  | "consent_required";

export interface ValidationIssue {
  code: IssueCode;
  /** The limit that was broken, for `too_short`, `too_long`, `too_many`. */
  limit?: number;
  /** 1-based line of the offending entry in a multi-line field. */
  line?: number;
}

/** Length in characters (code points) after NFC normalisation, as the server counts. */
export function charCount(text: string): number {
  return Array.from(text.normalize("NFC")).length;
}

export function validateDisputeBody(text: string): ValidationIssue | null {
  const trimmed = text.trim();
  if (trimmed.length === 0) return { code: "required" };
  const length = charCount(trimmed);
  if (length < LIMITS.disputeBodyMin) return { code: "too_short", limit: LIMITS.disputeBodyMin };
  if (length > LIMITS.disputeBodyMax) return { code: "too_long", limit: LIMITS.disputeBodyMax };
  return null;
}

/** One `@`, a non-empty local part, a dotted domain, no whitespace. Syntax only. */
const EMAIL = /^[^\s@]+@[^\s@.]+(\.[^\s@.]+)+$/;

/** The contact address is optional; an empty value is valid. */
export function validateOptionalEmail(text: string): ValidationIssue | null {
  const trimmed = text.trim();
  if (trimmed.length === 0) return null;
  if (trimmed.length > LIMITS.emailMax) return { code: "too_long", limit: LIMITS.emailMax };
  if (!EMAIL.test(trimmed)) return { code: "email_invalid" };
  return null;
}

const IPV4 = /^\d{1,3}(\.\d{1,3}){3}$/;
const INTERNAL_SUFFIXES = [".localhost", ".local", ".internal", ".lan", ".home.arpa"];

/** True for a public DNS name: no IP literal, no `localhost`, no internal suffix. */
export function isPublicHost(hostname: string): boolean {
  const host = hostname.toLowerCase().replace(/\.$/, "");
  if (host.length === 0) return false;
  if (host.startsWith("[") || host.includes(":")) return false;
  if (IPV4.test(host)) return false;
  if (host === "localhost") return false;
  if (!host.includes(".")) return false;
  return !INTERNAL_SUFFIXES.some((suffix) => host.endsWith(suffix));
}

/** `http`/`https` only, at most 500 characters, public host. */
export function validateHttpUrl(text: string): ValidationIssue | null {
  const trimmed = text.trim();
  if (trimmed.length === 0) return { code: "required" };
  if (trimmed.length > LIMITS.urlMax) return { code: "too_long", limit: LIMITS.urlMax };
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return { code: "url_invalid" };
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return { code: "url_scheme" };
  if (!isPublicHost(parsed.hostname)) return { code: "url_host" };
  return null;
}

/** Splits a "one URL per line" field into trimmed, non-empty entries. */
export function parseUrlLines(text: string): string[] {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
}

export function validateEvidenceUrls(text: string): ValidationIssue | null {
  const urls = parseUrlLines(text);
  if (urls.length > LIMITS.evidenceUrlsMax) {
    return { code: "too_many", limit: LIMITS.evidenceUrlsMax };
  }
  for (let i = 0; i < urls.length; i += 1) {
    const issue = validateHttpUrl(urls[i] ?? "");
    if (issue) return { ...issue, line: i + 1 };
  }
  return null;
}

export function validateClaimIds(ids: readonly string[]): ValidationIssue | null {
  if (ids.length > LIMITS.claimIdsMax) return { code: "too_many", limit: LIMITS.claimIdsMax };
  return null;
}

export const CLAIMANT_ROLES = ["band_member", "representative", "third_party"] as const;

export function isClaimantRole(value: string): value is DisputeCreate["claimant_role"] {
  return (CLAIMANT_ROLES as readonly string[]).includes(value);
}

export function validateClaimantRole(value: string): ValidationIssue | null {
  if (value.length === 0) return { code: "required" };
  return isClaimantRole(value) ? null : { code: "role_invalid" };
}

export function validateConsent(value: boolean): ValidationIssue | null {
  return value === true ? null : { code: "consent_required" };
}

/**
 * Domains behind the source codes of `/meta.excluded_sources`. Tips that
 * point at these platforms cannot be accepted (abuse-protection.md).
 */
const EXCLUDED_SOURCE_DOMAINS: Record<string, readonly string[]> = {
  x: ["x.com", "twitter.com", "t.co"],
  twitter: ["x.com", "twitter.com", "t.co"],
  instagram: ["instagram.com", "instagr.am"],
  facebook: ["facebook.com", "fb.com", "fb.me"],
  rateyourmusic: ["rateyourmusic.com"],
};

/** Source codes used when `/meta` has not loaded yet. */
export const DEFAULT_EXCLUDED_SOURCES: readonly string[] = [
  "x",
  "instagram",
  "facebook",
  "rateyourmusic",
];

export function excludedDomains(sources: readonly string[]): string[] {
  const domains: string[] = [];
  for (const source of sources) {
    const known = EXCLUDED_SOURCE_DOMAINS[source.toLowerCase()];
    for (const domain of known ?? []) {
      if (!domains.includes(domain)) domains.push(domain);
    }
  }
  return domains;
}

export function validateTipUrl(
  text: string,
  excludedSources: readonly string[] = DEFAULT_EXCLUDED_SOURCES,
): ValidationIssue | null {
  const issue = validateHttpUrl(text);
  if (issue) return issue;
  const host = new URL(text.trim()).hostname;
  const blocked = excludedDomains(excludedSources).some((domain) =>
    hostMatchesDomain(host, domain),
  );
  return blocked ? { code: "url_excluded" } : null;
}

/** The note is optional. */
export function validateTipNote(text: string): ValidationIssue | null {
  if (charCount(text.trim()) > LIMITS.tipNoteMax) {
    return { code: "too_long", limit: LIMITS.tipNoteMax };
  }
  return null;
}

/** Required when the tip is not attached to a band ID. */
export function validateEntityName(text: string): ValidationIssue | null {
  const trimmed = text.trim();
  if (trimmed.length === 0) return { code: "required" };
  if (charCount(trimmed) > LIMITS.entityNameMax) {
    return { code: "too_long", limit: LIMITS.entityNameMax };
  }
  return null;
}

/** A search query is usable when it has 2–100 characters after trimming. */
export function isSearchableQuery(text: string): boolean {
  const length = charCount(text.trim());
  return length >= LIMITS.searchMin && length <= LIMITS.searchMax;
}

/** Upper-case ISO 3166-1 alpha-2 code, or null when the input is not one. */
export function normaliseCountry(text: string | null | undefined): string | null {
  if (!text) return null;
  const upper = text.trim().toUpperCase();
  return /^[A-Z]{2}$/.test(upper) ? upper : null;
}

const CROCKFORD = /^[0-9A-HJKMNP-TV-Z]{12}$/;

/**
 * Normalises a dispute reference as people type it: case, spaces, missing
 * hyphens or prefix, and the Crockford look-alikes (O→0, I/L→1). Returns
 * `D-XXXX-XXXX-XXXX`, or null when it cannot be a reference.
 */
export function normaliseDisputeRef(input: string): string | null {
  let compact = input
    .trim()
    .toUpperCase()
    .replace(/[\s\-_]/g, "");
  if (compact.length === 13 && compact.startsWith("D")) compact = compact.slice(1);
  compact = compact.replace(/O/g, "0").replace(/[IL]/g, "1");
  if (!CROCKFORD.test(compact)) return null;
  return `D-${compact.slice(0, 4)}-${compact.slice(4, 8)}-${compact.slice(8, 12)}`;
}

export interface DisputeFormInput {
  entityId: string;
  assessmentId: string;
  claimIds: readonly string[];
  claimantRole: string;
  contactEmail: string;
  body: string;
  evidenceUrls: string;
  consent: boolean;
}

/** Builds the request body from validated form input (NFC, trimmed, empty optionals dropped). */
export function buildDisputeBody(input: DisputeFormInput): DisputeCreate | null {
  if (!isClaimantRole(input.claimantRole) || input.consent !== true) return null;
  const email = input.contactEmail.trim();
  const urls = parseUrlLines(input.evidenceUrls);
  const body: DisputeCreate = {
    entity_id: input.entityId,
    assessment_id: input.assessmentId,
    claimant_role: input.claimantRole,
    body: input.body.trim().normalize("NFC"),
    consent: true,
  };
  if (input.claimIds.length > 0) body.claim_ids = [...input.claimIds];
  if (email.length > 0) body.contact_email = email;
  if (urls.length > 0) body.evidence_urls = urls;
  return body;
}

export interface TipFormInput {
  entityId: string | null;
  entityName: string;
  url: string;
  note: string;
}

export function buildTipBody(input: TipFormInput): TipCreate {
  const note = input.note.trim().normalize("NFC");
  const name = input.entityName.trim().normalize("NFC");
  return {
    entity_id: input.entityId,
    entity_name: input.entityId === null && name.length > 0 ? name : null,
    url: input.url.trim(),
    note: note.length > 0 ? note : null,
  };
}
