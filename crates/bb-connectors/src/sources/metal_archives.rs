//! Encyclopaedia Metallum (`sources/metal-archives.md`).
//!
//! **Disabled by default.** The site has no API and no licence for reuse;
//! it is fetched only on the `robots` basis, on a `strict` domain row (long
//! delay, low daily cap, the breaker disables it on the second trip), and
//! only after the operator has asked for and received permission (OD-6).
//!
//! External IDs (source `ma`): the numeric band ID; `l<id>` for labels,
//! `p<id>` for people.
//
// UNVERIFIED: every selector in this file. They follow the page structure
// as documented in `sources/metal-archives.md`; no page could be fetched to
// check them. A missing band name is reported as layout drift, so a wrong
// selector shows up in `bb_parse_drift_total` rather than as silent gaps.

use bb_core::enums::{EdgeKind, EntityKind};
use bb_core::text::TextBlock;
use bb_core::{Error, Result};
use scraper::Html;

use crate::connector::{
    Backfill, Connector, EdgeEnd, EdgeRecord, EntityRecord, ExtRef, FetchRef, FetchRequest,
    KnownIds, ParseError, ParsedRecords, RawDoc, TextOutput,
};
use crate::html;
use crate::sources::{drift, url, year_of};

const BASE: &str = "https://www.metal-archives.com";

/// The Metal Archives connector.
#[derive(Debug, Clone, Copy, Default)]
pub struct MetalArchives;

/// The numeric ID at the end of a Metal Archives URL path.
#[must_use]
pub fn trailing_id(href: &str) -> Option<String> {
    let path = href.split(['?', '#']).next()?;
    let last = path.trim_end_matches('/').rsplit('/').next()?;
    (!last.is_empty() && last.len() <= 12 && last.chars().all(|c| c.is_ascii_digit()))
        .then(|| last.to_owned())
}

/// ISO code of the countries the site spells out, for the ones that matter
/// most; others stay empty for another source to fill.
#[must_use]
pub fn country_iso(name: &str) -> Option<&'static str> {
    Some(match name.trim() {
        "Germany" => "DE",
        "United States" => "US",
        "United Kingdom" => "GB",
        "France" => "FR",
        "Italy" => "IT",
        "Spain" => "ES",
        "Norway" => "NO",
        "Sweden" => "SE",
        "Finland" => "FI",
        "Denmark" => "DK",
        "Poland" => "PL",
        "Russia" => "RU",
        "Ukraine" => "UA",
        "Belarus" => "BY",
        "Austria" => "AT",
        "Switzerland" => "CH",
        "Netherlands" => "NL",
        "Belgium" => "BE",
        "Czechia" => "CZ",
        "Slovakia" => "SK",
        "Hungary" => "HU",
        "Greece" => "GR",
        "Canada" => "CA",
        "Brazil" => "BR",
        "Australia" => "AU",
        "Japan" => "JP",
        _ => return None,
    })
}

/// `dt` / `dd` pairs of the statistics block.
fn stats(page: &Html) -> std::result::Result<Vec<(String, scraper::ElementRef<'_>)>, ParseError> {
    let dt = html::sel("#band_stats dt, #label_info dt")?;
    let dd = html::sel("#band_stats dd, #label_info dd")?;
    Ok(page
        .select(&dt)
        .map(|e| html::text_of(e).trim_end_matches(':').to_lowercase())
        .zip(page.select(&dd))
        .collect())
}

fn parse_band(doc: &RawDoc, page: &Html) -> std::result::Result<ParsedRecords, ParseError> {
    let name = html::first_text(page, "h1.band_name")?
        .ok_or_else(|| drift("band page without h1.band_name"))?;
    let id = html::first_attr(page, "h1.band_name a", "href")?
        .as_deref()
        .and_then(trailing_id)
        .or_else(|| trailing_id(&doc.url))
        .or_else(|| doc.fetch_ref.as_ref().and_then(|r| r.external_id.clone()))
        .ok_or_else(|| drift("band page without an id"))?;
    let ext = ExtRef::new("ma", id.clone());
    let mut rec = EntityRecord::new(ext.clone(), EntityKind::Band, name.clone());
    rec.url = Some(format!("{BASE}/bands/_/{id}"));
    // The site lists metal bands only.
    rec.in_scope_hint = true;
    let mut out = ParsedRecords::default();
    let mut blocks = vec![TextBlock::heading(1, name.clone())];
    let label_link = html::sel("a[href*=\"/labels/\"]")?;
    for (key, dd) in stats(page)? {
        let value = html::text_of(dd);
        if value.is_empty() || value == "N/A" {
            continue;
        }
        match key.as_str() {
            "country of origin" => rec.country = country_iso(&value).map(str::to_owned),
            "formed in" => rec.begin_year = year_of(&value),
            "genre" => blocks.push(TextBlock::field("Genre", &value)),
            "themes" | "lyrical themes" => blocks.push(TextBlock::field("Lyrical themes", &value)),
            "status" => blocks.push(TextBlock::field("Status", &value)),
            "current label" | "last label" => {
                if let Some(a) = dd.select(&label_link).next() {
                    if let Some(lid) = a.value().attr("href").and_then(trailing_id) {
                        let label = EdgeEnd::named(
                            ExtRef::new("ma", format!("l{lid}")),
                            EntityKind::Label,
                            html::text_of(a),
                        );
                        let roster = if key == "current label" {
                            "current"
                        } else {
                            "past"
                        };
                        out.edges.push(
                            EdgeRecord::new(
                                EdgeEnd::named(ext.clone(), EntityKind::Band, name.clone()),
                                label,
                                EdgeKind::ReleasedOn,
                            )
                            .attr("roster", roster),
                        );
                    }
                }
            }
            _ => {}
        }
    }
    // Line-up: current and past members link to artist pages.
    for (table, lineup) in [
        ("#band_tab_members_current", "current"),
        ("#band_tab_members_past", "past"),
    ] {
        let rows = html::sel(&format!("{table} tr.lineupRow"))?;
        let artist_link = html::sel("a[href*=\"/artists/\"]")?;
        let cells = html::sel("td")?;
        for row in page.select(&rows) {
            let Some(a) = row.select(&artist_link).next() else {
                continue;
            };
            let Some(pid) = a.value().attr("href").and_then(trailing_id) else {
                continue;
            };
            let person = EdgeEnd::named(
                ExtRef::new("ma", format!("p{pid}")),
                EntityKind::Person,
                html::text_of(a),
            );
            let mut edge = EdgeRecord::new(
                person,
                EdgeEnd::named(ext.clone(), EntityKind::Band, name.clone()),
                EdgeKind::MemberOf,
            )
            .attr("lineup", lineup);
            if let Some(role) = row
                .select(&cells)
                .nth(1)
                .map(html::text_of)
                .filter(|r| !r.is_empty())
            {
                edge = edge.attr("role", role);
            }
            out.edges.push(edge);
        }
    }
    out.about.push(ext);
    out.entities.push(rec);
    out.text = TextOutput::Blocks(blocks);
    Ok(out)
}

fn parse_label(doc: &RawDoc, page: &Html) -> std::result::Result<ParsedRecords, ParseError> {
    let name = html::first_text(page, "h1.label_name")?
        .ok_or_else(|| drift("label page without h1.label_name"))?;
    let id = trailing_id(&doc.url)
        .or_else(|| {
            doc.fetch_ref.as_ref().and_then(|r| {
                r.external_id
                    .as_deref()
                    .map(|e| e.trim_start_matches('l').to_owned())
            })
        })
        .ok_or_else(|| drift("label page without an id"))?;
    let ext = ExtRef::new("ma", format!("l{id}"));
    let mut rec = EntityRecord::new(ext.clone(), EntityKind::Label, name.clone());
    rec.url = Some(format!("{BASE}/labels/_/{id}"));
    let mut blocks = vec![TextBlock::heading(1, name)];
    for (key, dd) in stats(page)? {
        let value = html::text_of(dd);
        if value.is_empty() || value == "N/A" {
            continue;
        }
        match key.as_str() {
            "country" => rec.country = country_iso(&value).map(str::to_owned),
            "founding date" => rec.begin_year = year_of(&value),
            "specialised in" | "specialized in" | "styles/specialties" => {
                blocks.push(TextBlock::field("Specialised in", &value));
            }
            "status" => blocks.push(TextBlock::field("Status", &value)),
            _ => {}
        }
    }
    let mut out = ParsedRecords::default();
    out.about.push(ext);
    out.entities.push(rec);
    out.text = TextOutput::Blocks(blocks);
    Ok(out)
}

impl Connector for MetalArchives {
    fn name(&self) -> &'static str {
        "metal_archives"
    }

    fn applies_to(&self, kind: EntityKind) -> bool {
        matches!(kind, EntityKind::Band | EntityKind::Label)
    }

    fn backfill(&self) -> Backfill {
        Backfill::WithExternalId("ma")
    }

    fn primary_domain(&self) -> Option<&'static str> {
        Some("metal-archives.com")
    }

    fn interval_multiplier(&self, _tier: Option<i16>) -> Option<f64> {
        Some(2.0)
    }

    fn plan(&self, r: &FetchRef, known: &KnownIds) -> Result<Vec<FetchRequest>> {
        let ids: Vec<&str> = match r.external_id.as_deref() {
            Some(id) => vec![id],
            None => known.all("ma").iter().map(String::as_str).collect(),
        };
        let mut out = Vec::new();
        for id in ids {
            let (path, tag, number) = match id.strip_prefix('l') {
                Some(n) => ("labels", "label", n),
                // People pages are personal profiles; they are not fetched.
                None if id.starts_with('p') => continue,
                None => ("bands", "band", id),
            };
            if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit()) {
                return Err(Error::invalid(format!("metal_archives id {id:?}")));
            }
            out.push(FetchRequest::new(url(&format!("{BASE}/{path}/_/{number}"))?).tag(tag));
        }
        Ok(out)
    }

    fn parse(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        let text = doc.text();
        let page = html::parse(&text);
        if doc.tag_is("label") {
            parse_label(doc, &page)
        } else {
            parse_band(doc, &page)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::generic_html::test_doc;

    const BAND: &str = r#"<html><body>
        <h1 class="band_name"><a href="https://www.metal-archives.com/bands/Example/777">Example</a></h1>
        <div id="band_stats"><dl>
          <dt>Country of origin:</dt><dd><a href="/lists/NO">Norway</a></dd>
          <dt>Formed in:</dt><dd>1991</dd>
          <dt>Genre:</dt><dd>Black Metal</dd>
          <dt>Themes:</dt><dd>Winter, Darkness</dd>
          <dt>Current label:</dt><dd><a href="https://www.metal-archives.com/labels/Example_Records/55">Example Records</a></dd>
        </dl></div>
        <div id="band_tab_members_current"><table><tr class="lineupRow">
          <td><a href="https://www.metal-archives.com/artists/Some_Person/9001">Some Person</a></td><td>Guitars</td></tr></table></div>
        </body></html>"#;

    #[test]
    fn band_page() {
        let doc = test_doc(
            "https://www.metal-archives.com/bands/_/777",
            "text/html",
            BAND.as_bytes(),
            Some("band"),
        );
        let recs = MetalArchives.parse(&doc).unwrap();
        let e = &recs.entities[0];
        assert_eq!(
            (e.name.as_str(), e.country.as_deref(), e.begin_year),
            ("Example", Some("NO"), Some(1991))
        );
        assert_eq!(e.ext, ExtRef::new("ma", "777"));
        assert_eq!(recs.edges.len(), 2);
        assert_eq!(recs.edges[0].dst.ext, ExtRef::new("ma", "l55"));
        assert_eq!(recs.edges[0].attrs["roster"], "current");
        assert_eq!(recs.edges[1].src.ext, ExtRef::new("ma", "p9001"));
        assert_eq!(recs.edges[1].attrs["role"], "Guitars");
        let TextOutput::Blocks(blocks) = &recs.text else {
            panic!("expected blocks");
        };
        assert!(blocks
            .iter()
            .any(|b| b.text == "Lyrical themes: Winter, Darkness"));
    }

    #[test]
    fn drift_is_reported() {
        let doc = test_doc(
            "https://www.metal-archives.com/bands/_/777",
            "text/html",
            b"<html><body>Checking your browser</body></html>",
            Some("band"),
        );
        assert!(matches!(
            MetalArchives.parse(&doc),
            Err(ParseError::Drift(_))
        ));
    }

    #[test]
    fn plans() {
        let band = FetchRef {
            kind: EntityKind::Band,
            external_id: Some("777".into()),
            url: None,
            hint: None,
        };
        assert_eq!(
            MetalArchives.plan(&band, &KnownIds::default()).unwrap()[0]
                .url
                .as_str(),
            "https://www.metal-archives.com/bands/_/777"
        );
        let label = FetchRef {
            kind: EntityKind::Label,
            external_id: Some("l55".into()),
            url: None,
            hint: None,
        };
        assert_eq!(
            MetalArchives.plan(&label, &KnownIds::default()).unwrap()[0]
                .url
                .as_str(),
            "https://www.metal-archives.com/labels/_/55"
        );
        let person = FetchRef {
            kind: EntityKind::Person,
            external_id: Some("p9".into()),
            url: None,
            hint: None,
        };
        assert!(MetalArchives
            .plan(&person, &KnownIds::default())
            .unwrap()
            .is_empty());
        assert_eq!(
            trailing_id("/bands/Example/777?x=1").as_deref(),
            Some("777")
        );
        assert_eq!(trailing_id("/bands/Example/"), None);
    }
}
