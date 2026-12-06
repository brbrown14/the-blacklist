/**
 * Navigation for the public app: the route table as a type, typed search
 * parameters with their parsers, and thin wrappers over TanStack Router's
 * `Link`, `useNavigate`, `useParams` and `useSearch`.
 *
 * Why wrappers: TanStack Router types `Link`/`useNavigate` against ONE
 * router registered globally (`declare module … interface Register`). This
 * project has two routers (public and admin) in one TypeScript program, so
 * the public app does not register its router and keeps route type-safety
 * here instead (`AppRoute`). This file is the only place that casts.
 */
import { Link, useNavigate, useParams, useSearch } from "@tanstack/react-router";
import {
  useCallback,
  useMemo,
  type AnchorHTMLAttributes,
  type ComponentType,
  type ReactElement,
  type ReactNode,
} from "react";

import type { ClaimType } from "@/shared/api/types";
import { normaliseCountry } from "@/shared/lib/validation";
import { LINK_CLASS } from "@/shared/ui/basics";

// ---------------------------------------------------------------------------
// Search parameters
// ---------------------------------------------------------------------------

export const BAND_TABS = ["evidence", "history", "associations", "coverage"] as const;
export type BandTab = (typeof BAND_TABS)[number];

export const CLAIM_TYPES: readonly ClaimType[] = [
  "self_identification",
  "lyrics",
  "imagery",
  "statement",
  "member_org_membership",
  "conviction",
  "label_affiliation",
  "festival",
  "split",
  "disavowal",
  "accusation_only",
  "denial",
];

export interface SearchPageSearch {
  q?: string;
  country?: string;
}

export interface BandSearch {
  tab?: BandTab;
  /** Evidence filter: claim types to show (empty or absent = all). */
  types?: ClaimType[];
  /** Evidence item to bring into view (set by citation links). */
  claim?: string;
  /** Graph depth; absent means 1. */
  depth?: 2;
}

export interface SourceSearch {
  /** Band page the visitor came from. */
  band?: string;
  /** Claim whose excerpt to bring into view. */
  claim?: string;
}

export interface DisputeNewSearch {
  band?: string;
  claim?: string;
}

export interface TipNewSearch {
  band?: string;
  name?: string;
}

export type EmptySearch = Record<string, never>;

type RawSearch = Record<string, unknown>;

/**
 * The router parses search values as JSON where it can, so `?q=1349` arrives
 * as a number. Strings, numbers and booleans are all accepted as text.
 */
function asText(value: unknown, maxLength: number): string | undefined {
  let text: string;
  if (typeof value === "string") {
    text = value;
  } else if (typeof value === "number" || typeof value === "boolean") {
    text = String(value);
  } else {
    return undefined;
  }
  const trimmed = text.trim();
  if (trimmed.length === 0) return undefined;
  return trimmed.slice(0, maxLength);
}

const ID_PATTERN = /^[0-9A-Za-z-]{1,64}$/;

function asId(value: unknown): string | undefined {
  const text = asText(value, 64);
  return text !== undefined && ID_PATTERN.test(text) ? text : undefined;
}

export function parseSearchPageSearch(raw: RawSearch): SearchPageSearch {
  const out: SearchPageSearch = {};
  const q = asText(raw.q, 100);
  if (q !== undefined) out.q = q;
  const country = normaliseCountry(asText(raw.country, 2));
  if (country !== null) out.country = country;
  return out;
}

export function parseBandSearch(raw: RawSearch): BandSearch {
  const out: BandSearch = {};
  const tab = asText(raw.tab, 20);
  const knownTab = BAND_TABS.find((candidate) => candidate === tab);
  if (knownTab !== undefined && knownTab !== "evidence") out.tab = knownTab;
  const rawTypes = Array.isArray(raw.types) ? (raw.types as unknown[]) : [raw.types];
  const types = CLAIM_TYPES.filter((type) => rawTypes.includes(type));
  if (types.length > 0) out.types = types;
  const claim = asId(raw.claim);
  if (claim !== undefined) out.claim = claim;
  if (raw.depth === 2 || raw.depth === "2") out.depth = 2;
  return out;
}

export function parseSourceSearch(raw: RawSearch): SourceSearch {
  const out: SourceSearch = {};
  const band = asId(raw.band);
  if (band !== undefined) out.band = band;
  const claim = asId(raw.claim);
  if (claim !== undefined) out.claim = claim;
  return out;
}

export function parseDisputeNewSearch(raw: RawSearch): DisputeNewSearch {
  const out: DisputeNewSearch = {};
  const band = asId(raw.band);
  if (band !== undefined) out.band = band;
  const claim = asId(raw.claim);
  if (claim !== undefined) out.claim = claim;
  return out;
}

export function parseTipNewSearch(raw: RawSearch): TipNewSearch {
  const out: TipNewSearch = {};
  const band = asId(raw.band);
  if (band !== undefined) out.band = band;
  const name = asText(raw.name, 200);
  if (name !== undefined) out.name = name;
  return out;
}

// ---------------------------------------------------------------------------
// Route table
// ---------------------------------------------------------------------------

/** Every place the public app can link to. Paths match `router.tsx`. */
export type AppRoute =
  | { to: "/" }
  | { to: "/search"; search?: SearchPageSearch }
  | { to: "/band/$id/$slug"; params: { id: string; slug: string }; search?: BandSearch }
  | { to: "/band/$id"; params: { id: string }; search?: BandSearch }
  | { to: "/source/$docId"; params: { docId: string }; search?: SourceSearch }
  | { to: "/methodology" }
  | { to: "/dispute" }
  | { to: "/dispute/new"; search?: DisputeNewSearch }
  | { to: "/dispute/$ref"; params: { ref: string } }
  | { to: "/tip/new"; search?: TipNewSearch }
  | { to: "/about" }
  | { to: "/privacy" }
  | { to: "/corrections" }
  | { to: "/takedown" }
  | { to: "/crawler" };

/** Route of a band page; the slug is cosmetic, the ID is authoritative. */
export function bandRoute(
  band: { id: string; slug?: string | null },
  search?: BandSearch,
): AppRoute {
  if (band.slug) {
    return { to: "/band/$id/$slug", params: { id: band.id, slug: band.slug }, search };
  }
  return { to: "/band/$id", params: { id: band.id }, search };
}

interface LooseTarget {
  to: string;
  params?: Record<string, string>;
  search?: object;
  hash?: string;
  replace?: boolean;
  resetScroll?: boolean;
}

function looseTarget(route: AppRoute): LooseTarget {
  return {
    to: route.to,
    params: "params" in route ? route.params : undefined,
    search: "search" in route && route.search !== undefined ? route.search : {},
  };
}

// ---------------------------------------------------------------------------
// Link and navigate
// ---------------------------------------------------------------------------

type LooseLinkProps = AnchorHTMLAttributes<HTMLAnchorElement> & LooseTarget;

const LooseLink = Link as unknown as ComponentType<LooseLinkProps>;

export interface AppLinkProps extends Omit<AnchorHTMLAttributes<HTMLAnchorElement>, "href"> {
  route: AppRoute;
  hash?: string;
  replace?: boolean;
  /** False keeps the scroll position (same-page changes such as tabs). */
  resetScroll?: boolean;
  children?: ReactNode;
}

/** In-app link. Default styling is the text-link style; pass `className` to replace it. */
export function AppLink({
  route,
  hash,
  replace,
  resetScroll,
  className,
  children,
  ...anchor
}: AppLinkProps): ReactElement {
  return (
    <LooseLink
      {...anchor}
      {...looseTarget(route)}
      hash={hash}
      replace={replace}
      resetScroll={resetScroll}
      className={className ?? LINK_CLASS}
    >
      {children}
    </LooseLink>
  );
}

export interface NavigateExtras {
  hash?: string;
  replace?: boolean;
  resetScroll?: boolean;
}

export type AppNavigate = (route: AppRoute, extras?: NavigateExtras) => void;

export function useAppNavigate(): AppNavigate {
  const navigate = useNavigate() as unknown as (target: LooseTarget) => Promise<void>;
  return useCallback(
    (route: AppRoute, extras?: NavigateExtras): void => {
      void navigate({ ...looseTarget(route), ...extras });
    },
    [navigate],
  );
}

// ---------------------------------------------------------------------------
// Params and search of the current location
// ---------------------------------------------------------------------------

/** Path parameters of the current match (`id`, `slug`, `docId`, `ref`). */
export function useRouteParams(): Record<string, string | undefined> {
  return useParams({ strict: false }) as unknown as Record<string, string | undefined>;
}

/** Validated search of the current location, re-parsed into the page's type. */
export function usePageSearch<T>(parse: (raw: RawSearch) => T): T {
  const raw = useSearch({ strict: false }) as unknown as RawSearch;
  return useMemo(() => parse(raw), [parse, raw]);
}
