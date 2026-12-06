/**
 * Document metadata (seo-prerender.md). `bb-api` writes the same tags into
 * the HTML shell of a band page; this module keeps them right while the
 * visitor moves through the SPA.
 *
 * Rules that matter:
 *   - the tier is never in the title, the description or Open Graph text;
 *   - only human-reviewed ratings of tier 1–4 that are not under dispute are
 *     indexable (ADR W-04);
 *   - structured data is identity only: no ClaimReview, Review, Rating or
 *     Person types.
 */
import type { AnalysisState, Band } from "../api/types";
import { SITE_NAME } from "./site";
import { safeHttpUrl } from "./url";

export const ROBOTS_INDEX = "index, follow";
export const ROBOTS_NOINDEX_FOLLOW = "noindex, follow";
export const ROBOTS_NONE = "noindex, nofollow";

export type RobotsDirective =
  | typeof ROBOTS_INDEX
  | typeof ROBOTS_NOINDEX_FOLLOW
  | typeof ROBOTS_NONE;

export interface RobotsInput {
  state: AnalysisState;
  tier: number | null;
  reviewed: boolean;
  underDispute: boolean;
}

/** The band-page row of the indexing policy table; mirrors `seo::robots_for`. */
export function robotsFor(input: RobotsInput): RobotsDirective {
  if (input.state !== "published" || input.tier === null) return ROBOTS_NOINDEX_FOLLOW;
  if (input.underDispute) return ROBOTS_NOINDEX_FOLLOW;
  if (input.tier <= 0) return ROBOTS_NOINDEX_FOLLOW;
  return input.reviewed ? ROBOTS_INDEX : ROBOTS_NOINDEX_FOLLOW;
}

export function robotsForBand(band: Band): RobotsDirective {
  const assessment = band.assessment ?? null;
  return robotsFor({
    state: band.analysis_state,
    tier: assessment ? assessment.tier : null,
    reviewed: assessment ? assessment.reviewed : false,
    underDispute: assessment ? assessment.under_dispute : false,
  });
}

export type JsonLd = Record<string, unknown>;

export interface HeadSpec {
  /** Full document title. */
  title: string;
  description: string;
  robots: RobotsDirective;
  /** Path of the canonical URL (leading slash), or null for none. */
  canonicalPath: string | null;
  ogTitle?: string;
  jsonLd?: readonly JsonLd[];
}

export function pageTitle(page: string): string {
  return `${page} | ${SITE_NAME}`;
}

export function bandPath(id: string, slug: string): string {
  return `/band/${encodeURIComponent(id)}/${encodeURIComponent(slug)}`;
}

function findMeta(doc: Document, attr: "name" | "property", key: string): HTMLMetaElement | null {
  const metas = doc.head.querySelectorAll("meta");
  for (const meta of Array.from(metas)) {
    if (meta.getAttribute(attr) === key) return meta;
  }
  return null;
}

function setMeta(doc: Document, attr: "name" | "property", key: string, content: string): void {
  let meta = findMeta(doc, attr, key);
  if (meta === null) {
    meta = doc.createElement("meta");
    meta.setAttribute(attr, key);
    doc.head.appendChild(meta);
  }
  meta.setAttribute("content", content);
}

function setCanonical(doc: Document, href: string | null): void {
  let link: HTMLLinkElement | null = null;
  for (const candidate of Array.from(doc.head.querySelectorAll("link"))) {
    if (candidate.getAttribute("rel") === "canonical") {
      link = candidate;
      break;
    }
  }
  if (href === null) {
    link?.remove();
    return;
  }
  if (link === null) {
    link = doc.createElement("link");
    link.setAttribute("rel", "canonical");
    doc.head.appendChild(link);
  }
  link.setAttribute("href", href);
}

const JSONLD_MARK = "data-bb-jsonld";

function setJsonLd(doc: Document, blocks: readonly JsonLd[]): void {
  for (const old of Array.from(doc.head.querySelectorAll("script"))) {
    if (old.hasAttribute(JSONLD_MARK)) old.remove();
  }
  for (const block of blocks) {
    // A data block, not executable script: it is inert under `script-src 'self'`.
    const script = doc.createElement("script");
    script.setAttribute("type", "application/ld+json");
    script.setAttribute(JSONLD_MARK, "");
    script.textContent = JSON.stringify(block);
    doc.head.appendChild(script);
  }
}

/** Writes `head` into the document, replacing what an earlier page (or the server shell) set. */
export function applyHead(doc: Document, head: HeadSpec, origin: string): void {
  doc.title = head.title;
  setMeta(doc, "name", "description", head.description);
  setMeta(doc, "name", "robots", head.robots);
  setMeta(doc, "property", "og:title", head.ogTitle ?? head.title);
  setMeta(doc, "property", "og:description", head.description);
  setMeta(doc, "property", "og:type", "website");
  setMeta(doc, "property", "og:site_name", SITE_NAME);
  setCanonical(doc, head.canonicalPath === null ? null : `${origin}${head.canonicalPath}`);
  setJsonLd(doc, head.jsonLd ?? []);
}

/** `WebSite` with a `SearchAction`, for the home page. */
export function websiteJsonLd(origin: string): JsonLd {
  return {
    "@context": "https://schema.org",
    "@type": "WebSite",
    name: SITE_NAME,
    url: `${origin}/`,
    potentialAction: {
      "@type": "SearchAction",
      target: {
        "@type": "EntryPoint",
        urlTemplate: `${origin}/search?q={search_term_string}`,
      },
      "query-input": "required name=search_term_string",
    },
  };
}

/** `BreadcrumbList` and an identity-only `MusicGroup` for a band page. */
export function bandJsonLd(band: Band, origin: string, homeLabel: string): JsonLd[] {
  const url = `${origin}${bandPath(band.id, band.slug)}`;
  const sameAs: string[] = [];
  for (const link of band.external_links) {
    const safe = safeHttpUrl(link.url);
    if (safe !== null) sameAs.push(safe);
  }
  const group: JsonLd = {
    "@context": "https://schema.org",
    "@type": "MusicGroup",
    name: band.name,
    url,
  };
  if (band.country) {
    group.foundingLocation = { "@type": "Country", name: band.country };
  }
  if (sameAs.length > 0) group.sameAs = sameAs;
  const breadcrumbs: JsonLd = {
    "@context": "https://schema.org",
    "@type": "BreadcrumbList",
    itemListElement: [
      { "@type": "ListItem", position: 1, name: homeLabel, item: `${origin}/` },
      { "@type": "ListItem", position: 2, name: band.name, item: url },
    ],
  };
  return [breadcrumbs, group];
}
