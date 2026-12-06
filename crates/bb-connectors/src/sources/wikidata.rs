//! Wikidata (`sources/wikidata.md`): identifiers across sources, labels in
//! many languages, and a few graph facts. CC0; used through the Action API
//! (`wbgetentities`) and, for discovery, the SPARQL endpoint.
//!
//! References:
//! * external ID `Q123` or a batch `Q1|Q2|…` (at most 50); hint `scope`
//!   marks entities found by the metal-genre query as in scope.
//!
//! Discovery: `Seed::Query { text: "bands|offset=<n>|limit=<n>" }` pages
//! through items whose genre is a subclass of heavy metal. A query that
//! times out is retried with half the page size.
//!
//! Options: `languages` (labels kept; default `en`, `de`),
//! `bluesky_property` (default `P12361`).

use std::collections::BTreeSet;

use async_trait::async_trait;
use bb_core::config::ConnectorConfig;
use bb_core::enums::{EdgeKind, EntityKind};
use bb_core::{Error, Result};
use serde_json::Value;

use crate::connector::{
    AliasKind, AliasRecord, ApiEndpoint, Backfill, Connector, DiscoverCtx, DiscoveredRef,
    Discovery, EdgeEnd, EdgeRecord, EntityRecord, ExtRef, FetchRef, FetchRequest, IdAssertion,
    KnownIds, ParseError, ParsedRecords, RawDoc, Seed, ACCEPT_SPARQL,
};
use crate::fetch::FetchOutcome;
use crate::sources::{arr_at, drift, str_at, url_with, year_of};

const SURFACE: &[ApiEndpoint] = &[
    ApiEndpoint::api("www.wikidata.org", "/w/api.php"),
    ApiEndpoint::api("query.wikidata.org", "/sparql"),
];
const API: &str = "https://www.wikidata.org/w/api.php";
const SPARQL: &str = "https://query.wikidata.org/sparql";
/// IDs per `wbgetentities` request (the API's limit for anonymous clients).
const BATCH: usize = 50;
/// Default SPARQL page size.
const DEFAULT_LIMIT: u64 = 5000;
/// Smallest page size tried before a timeout is reported as an error.
const MIN_LIMIT: u64 = 250;
/// Heavy metal and the sub-genres most often set directly on items.
const METAL_GENRES: &[&str] = &[
    "Q38848", "Q132438", "Q483251", "Q188450", "Q183862", "Q211756", "Q253918", "Q486415",
    "Q189045",
];
// UNVERIFIED: the Wikidata property for a Bluesky handle. Overridable with
// the `bluesky_property` option.
const DEFAULT_BLUESKY_PROPERTY: &str = "P12361";

/// The Wikidata connector.
#[derive(Debug, Clone)]
pub struct Wikidata {
    languages: Vec<String>,
    bluesky_property: String,
}

impl Wikidata {
    /// Builds the connector from its options.
    #[must_use]
    pub fn new(cfg: &ConnectorConfig) -> Self {
        let mut languages = cfg.list_opt("languages");
        if languages.is_empty() {
            languages = vec!["en".to_owned(), "de".to_owned()];
        }
        Self {
            languages,
            bluesky_property: cfg
                .str_opt("bluesky_property")
                .unwrap_or(DEFAULT_BLUESKY_PROPERTY)
                .to_owned(),
        }
    }
}

/// Whether a string is a Wikidata item ID.
#[must_use]
pub fn is_qid(s: &str) -> bool {
    s.len() >= 2
        && s.len() <= 12
        && s.starts_with('Q')
        && s[1..].chars().all(|c| c.is_ascii_digit())
}

/// ISO 3166-1 alpha-2 code of a country item. Only the countries that
/// matter for the scenes covered are listed; others give no country, which
/// another source can fill.
#[must_use]
pub fn country_of(qid: &str) -> Option<&'static str> {
    Some(match qid {
        "Q183" => "DE",
        "Q30" => "US",
        "Q145" => "GB",
        "Q142" => "FR",
        "Q38" => "IT",
        "Q29" => "ES",
        "Q20" => "NO",
        "Q34" => "SE",
        "Q33" => "FI",
        "Q35" => "DK",
        "Q36" => "PL",
        "Q159" => "RU",
        "Q212" => "UA",
        "Q184" => "BY",
        "Q40" => "AT",
        "Q39" => "CH",
        "Q55" => "NL",
        "Q31" => "BE",
        "Q213" => "CZ",
        "Q214" => "SK",
        "Q28" => "HU",
        "Q218" => "RO",
        "Q219" => "BG",
        "Q41" => "GR",
        "Q403" => "RS",
        "Q224" => "HR",
        "Q215" => "SI",
        "Q45" => "PT",
        "Q27" => "IE",
        "Q189" => "IS",
        "Q191" => "EE",
        "Q211" => "LV",
        "Q37" => "LT",
        "Q16" => "CA",
        "Q96" => "MX",
        "Q155" => "BR",
        "Q414" => "AR",
        "Q298" => "CL",
        "Q408" => "AU",
        "Q664" => "NZ",
        "Q17" => "JP",
        "Q43" => "TR",
        _ => return None,
    })
}

/// Entity kind from `instance of` values.
#[must_use]
pub fn kind_of(instance_of: &[&str]) -> Option<EntityKind> {
    for q in instance_of {
        let kind = match *q {
            "Q5" => EntityKind::Person,
            "Q215380" | "Q5741069" | "Q2088357" | "Q56816954" | "Q9212979" => EntityKind::Band,
            "Q18127" | "Q2442401" | "Q1542343" => EntityKind::Label,
            "Q868557" | "Q27020041" | "Q132241" => EntityKind::Festival,
            "Q43229" | "Q7278" | "Q2738074" | "Q163740" => EntityKind::Org,
            _ => continue,
        };
        return Some(kind);
    }
    None
}

/// Values of a property as strings: item IDs for item values, the string
/// for string / external-ID values, the time string for time values.
fn claim_values<'a>(entity: &'a Value, property: &str) -> Vec<&'a str> {
    let Some(claims) = entity.get("claims") else {
        return Vec::new();
    };
    arr_at(claims, property)
        .iter()
        .filter(|c| c.get("rank").and_then(Value::as_str) != Some("deprecated"))
        .filter_map(|c| {
            let value = c.get("mainsnak")?.get("datavalue")?.get("value")?;
            match value {
                Value::String(s) => Some(s.as_str()),
                Value::Object(_) => value
                    .get("id")
                    .and_then(Value::as_str)
                    .or_else(|| value.get("time").and_then(Value::as_str)),
                _ => None,
            }
        })
        .collect()
}

fn page_url(source: &str, id: &str) -> Option<String> {
    Some(match source {
        "mb" => format!("https://musicbrainz.org/mbid/{id}"),
        "ma" => format!("https://www.metal-archives.com/bands/_/{id}"),
        "lastfm" => format!("https://www.last.fm/music/{id}"),
        "bluesky" => format!("https://bsky.app/profile/{id}"),
        _ => return None,
    })
}

impl Wikidata {
    fn map_entity(
        &self,
        entity: &Value,
        fallback_kind: Option<EntityKind>,
        scope: bool,
        out: &mut ParsedRecords,
    ) {
        let Some(qid) = str_at(entity, &["id"]).filter(|q| is_qid(q)) else {
            return;
        };
        if entity.get("missing").is_some() {
            return;
        }
        let instance_of = claim_values(entity, "P31");
        let Some(kind) = kind_of(&instance_of).or(fallback_kind) else {
            return;
        };
        let labels = entity.get("labels");
        let label_in = |lang: &str| {
            labels
                .and_then(|l| l.get(lang))
                .and_then(|l| l.get("value"))
                .and_then(Value::as_str)
        };
        let Some(name) = self.languages.iter().find_map(|l| label_in(l)).or_else(|| {
            labels.and_then(Value::as_object).and_then(|m| {
                m.values()
                    .find_map(|l| l.get("value").and_then(Value::as_str))
            })
        }) else {
            return;
        };
        let ext = ExtRef::new("wikidata", qid);
        let mut rec = EntityRecord::new(ext.clone(), kind, name);
        rec.url = Some(format!("https://www.wikidata.org/wiki/{qid}"));
        let mut seen: BTreeSet<String> = BTreeSet::new();
        seen.insert(name.to_owned());
        if let Some(map) = labels.and_then(Value::as_object) {
            for (lang, label) in map {
                if let Some(v) = label.get("value").and_then(Value::as_str) {
                    if seen.insert(v.to_owned()) {
                        rec.aliases.push(AliasRecord::new(v).lang(Some(lang)));
                    }
                }
            }
        }
        if let Some(map) = entity.get("aliases").and_then(Value::as_object) {
            for (lang, list) in map {
                for alias in list.as_array().map_or(&[][..], Vec::as_slice) {
                    if let Some(v) = alias.get("value").and_then(Value::as_str) {
                        if seen.insert(v.to_owned()) {
                            rec.aliases.push(AliasRecord::new(v).lang(Some(lang)));
                        }
                    }
                }
            }
        }
        // Birth names are personal data (G-12): kept as `legal_name`, which
        // the public side never shows.
        if kind == EntityKind::Person {
            for v in claim_values(entity, "P1477") {
                if seen.insert(v.to_owned()) {
                    rec.aliases
                        .push(AliasRecord::of_kind(v, AliasKind::LegalName));
                }
            }
        }
        let country_property = if kind == EntityKind::Person {
            "P27"
        } else {
            "P495"
        };
        rec.country = claim_values(entity, country_property)
            .into_iter()
            .chain(claim_values(entity, "P17"))
            .find_map(country_of)
            .map(str::to_owned);
        if kind != EntityKind::Person {
            rec.begin_year = claim_values(entity, "P571").into_iter().find_map(year_of);
            rec.end_year = claim_values(entity, "P576").into_iter().find_map(year_of);
        }
        rec.in_scope_hint = scope
            || claim_values(entity, "P136")
                .iter()
                .any(|g| METAL_GENRES.iter().any(|m| m == g));
        out.entities.push(rec);
        out.about.push(ext.clone());

        // Identifiers at other sources.
        let mut assert_id = |source: &str, id: String| {
            if !id.trim().is_empty() {
                out.id_assertions.push(IdAssertion {
                    subject: ext.clone(),
                    url: page_url(source, &id),
                    other: ExtRef::new(source, id),
                });
            }
        };
        for v in claim_values(entity, "P434")
            .into_iter()
            .chain(claim_values(entity, "P966"))
        {
            assert_id("mb", v.to_ascii_lowercase());
        }
        for v in claim_values(entity, "P1953") {
            assert_id("discogs", format!("a{v}"));
        }
        for v in claim_values(entity, "P1955") {
            assert_id("discogs", format!("l{v}"));
        }
        for v in claim_values(entity, "P1952") {
            assert_id("ma", v.to_owned());
        }
        for v in claim_values(entity, "P3192") {
            assert_id("lastfm", v.to_owned());
        }
        for v in claim_values(entity, "P3283") {
            assert_id("bandcamp", v.to_ascii_lowercase());
        }
        for v in claim_values(entity, &self.bluesky_property) {
            assert_id("bluesky", v.trim_start_matches('@').to_ascii_lowercase());
        }

        // Graph facts. The other end is known only by its item ID; when it
        // is not stored yet the edge waits (the writer defers it).
        let this = |k: EntityKind| EdgeEnd::known(ext.clone(), k);
        let other = |q: &str, k: EntityKind| EdgeEnd::known(ExtRef::new("wikidata", q), k);
        if kind == EntityKind::Band {
            for member in claim_values(entity, "P527")
                .into_iter()
                .filter(|q| is_qid(q))
            {
                out.edges.push(EdgeRecord::new(
                    other(member, EntityKind::Person),
                    this(kind),
                    EdgeKind::MemberOf,
                ));
            }
            for label in claim_values(entity, "P264")
                .into_iter()
                .filter(|q| is_qid(q))
            {
                out.edges.push(EdgeRecord::new(
                    this(kind),
                    other(label, EntityKind::Label),
                    EdgeKind::ReleasedOn,
                ));
            }
        }
        if kind == EntityKind::Person {
            for group in claim_values(entity, "P463")
                .into_iter()
                .filter(|q| is_qid(q))
            {
                let mut edge = EdgeRecord::new(
                    this(kind),
                    other(group, EntityKind::Org),
                    EdgeKind::MemberOfOrg,
                );
                edge.kind_by_dst = true;
                out.edges.push(edge);
            }
        }
        if kind == EntityKind::Label {
            for parent in claim_values(entity, "P749")
                .into_iter()
                .filter(|q| is_qid(q))
            {
                out.edges.push(EdgeRecord::new(
                    this(kind),
                    other(parent, EntityKind::Label),
                    EdgeKind::SublabelOf,
                ));
            }
        }
    }
}

/// Reads `offset` and `limit` out of a `bands|offset=..|limit=..` seed.
#[must_use]
pub fn page_of(text: &str) -> Option<(u64, u64)> {
    let mut parts = text.split('|');
    if parts.next()? != "bands" {
        return None;
    }
    let mut offset = 0;
    let mut limit = DEFAULT_LIMIT;
    for part in parts {
        match part.split_once('=') {
            Some(("offset", v)) => offset = v.parse().ok()?,
            Some(("limit", v)) => limit = v.parse().ok()?,
            _ => return None,
        }
    }
    Some((offset, limit.clamp(1, 20_000)))
}

fn page_seed(offset: u64, limit: u64) -> Seed {
    Seed::Query {
        text: format!("bands|offset={offset}|limit={limit}"),
        lang: None,
    }
}

/// Item IDs of a SPARQL JSON result with an `?item` column.
#[must_use]
pub fn sparql_items(result: &Value) -> Vec<String> {
    let Some(results) = result.get("results") else {
        return Vec::new();
    };
    arr_at(results, "bindings")
        .iter()
        .filter_map(|b| str_at(b, &["item", "value"]))
        .filter_map(|uri| uri.rsplit('/').next())
        .filter(|q| is_qid(q))
        .map(str::to_owned)
        .collect()
}

#[async_trait]
impl Connector for Wikidata {
    fn name(&self) -> &'static str {
        "wikidata"
    }

    fn api_surface(&self) -> &'static [ApiEndpoint] {
        SURFACE
    }

    fn applies_to(&self, kind: EntityKind) -> bool {
        kind != EntityKind::Release
    }

    fn backfill(&self) -> Backfill {
        Backfill::WithExternalId("wikidata")
    }

    fn primary_domain(&self) -> Option<&'static str> {
        Some("wikidata.org")
    }

    fn interval_multiplier(&self, _tier: Option<i16>) -> Option<f64> {
        Some(2.0)
    }

    async fn discover(&self, ctx: &DiscoverCtx, seed: Seed) -> Result<Discovery> {
        let Seed::Query { text, .. } = seed else {
            return Err(Error::invalid("wikidata discovers from query seeds only"));
        };
        let (offset, limit) = page_of(&text)
            .ok_or_else(|| Error::invalid(format!("wikidata query seed {text:?}")))?;
        // Ordered, so that paging is stable between requests.
        let query = format!(
            "SELECT DISTINCT ?item WHERE {{ ?item wdt:P136/wdt:P279* wd:Q38848 . ?item wdt:P31/wdt:P279* wd:Q2088357 . }} ORDER BY ?item LIMIT {limit} OFFSET {offset}"
        );
        let req = FetchRequest::json(url_with(
            SPARQL,
            &[("query", query.as_str()), ("format", "json")],
        )?)
        .accept(ACCEPT_SPARQL)
        .index();
        let body = match ctx.get(&req).await {
            Ok(FetchOutcome::Fetched(f)) => f.body.clone(),
            Ok(FetchOutcome::Denied { reason }) => {
                return Err(Error::forbidden(format!(
                    "wikidata sparql: {}",
                    reason.as_str()
                )))
            }
            Ok(_) => return Ok(Discovery::default()),
            // The public endpoint cuts queries off at 60 s: ask for less.
            Err(Error::Upstream { .. }) if limit / 2 >= MIN_LIMIT => {
                return Ok(Discovery {
                    next: Some(page_seed(offset, limit / 2)),
                    ..Discovery::default()
                });
            }
            Err(e) => return Err(e),
        };
        let result: Value = serde_json::from_slice(&body)
            .map_err(|e| Error::upstream("wikidata", format!("sparql result: {e}")))?;
        let items = sparql_items(&result);
        let known = ctx.external_ids("wikidata", None, true).await?;
        let fresh: Vec<&String> = items.iter().filter(|q| !known.contains(*q)).collect();
        let refs = fresh
            .chunks(BATCH)
            .map(|chunk| DiscoveredRef {
                connector: "wikidata".to_owned(),
                fetch_ref: FetchRef {
                    kind: EntityKind::Band,
                    external_id: Some(
                        chunk
                            .iter()
                            .map(|q| q.as_str())
                            .collect::<Vec<_>>()
                            .join("|"),
                    ),
                    url: None,
                    hint: Some("scope".to_owned()),
                },
                priority: bb_core::jobs::priority::BACKFILL_MAX,
                entity_id: None,
            })
            .collect();
        let full_page = u64::try_from(items.len()).unwrap_or(0) >= limit;
        Ok(Discovery {
            refs,
            next: full_page.then(|| page_seed(offset + limit, limit)),
            ..Discovery::default()
        })
    }

    fn plan(&self, r: &FetchRef, known: &KnownIds) -> Result<Vec<FetchRequest>> {
        let ids: Vec<String> = match &r.external_id {
            Some(batch) => batch
                .split('|')
                .map(str::trim)
                .filter(|q| is_qid(q))
                .map(str::to_owned)
                .collect(),
            None => known
                .all("wikidata")
                .iter()
                .filter(|q| is_qid(q))
                .cloned()
                .collect(),
        };
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        if ids.len() > BATCH {
            return Err(Error::invalid(format!(
                "wikidata batch of {} exceeds {BATCH}",
                ids.len()
            )));
        }
        let joined = ids.join("|");
        let u = url_with(
            API,
            &[
                ("action", "wbgetentities"),
                ("ids", joined.as_str()),
                ("props", "labels|aliases|claims"),
                ("format", "json"),
                ("maxlag", "5"),
            ],
        )?;
        Ok(vec![FetchRequest::json(u).tag("entities")])
    }

    fn parse(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        let value = doc.json()?;
        if let Some(code) = str_at(&value, &["error", "code"]) {
            // `maxlag` and friends: the body is an error document, not data.
            return Err(ParseError::Malformed(format!("api error {code}")));
        }
        let entities = value
            .get("entities")
            .and_then(Value::as_object)
            .ok_or_else(|| drift("wbgetentities: no `entities` object"))?;
        let scope = doc.hint() == Some("scope");
        // The kind of the reference is a fallback only when one item was
        // asked for; in a batch it says nothing about each item.
        let fallback = if entities.len() == 1 {
            doc.fetch_ref.as_ref().map(|r| r.kind)
        } else {
            None
        };
        let mut out = ParsedRecords::default();
        for entity in entities.values() {
            self.map_entity(entity, fallback, scope, &mut out);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::generic_html::test_doc;

    fn connector() -> Wikidata {
        Wikidata::new(&ConnectorConfig::default())
    }

    fn item_claim(q: &str) -> Value {
        serde_json::json!({"mainsnak": {"datavalue": {"value": {"id": q}}}, "rank": "normal"})
    }

    fn string_claim(s: &str) -> Value {
        serde_json::json!({"mainsnak": {"datavalue": {"value": s}}, "rank": "normal"})
    }

    #[test]
    fn band_entity() {
        let body = serde_json::json!({"entities": {"Q1000": {
            "id": "Q1000",
            "labels": {"en": {"value": "Example Band"}, "ru": {"value": "Пример"}},
            "aliases": {"en": [{"value": "The Examples"}]},
            "claims": {
                "P31": [item_claim("Q215380")],
                "P495": [item_claim("Q183")],
                "P571": [{"mainsnak": {"datavalue": {"value": {"time": "+1991-00-00T00:00:00Z"}}}}],
                "P136": [item_claim("Q132438")],
                "P434": [string_claim("0383DADF-2A4E-4D10-A46A-E9E041DA8EB3")],
                "P1953": [string_claim("12345")],
                "P527": [item_claim("Q2000")],
                "P264": [item_claim("Q3000")]
            }
        }}});
        let doc = test_doc(
            "https://www.wikidata.org/w/api.php?ids=Q1000",
            "application/json",
            body.to_string().as_bytes(),
            Some("entities"),
        );
        let recs = connector().parse(&doc).unwrap();
        assert_eq!(recs.entities.len(), 1);
        let e = &recs.entities[0];
        assert_eq!(e.kind, EntityKind::Band);
        assert_eq!(e.name, "Example Band");
        assert_eq!(e.country.as_deref(), Some("DE"));
        assert_eq!(e.begin_year, Some(1991));
        assert!(e.in_scope_hint);
        assert_eq!(e.aliases.len(), 2);
        assert!(recs
            .id_assertions
            .iter()
            .any(|a| a.other == ExtRef::new("mb", "0383dadf-2a4e-4d10-a46a-e9e041da8eb3")));
        assert!(recs
            .id_assertions
            .iter()
            .any(|a| a.other == ExtRef::new("discogs", "a12345")));
        assert_eq!(recs.edges.len(), 2);
        assert_eq!(recs.edges[0].kind, EdgeKind::MemberOf);
        assert_eq!(recs.edges[0].src.ext, ExtRef::new("wikidata", "Q2000"));
        assert!(recs.edges[0].src.name.is_none());
    }

    #[test]
    fn unknown_kinds_and_errors() {
        let body = serde_json::json!({"entities": {"Q1": {"id": "Q1", "labels": {"en": {"value": "Universe"}}, "claims": {}}, "Q2": {"id": "Q2", "missing": ""}}});
        let doc = test_doc(
            "https://www.wikidata.org/w/api.php",
            "application/json",
            body.to_string().as_bytes(),
            None,
        );
        assert!(connector().parse(&doc).unwrap().entities.is_empty());
        let err = test_doc(
            "https://www.wikidata.org/w/api.php",
            "application/json",
            br#"{"error":{"code":"maxlag"}}"#,
            None,
        );
        assert!(matches!(
            connector().parse(&err),
            Err(ParseError::Malformed(_))
        ));
        let odd = test_doc(
            "https://www.wikidata.org/w/api.php",
            "application/json",
            b"{}",
            None,
        );
        assert!(matches!(connector().parse(&odd), Err(ParseError::Drift(_))));
    }

    #[test]
    fn plan_and_paging() {
        let r = FetchRef {
            kind: EntityKind::Band,
            external_id: Some("Q1|Q2|junk".into()),
            url: None,
            hint: None,
        };
        let reqs = connector().plan(&r, &KnownIds::default()).unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].url.as_str().contains("ids=Q1%7CQ2&"));
        let bare = FetchRef {
            kind: EntityKind::Band,
            external_id: None,
            url: None,
            hint: None,
        };
        assert!(connector()
            .plan(&bare, &KnownIds::default())
            .unwrap()
            .is_empty());
        assert_eq!(page_of("bands"), Some((0, DEFAULT_LIMIT)));
        assert_eq!(page_of("bands|offset=100|limit=50"), Some((100, 50)));
        assert_eq!(page_of("labels"), None);
        let result = serde_json::json!({"results": {"bindings": [{"item": {"value": "http://www.wikidata.org/entity/Q42"}}, {"item": {"value": "x"}}]}});
        assert_eq!(sparql_items(&result), vec!["Q42".to_owned()]);
    }
}
