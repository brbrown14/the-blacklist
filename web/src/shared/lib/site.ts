/**
 * Site-level constants. The publisher identity and the contact address are
 * open until decision OD-5 is closed, so the contact address comes from the
 * build environment (`VITE_CONTACT_EMAIL`) and pages say plainly when it is
 * not set yet.
 */

export const SITE_NAME = "The Blacklist";

function readContactEmail(): string | null {
  const value: unknown = import.meta.env.VITE_CONTACT_EMAIL;
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return /^[^\s@]+@[^\s@]+$/.test(trimmed) ? trimmed : null;
}

/** Project contact address, or null when the build did not provide one. */
export const CONTACT_EMAIL: string | null = readContactEmail();

/** A rating may be re-requested once it is older than this (api-spec.md, 409 rule). */
export const REANALYSIS_MIN_AGE_DAYS = 30;

/** Target for a dispute decision (public-policies.md §3). */
export const DISPUTE_SLA_DAYS = 14;
