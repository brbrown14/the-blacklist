// GENERATED from config/wording.toml — do not edit by hand.
// Regenerate with `bb-cli config wording-ts > web/src/shared/wording/generated.ts`.
// The same file is compiled into bb-core (taxonomy::Wording); CI diffs the two.

export const wording = {
  "wording_version": 1,
  "tier": [
    {
      "tier": 4,
      "label": "Explicit",
      "meaning": "The band's own lyrics, imagery or statements are explicitly Nazi or fascist, or the band identifies itself that way, according to at least two independent sources.",
      "lead": "Sources document explicit {what} by the band: {items}",
      "requires_review": true,
      "forbidden": [
        "notorious",
        "infamous",
        "vile"
      ]
    },
    {
      "tier": 3,
      "label": "Documented ties",
      "meaning": "Sources document direct ties, such as a member's membership of an extremist organisation, a relevant conviction, or repeated releases or appearances with explicitly Nazi labels or festivals.",
      "lead": "Sources document the following ties: {items}",
      "requires_review": true,
      "forbidden": [
        "explicit",
        "self-identified",
        "self-identifies",
        "the band belongs to"
      ]
    },
    {
      "tier": 2,
      "label": "Associations / concerns",
      "meaning": "The band is linked to other rated entities (for example through a shared label, a split release, a festival bill or shared members), or has imagery that sources describe as ambiguous. This is not a finding about the band's own views.",
      "lead": "Records show the following associations: {items}",
      "requires_review": false,
      "forbidden": [
        "ties to nazism",
        "connected to nazis",
        "nazi links",
        "sympathiser",
        "sympathizer",
        "supports",
        "endorses",
        "affiliated with",
        "documented ties"
      ]
    },
    {
      "tier": 1,
      "label": "Past ties, disavowed",
      "meaning": "Sources document past ties, and a later public disavowal by the band.",
      "lead": "Sources document past ties ({ties}), and the band publicly disavowed them in {year}: {items}",
      "requires_review": true,
      "forbidden": [
        "reformed",
        "redeemed",
        "no longer nazi",
        "ex-nazi"
      ]
    },
    {
      "tier": 0,
      "label": "No evidence found",
      "meaning": "No evidence of Nazi or fascist ties was found in the sources checked. This is not a statement that none exist.",
      "lead": "No evidence of ties was found in the sources listed below.",
      "requires_review": false,
      "forbidden": [
        "no ties",
        "not nazi",
        "not fascist",
        "clean",
        "safe",
        "verified",
        "cleared"
      ]
    }
  ],
  "states": {
    "none_label": "Not yet analysed",
    "none_meaning": "This band has not been analysed yet.",
    "pending_label": "Analysis pending",
    "pending_meaning": "An analysis has been requested or is in progress."
  },
  "forbidden_all": {
    "patterns": [
      "is a nazi band",
      "are nazis",
      "is fascist",
      "is racist",
      "neo-nazi band",
      "proven",
      "confirmed",
      "guilty",
      "clean",
      "safe",
      "cleared",
      "innocent",
      "nothing to worry about",
      "probably",
      "likely",
      "seems to be"
    ]
  },
  "forbidden_dormancy": {
    "patterns": [
      "no longer",
      "reformed",
      "inactive"
    ]
  },
  "fixed": {
    "association_disclaimer": "An association listed here records a documented link, such as a shared label or a split release. It is not evidence that this band shares the views of the linked entity.",
    "coverage_full": "We checked {documents_total} documents from {sources_checked} for this band, most recently on {analysed_at}. We did not check {sources_not_checked}. Sources in languages or places we do not cover may contain information we have not seen. 'No evidence found' describes the result of this search only.",
    "coverage_short": "Based on {documents_total} documents from {sources_checked}; last analysed {analysed_at}. See coverage.",
    "dispute_notice": "This rating is under review following a dispute.",
    "dormancy_departed": "The members named in this evidence have since left the band. ",
    "dormancy_note": "The most recent evidence dates from {year}. {departed}This does not change the rating.",
    "footer": "Ratings are derived from cited sources by a published method. They can be wrong. See methodology and corrections.",
    "machine_translation": "Machine translation. The original text is authoritative.",
    "no_translation": "No reliable machine translation available.",
    "provisional_method": "Our automated method is still being calibrated against reviewed results, so its accuracy has not yet been measured.",
    "reviewed_mark": "Reviewed by a person",
    "reviewer_override": "A reviewer set this rating. Reason: {reason}",
    "same_name_warning": "{n} other bands share this name. This page is about: {disambiguation}.",
    "unreviewed_notice": "Automated assessment, not individually reviewed"
  },
  "effective_date": {
    "event": "in {date}",
    "first_seen": "found {date}",
    "published": "reported in {date}"
  },
  "association": {
    "collab": "Collaborated with {band} on {release} ({year}).",
    "played_at": "Appeared at {festival} ({year}), which is rated {tier_label}.",
    "released_on": "Released {release} ({year}) on {label}, which is rated {tier_label}.",
    "shared_members": "Shares {n} member(s) with {band}, which is rated {tier_label}.",
    "split_with": "Released a split, {release} ({year}), with {band}, which is rated {tier_label}."
  },
  "change_causes": {
    "association_change": "Change in associations",
    "disavowal": "Public disavowal",
    "disavowal_contradicted": "Later evidence contradicts the disavowal",
    "dormancy_noted": "Note added: no recent evidence found",
    "evidence_removed": "Evidence withdrawn or corrected",
    "method_change": "Our method changed, not the evidence",
    "new_evidence": "New evidence",
    "review_decision": "Reviewer decision"
  }
} as const;

export type Wording = typeof wording;
export type TierWording = Wording["tier"][number];
export type TierValue = TierWording["tier"];

/** Wording of one tier (T0–T4). */
export function tierWording(tier: number): TierWording {
  const found = wording.tier.find((t) => t.tier === tier);
  if (!found) throw new Error(`unknown tier ${tier}`);
  return found;
}
