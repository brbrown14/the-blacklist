/** Data hooks shared by several public pages. */
import { useQuery, type UseQueryResult } from "@tanstack/react-query";

import { fetchBand, fetchMeta, queryKeys } from "@/shared/api/public-queries";
import type { Band, Meta } from "@/shared/api/types";
import { t, type MessageKey } from "@/shared/i18n";
import { humanise, list } from "@/shared/lib/misc";

/** `/meta`: claim-type labels, method status, coverage statistics. Cached for 5 minutes. */
export function useMeta(): UseQueryResult<Meta, Error> {
  return useQuery({
    queryKey: queryKeys.meta(),
    queryFn: ({ signal }) => fetchMeta(signal),
    staleTime: 300_000,
  });
}

/** `/bands/{id}`; seeded from the bootstrap JSON on a band page's first paint. */
export function useBand(id: string | null): UseQueryResult<Band, Error> {
  return useQuery({
    queryKey: queryKeys.band(id ?? ""),
    queryFn: ({ signal }) => fetchBand(id ?? "", signal),
    enabled: id !== null && id.length > 0,
    refetchOnWindowFocus: false,
  });
}

/** Label of a claim type from `/meta.claim_types`, or the code in words. */
export function claimTypeLabel(meta: Meta | undefined, type: string): string {
  const found = list(meta?.claim_types).find((entry) => entry.type === type);
  return found ? found.label : humanise(type);
}

const SOURCE_KEYS: Record<string, MessageKey> = {
  musicbrainz: "sourceName.musicbrainz",
  mb: "sourceName.musicbrainz",
  wikidata: "sourceName.wikidata",
  wikipedia: "sourceName.wikipedia",
  discogs: "sourceName.discogs",
  metal_archives: "sourceName.metalArchives",
  ma: "sourceName.metalArchives",
  lastfm: "sourceName.lastfm",
  bandcamp: "sourceName.bandcamp",
  news: "sourceName.news",
  watchdog: "sourceName.watchdog",
  bluesky: "sourceName.bluesky",
  reddit: "sourceName.reddit",
  x: "sourceName.x",
  instagram: "sourceName.instagram",
  facebook: "sourceName.facebook",
  rateyourmusic: "sourceName.rateyourmusic",
};

/** Display name of a source or connector code (`metal_archives` → "Metal Archives"). */
export function sourceName(code: string): string {
  const key = SOURCE_KEYS[code.toLowerCase()];
  return key ? t(key) : humanise(code);
}
