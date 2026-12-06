//! `MusicBrainz` (`sources/musicbrainz.md`): the backbone of the entity graph.
//! Bulk data comes from the JSON dumps (CC0 core data, `dump_licence`
//! basis); single entities from the web service (`api_terms` basis, one
//! request per second).
//!
//! External IDs are MBIDs under source `mb` (artists, labels and release
//! groups share the UUID space).
//!
//! Dump passes, chained through `Discovery::next` (`Seed::Dump { file }`):
//!
//! | `file`              | reads              | keeps                                             |
//! |---------------------|--------------------|---------------------------------------------------|
//! | `artist`            | `artist.tar.xz`    | artists with a metal tag or genre (in scope)      |
//! | `artist:neighbours` | `artist.tar.xz`    | artists already stored (members, stubs): details  |
//! | `release-group`     | `release-group…`   | release groups credited to an in-scope band       |
//! | `release`           | `release.tar.xz`   | label and catalogue number of those releases      |
//! | `label`             | `label.tar.xz`     | labels already stored: details, parent labels     |
//!
//! Options: `dump_base` (default the `MetaBrainz` JSON dump directory),
//! `extra_tags` (more tag names that count as metal).
//
// DEVIATION: the doc lists an `event` pass (festival line-ups). MusicBrainz
// event coverage of the scenes in scope is thin and the pass is not
// implemented; `played_at` edges come from other sources.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use bb_core::config::ConnectorConfig;
use bb_core::enums::{EdgeKind, EntityKind};
use bb_core::{Error, Result};
use serde_json::Value;

use crate::connector::{
    AliasKind, AliasRecord, ApiEndpoint, Backfill, Connector, DiscoverCtx, Discovery, EdgeEnd,
    EdgeRecord, EntityRecord, ExtRef, FetchRef, FetchRequest, IdAssertion, KnownIds, ParseError,
    ParsedRecords, RawDoc, Seed,
};
use crate::dump::{self, Checkpoint, DumpFormat, DumpRecord, DumpSpec};
use crate::fetch::FetchOutcome;
use crate::sources::{arr_at, country_code, drift, partial_date, str_at, url, year_of};

const SURFACE: &[ApiEndpoint] = &[
    ApiEndpoint::api("musicbrainz.org", "/ws/2/"),
    ApiEndpoint::dump("data.metabrainz.org", "/pub/musicbrainz/data/json-dumps/"),
];
const DEFAULT_DUMP_BASE: &str = "https://data.metabrainz.org/pub/musicbrainz/data/json-dumps/";
const WS: &str = "https://musicbrainz.org/ws/2";
/// Tag and genre names that put an artist in scope. Matched on the whole
/// lower-cased name, or on a name ending in " metal".
// DEVIATION: the doc reads this list from `deploy/seed/metal_genres.toml`,
// which this section does not own; `extra_tags` extends the built-in list.
const METAL_TAGS: &[&str] = &[
    "metal",
    "heavy metal",
    "black metal",
    "death metal",
    "thrash metal",
    "doom metal",
    "power metal",
    "folk metal",
    "pagan metal",
    "viking metal",
    "grindcore",
    "goregrind",
    "deathcore",
    "metalcore",
    "sludge",
    "nsbm",
    "rac",
    "rock against communism",
    "war metal",
    "blackgaze",
    "crust punk",
    "d-beat",
];
/// A tag needs at least this many votes to count (genres always count).
const MIN_TAG_COUNT: i64 = 1;

/// The `MusicBrainz` connector.
#[derive(Debug, Clone)]
pub struct MusicBrainz {
    dump_base: String,
    extra_tags: Arc<Vec<String>>,
}

/// Whether a string is an MBID.
#[must_use]
pub fn is_mbid(s: &str) -> bool {
    s.len() == 36 && uuid::Uuid::parse_str(s).is_ok()
}

fn mb(id: &str) -> ExtRef {
    ExtRef::new("mb", id.to_ascii_lowercase())
}

/// Entity kind of a `MusicBrainz` artist type. Unknown and missing types are
/// treated as bands: most untyped metal artists are groups, and a person
/// wrongly stored as a band is corrected when another source types it.
#[must_use]
pub fn artist_kind(artist_type: Option<&str>) -> EntityKind {
    match artist_type {
        Some("Person" | "Character") => EntityKind::Person,
        _ => EntityKind::Band,
    }
}

/// External IDs asserted by URL relationships.
#[must_use]
pub fn id_from_url(resource: &str) -> Option<(ExtRef, String)> {
    let u = url::Url::parse(resource).ok()?;
    let host = u.host_str()?.trim_start_matches("www.");
    let segments: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    let ext = match (host, segments.as_slice()) {
        ("wikidata.org", ["wiki", q]) if crate::sources::wikidata::is_qid(q) => {
            ExtRef::new("wikidata", *q)
        }
        ("discogs.com", ["artist", id]) => {
            ExtRef::new("discogs", format!("a{}", leading_digits(id)?))
        }
        ("discogs.com", ["label", id]) => {
            ExtRef::new("discogs", format!("l{}", leading_digits(id)?))
        }
        ("metal-archives.com", ["bands", _, id] | ["band", "view", "id", id]) => {
            ExtRef::new("ma", leading_digits(id)?)
        }
        ("metal-archives.com", ["labels", _, id]) => {
            ExtRef::new("ma", format!("l{}", leading_digits(id)?))
        }
        ("last.fm", ["music", name]) => ExtRef::new("lastfm", *name),
        ("bsky.app", ["profile", handle]) => ExtRef::new("bluesky", handle.to_ascii_lowercase()),
        (h, _) if h.ends_with(".bandcamp.com") => {
            ExtRef::new("bandcamp", h.trim_end_matches(".bandcamp.com"))
        }
        _ => return None,
    };
    Some((ext, resource.to_owned()))
}

fn leading_digits(s: &str) -> Option<String> {
    let d: String = s.chars().take_while(char::is_ascii_digit).collect();
    (!d.is_empty()).then_some(d)
}

impl MusicBrainz {
    /// Builds the connector from its options.
    #[must_use]
    pub fn new(cfg: &ConnectorConfig) -> Self {
        let mut base = cfg
            .str_opt("dump_base")
            .unwrap_or(DEFAULT_DUMP_BASE)
            .to_owned();
        if !base.ends_with('/') {
            base.push('/');
        }
        let extra = cfg
            .list_opt("extra_tags")
            .into_iter()
            .map(|t| t.to_lowercase())
            .collect();
        Self {
            dump_base: base,
            extra_tags: Arc::new(extra),
        }
    }

    fn is_metal_tag(&self, name: &str) -> bool {
        let n = name.trim().to_lowercase();
        METAL_TAGS.contains(&n.as_str()) || n.ends_with(" metal") || self.extra_tags.contains(&n)
    }

    /// Whether an artist document carries a metal tag or genre.
    #[must_use]
    pub fn in_scope(&self, artist: &Value) -> bool {
        let tagged = arr_at(artist, "tags").iter().any(|t| {
            t.get("count").and_then(Value::as_i64).unwrap_or(0) >= MIN_TAG_COUNT
                && str_at(t, &["name"]).is_some_and(|n| self.is_metal_tag(n))
        });
        tagged
            || arr_at(artist, "genres")
                .iter()
                .any(|g| str_at(g, &["name"]).is_some_and(|n| self.is_metal_tag(n)))
    }

    /// Maps an artist document (same shape in the dump and the web service).
    #[must_use]
    pub fn map_artist(&self, artist: &Value, scope_hint: bool) -> Option<ParsedRecords> {
        let id = str_at(artist, &["id"]).filter(|i| is_mbid(i))?;
        let name = str_at(artist, &["name"])?;
        let kind = artist_kind(str_at(artist, &["type"]));
        let ext = mb(id);
        let mut rec = EntityRecord::new(ext.clone(), kind, name);
        rec.url = Some(format!("https://musicbrainz.org/artist/{id}"));
        rec.disambiguation = str_at(artist, &["disambiguation"]).map(str::to_owned);
        rec.country = str_at(artist, &["country"]).and_then(country_code);
        if kind == EntityKind::Band {
            rec.begin_year = str_at(artist, &["life-span", "begin"]).and_then(year_of);
            rec.end_year = str_at(artist, &["life-span", "end"]).and_then(year_of);
        }
        rec.in_scope_hint = scope_hint || self.in_scope(artist);
        for alias in arr_at(artist, "aliases") {
            let Some(a) = str_at(alias, &["name"]).filter(|a| *a != name) else {
                continue;
            };
            let kind = match str_at(alias, &["type"]) {
                // Legal names are personal data (G-12); never shown.
                Some("Legal name") => AliasKind::LegalName,
                _ => AliasKind::Alias,
            };
            rec.aliases
                .push(AliasRecord::of_kind(a, kind).lang(str_at(alias, &["locale"])));
        }
        let mut out = ParsedRecords::default();
        out.about.push(ext.clone());
        for rel in arr_at(artist, "relations") {
            let rel_type = str_at(rel, &["type"]).unwrap_or("");
            let backward = str_at(rel, &["direction"]) == Some("backward");
            match str_at(rel, &["target-type"]) {
                Some("artist") => {
                    let Some(other) = rel.get("artist") else {
                        continue;
                    };
                    let (Some(oid), Some(oname)) = (
                        str_at(other, &["id"]).filter(|i| is_mbid(i)),
                        str_at(other, &["name"]),
                    ) else {
                        continue;
                    };
                    let other_kind = artist_kind(str_at(other, &["type"]));
                    let this_end = EdgeEnd::named(ext.clone(), kind, name);
                    let other_end = EdgeEnd::named(mb(oid), other_kind, oname);
                    let mut edge = match rel_type {
                        // forward: this artist is a member of the other.
                        "member of band" if backward => {
                            EdgeRecord::new(other_end, this_end, EdgeKind::MemberOf)
                        }
                        "member of band" => {
                            EdgeRecord::new(this_end, other_end, EdgeKind::MemberOf)
                        }
                        "collaboration" | "supporting musician" if !backward => {
                            EdgeRecord::new(this_end, other_end, EdgeKind::Collab)
                        }
                        _ => continue,
                    };
                    edge.start = str_at(rel, &["begin"]).and_then(partial_date);
                    edge.end = str_at(rel, &["end"]).and_then(partial_date);
                    let roles: Vec<&str> = arr_at(rel, "attributes")
                        .iter()
                        .filter_map(Value::as_str)
                        .collect();
                    if !roles.is_empty() {
                        edge = edge.attr("role", roles.join(", "));
                    }
                    out.edges.push(edge);
                }
                Some("url") => {
                    if let Some((other, page)) =
                        str_at(rel, &["url", "resource"]).and_then(id_from_url)
                    {
                        out.id_assertions.push(IdAssertion {
                            subject: ext.clone(),
                            other,
                            url: Some(page),
                        });
                    }
                }
                _ => {}
            }
        }
        out.entities.push(rec);
        Some(out)
    }

    /// Maps a label document.
    #[must_use]
    pub fn map_label(label: &Value) -> Option<ParsedRecords> {
        let id = str_at(label, &["id"]).filter(|i| is_mbid(i))?;
        let name = str_at(label, &["name"])?;
        let ext = mb(id);
        let mut rec = EntityRecord::new(ext.clone(), EntityKind::Label, name);
        rec.url = Some(format!("https://musicbrainz.org/label/{id}"));
        rec.disambiguation = str_at(label, &["disambiguation"]).map(str::to_owned);
        rec.country = str_at(label, &["country"]).and_then(country_code);
        rec.begin_year = str_at(label, &["life-span", "begin"]).and_then(year_of);
        rec.end_year = str_at(label, &["life-span", "end"]).and_then(year_of);
        for alias in arr_at(label, "aliases") {
            if let Some(a) = str_at(alias, &["name"]).filter(|a| *a != name) {
                rec.aliases
                    .push(AliasRecord::new(a).lang(str_at(alias, &["locale"])));
            }
        }
        let mut out = ParsedRecords::default();
        out.about.push(ext.clone());
        for rel in arr_at(label, "relations") {
            match str_at(rel, &["target-type"]) {
                Some("label") if str_at(rel, &["type"]) == Some("label ownership") => {
                    let Some(other) = rel.get("label") else {
                        continue;
                    };
                    let (Some(oid), Some(oname)) = (
                        str_at(other, &["id"]).filter(|i| is_mbid(i)),
                        str_at(other, &["name"]),
                    ) else {
                        continue;
                    };
                    let this_end = EdgeEnd::named(ext.clone(), EntityKind::Label, name);
                    let other_end = EdgeEnd::named(mb(oid), EntityKind::Label, oname);
                    // forward: this label owns the other, so the other is
                    // the sub-label.
                    let edge = if str_at(rel, &["direction"]) == Some("backward") {
                        EdgeRecord::new(this_end, other_end, EdgeKind::SublabelOf)
                    } else {
                        EdgeRecord::new(other_end, this_end, EdgeKind::SublabelOf)
                    };
                    out.edges.push(edge);
                }
                Some("url") => {
                    if let Some((other, page)) =
                        str_at(rel, &["url", "resource"]).and_then(id_from_url)
                    {
                        out.id_assertions.push(IdAssertion {
                            subject: ext.clone(),
                            other,
                            url: Some(page),
                        });
                    }
                }
                _ => {}
            }
        }
        out.entities.push(rec);
        Some(out)
    }
}

/// MBIDs and names of the artists credited on a release or release group.
fn credited(doc: &Value) -> Vec<(String, &str)> {
    arr_at(doc, "artist-credit")
        .iter()
        .filter_map(|c| c.get("artist"))
        .filter_map(|a| {
            Some((
                str_at(a, &["id"])
                    .filter(|i| is_mbid(i))?
                    .to_ascii_lowercase(),
                str_at(a, &["name"])?,
            ))
        })
        .collect()
}

/// Maps a release group credited to at least one band in `bands`.
#[must_use]
pub fn map_release_group(rg: &Value, bands: &HashSet<String>) -> Option<ParsedRecords> {
    let id = str_at(rg, &["id"]).filter(|i| is_mbid(i))?;
    let title = str_at(rg, &["title"])?;
    let credits: Vec<(String, &str)> = credited(rg)
        .into_iter()
        .filter(|(a, _)| bands.contains(a))
        .collect();
    if credits.is_empty() {
        return None;
    }
    let ext = mb(id);
    let mut rec = EntityRecord::new(ext.clone(), EntityKind::Release, title);
    rec.url = Some(format!("https://musicbrainz.org/release-group/{id}"));
    rec.begin_year = str_at(rg, &["first-release-date"]).and_then(year_of);
    rec.disambiguation = str_at(rg, &["primary-type"]).map(str::to_owned);
    let mut out = ParsedRecords::default();
    let start = str_at(rg, &["first-release-date"]).and_then(partial_date);
    let split = credits.len() > 1;
    for (artist, _) in &credits {
        let mut edge = EdgeRecord::new(
            EdgeEnd::known(mb(artist), EntityKind::Band),
            EdgeEnd::known(ext.clone(), EntityKind::Release),
            EdgeKind::Released,
        );
        edge.start = start;
        out.edges.push(edge);
    }
    if split {
        // A release shared by several in-scope bands is a split.
        for (i, (a, _)) in credits.iter().enumerate() {
            for (b, _) in credits.iter().skip(i + 1) {
                let mut edge = EdgeRecord::new(
                    EdgeEnd::known(mb(a), EntityKind::Band),
                    EdgeEnd::known(mb(b), EntityKind::Band),
                    EdgeKind::SplitWith,
                );
                edge.start = start;
                edge.via_release = Some(EdgeEnd::known(ext.clone(), EntityKind::Release));
                out.edges.push(edge);
            }
        }
    }
    out.entities.push(rec);
    Some(out)
}

/// Maps the label information of a release credited to a band in `bands`:
/// `released_on` edges band → label, evidenced by the release group.
#[must_use]
pub fn map_release(release: &Value, bands: &HashSet<String>) -> Option<ParsedRecords> {
    let credits: Vec<(String, &str)> = credited(release)
        .into_iter()
        .filter(|(a, _)| bands.contains(a))
        .collect();
    if credits.is_empty() {
        return None;
    }
    let via = str_at(release, &["release-group", "id"])
        .filter(|i| is_mbid(i))
        .map(|rg| EdgeEnd::known(mb(rg), EntityKind::Release));
    let start = str_at(release, &["date"]).and_then(partial_date);
    let mut out = ParsedRecords::default();
    for info in arr_at(release, "label-info") {
        let Some(label) = info.get("label") else {
            continue;
        };
        let (Some(lid), Some(lname)) = (
            str_at(label, &["id"]).filter(|i| is_mbid(i)),
            str_at(label, &["name"]),
        ) else {
            continue;
        };
        // "[no label]" is a MusicBrainz special-purpose label.
        if lid == "157afde4-4bf5-4039-8ad2-5a15acc85176" {
            continue;
        }
        for (artist, _) in &credits {
            let mut edge = EdgeRecord::new(
                EdgeEnd::known(mb(artist), EntityKind::Band),
                EdgeEnd::named(mb(lid), EntityKind::Label, lname),
                EdgeKind::ReleasedOn,
            );
            edge.start = start;
            edge.via_release.clone_from(&via);
            if let Some(catno) = str_at(info, &["catalog-number"]) {
                edge = edge.attr("catno", catno);
            }
            out.edges.push(edge);
        }
    }
    (!out.edges.is_empty()).then_some(out)
}

/// The pass after `file`, if any.
#[must_use]
pub fn next_pass(file: &str) -> Option<&'static str> {
    match file {
        "artist" => Some("artist:neighbours"),
        "artist:neighbours" => Some("release-group"),
        "release-group" => Some("release"),
        "release" => Some("label"),
        _ => None,
    }
}

/// The SHA-256 of `file` in a `SHA256SUMS` listing.
#[must_use]
pub fn checksum_for(listing: &str, file: &str) -> Option<String> {
    listing.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        (name == file && hash.len() == 64).then(|| hash.to_ascii_lowercase())
    })
}

impl MusicBrainz {
    async fn small_file(&self, ctx: &DiscoverCtx, u: &str) -> Result<Option<String>> {
        let req = FetchRequest::new(url(u)?)
            .accept("text/plain,*/*;q=0.5")
            .index();
        match ctx.get(&req).await? {
            FetchOutcome::Fetched(f) => Ok(Some(String::from_utf8_lossy(&f.body).into_owned())),
            _ => Ok(None),
        }
    }

    async fn import_pass(
        &self,
        ctx: &DiscoverCtx,
        file: &str,
        checkpoint: Option<&Value>,
    ) -> Result<Discovery> {
        let archive = match file {
            "artist" | "artist:neighbours" => "artist",
            "release-group" | "release" | "label" => file,
            other => {
                return Err(Error::invalid(format!(
                    "musicbrainz has no dump pass {other:?}"
                )))
            }
        };
        // `LATEST` names the directory of the newest complete dump.
        let latest = self
            .small_file(ctx, &format!("{}LATEST", self.dump_base))
            .await?
            .map(|s| s.trim().to_owned())
            .filter(|s| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            })
            .ok_or_else(|| Error::upstream("musicbrainz", "cannot read the LATEST dump pointer"))?;
        let dir = format!("{}{latest}/", self.dump_base);
        let archive_name = format!("{archive}.tar.xz");
        let sha256 = self
            .small_file(ctx, &format!("{dir}SHA256SUMS"))
            .await?
            .and_then(|l| checksum_for(&l, &archive_name));
        let spec = DumpSpec {
            connector: "musicbrainz",
            file: file.to_owned(),
            url: url(&format!("{dir}{archive_name}"))?,
            format: DumpFormat::TarXzJsonLines {
                member: format!("mbdump/{archive}"),
            },
            sha256,
        };
        let cp = Checkpoint::from_seed(checkpoint);
        let this = self.clone();
        let outcome = match file {
            "artist" => {
                dump::import(ctx, spec, cp, move |rec| match rec {
                    DumpRecord::Json(v) if this.in_scope(&v) => this.map_artist(&v, true),
                    _ => None,
                })
                .await?
            }
            "artist:neighbours" => {
                let known = ctx.external_ids("mb", None, false).await?;
                dump::import(ctx, spec, cp, move |rec| match rec {
                    DumpRecord::Json(v)
                        if !this.in_scope(&v)
                            && str_at(&v, &["id"]).is_some_and(|i| known.contains(i)) =>
                    {
                        this.map_artist(&v, false)
                    }
                    _ => None,
                })
                .await?
            }
            "release-group" => {
                let bands = ctx.external_ids("mb", Some(EntityKind::Band), true).await?;
                dump::import(ctx, spec, cp, move |rec| match rec {
                    DumpRecord::Json(v) => map_release_group(&v, &bands),
                    DumpRecord::Xml(_) => None,
                })
                .await?
            }
            "release" => {
                let bands = ctx.external_ids("mb", Some(EntityKind::Band), true).await?;
                dump::import(ctx, spec, cp, move |rec| match rec {
                    DumpRecord::Json(v) => map_release(&v, &bands),
                    DumpRecord::Xml(_) => None,
                })
                .await?
            }
            _ => {
                let known = ctx
                    .external_ids("mb", Some(EntityKind::Label), false)
                    .await?;
                dump::import(ctx, spec, cp, move |rec| match rec {
                    DumpRecord::Json(v)
                        if str_at(&v, &["id"]).is_some_and(|i| known.contains(i)) =>
                    {
                        Self::map_label(&v)
                    }
                    _ => None,
                })
                .await?
            }
        };
        Ok(Discovery {
            next: next_pass(file).map(|f| Seed::Dump {
                file: f.to_owned(),
                checkpoint: None,
            }),
            records_written: outcome.report.entities + outcome.report.edges,
            ..Discovery::default()
        })
    }
}

#[async_trait]
impl Connector for MusicBrainz {
    fn name(&self) -> &'static str {
        "musicbrainz"
    }

    fn api_surface(&self) -> &'static [ApiEndpoint] {
        SURFACE
    }

    fn applies_to(&self, kind: EntityKind) -> bool {
        matches!(
            kind,
            EntityKind::Band | EntityKind::Person | EntityKind::Label
        )
    }

    fn backfill(&self) -> Backfill {
        Backfill::WithExternalId("mb")
    }

    fn primary_domain(&self) -> Option<&'static str> {
        Some("musicbrainz.org")
    }

    async fn discover(&self, ctx: &DiscoverCtx, seed: Seed) -> Result<Discovery> {
        match seed {
            Seed::Dump { file, checkpoint } => {
                self.import_pass(ctx, &file, checkpoint.as_ref()).await
            }
            other => Err(Error::invalid(format!(
                "musicbrainz has no discovery for {other:?}"
            ))),
        }
    }

    fn plan(&self, r: &FetchRef, known: &KnownIds) -> Result<Vec<FetchRequest>> {
        let Some(id) = r
            .external_id
            .as_deref()
            .or_else(|| known.first("mb"))
            .filter(|i| is_mbid(i))
        else {
            return Ok(Vec::new());
        };
        let kind = known.kind.unwrap_or(r.kind);
        let (path, inc, tag) = match kind {
            EntityKind::Band | EntityKind::Person => (
                "artist",
                "aliases+tags+genres+artist-rels+url-rels",
                "artist",
            ),
            EntityKind::Label => ("label", "aliases+label-rels+url-rels", "label"),
            other => {
                return Err(Error::invalid(format!(
                    "musicbrainz does not fetch a {other}"
                )))
            }
        };
        // `inc` uses a literal `+`, which the web service reads as a
        // separator; it must not be percent-encoded.
        let u = url(&format!(
            "{WS}/{path}/{}?inc={inc}&fmt=json",
            id.to_ascii_lowercase()
        ))?;
        Ok(vec![FetchRequest::json(u).tag(tag)])
    }

    fn parse(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        let value = doc.json()?;
        if value.get("error").is_some() {
            return Err(ParseError::Malformed(
                "web service error document".to_owned(),
            ));
        }
        let mapped = if doc.tag_is("label") {
            Self::map_label(&value)
        } else {
            self.map_artist(&value, false)
        };
        mapped.ok_or_else(|| drift("entity document without id or name"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::generic_html::test_doc;

    const BAND: &str = "0383dadf-2a4e-4d10-a46a-e9e041da8eb3";
    const PERSON: &str = "11111111-2222-4333-8444-555555555555";
    const LABEL: &str = "99999999-2222-4333-8444-555555555555";
    const RG: &str = "aaaaaaaa-2222-4333-8444-555555555555";

    fn connector() -> MusicBrainz {
        MusicBrainz::new(&ConnectorConfig::default())
    }

    fn artist() -> Value {
        serde_json::json!({
            "id": BAND, "name": "Example", "type": "Group", "country": "NO", "disambiguation": "Norwegian black metal",
            "life-span": {"begin": "1991", "end": null},
            "aliases": [{"name": "Exampel", "locale": "no", "type": "Artist name"}, {"name": "Example"}],
            "tags": [{"name": "Black Metal", "count": 5}, {"name": "norwegian", "count": 2}],
            "relations": [
                {"type": "member of band", "direction": "backward", "target-type": "artist", "begin": "1991", "end": "1993-05",
                 "attributes": ["guitar"], "artist": {"id": PERSON, "name": "Some Person", "type": "Person"}},
                {"type": "discogs", "target-type": "url", "url": {"resource": "https://www.discogs.com/artist/12345-Example"}},
                {"type": "wikidata", "target-type": "url", "url": {"resource": "https://www.wikidata.org/wiki/Q1000"}}
            ]
        })
    }

    #[test]
    fn artist_mapping() {
        let c = connector();
        assert!(c.in_scope(&artist()));
        let recs = c.map_artist(&artist(), false).unwrap();
        let e = &recs.entities[0];
        assert_eq!(
            (e.kind, e.country.as_deref(), e.begin_year, e.end_year),
            (EntityKind::Band, Some("NO"), Some(1991), None)
        );
        assert!(e.in_scope_hint);
        assert_eq!(e.aliases.len(), 1);
        assert_eq!(recs.edges.len(), 1);
        let edge = &recs.edges[0];
        assert_eq!(edge.kind, EdgeKind::MemberOf);
        assert_eq!(edge.src.ext, ExtRef::new("mb", PERSON));
        assert_eq!(edge.dst.ext, ExtRef::new("mb", BAND));
        assert_eq!(edge.attrs["role"], "guitar");
        assert!(edge.end.is_some());
        let others: Vec<String> = recs.id_assertions.iter().map(|a| a.other.key()).collect();
        assert_eq!(
            others,
            vec!["discogs:a12345".to_owned(), "wikidata:Q1000".to_owned()]
        );
    }

    #[test]
    fn scope_and_kinds() {
        let c = connector();
        assert!(!c.in_scope(&serde_json::json!({"tags": [{"name": "jazz", "count": 9}]})));
        assert!(c.in_scope(&serde_json::json!({"genres": [{"name": "atmospheric black metal"}]})));
        assert_eq!(artist_kind(Some("Person")), EntityKind::Person);
        assert_eq!(artist_kind(None), EntityKind::Band);
    }

    #[test]
    fn releases() {
        let bands: HashSet<String> = [BAND.to_owned()].into_iter().collect();
        let rg = serde_json::json!({"id": RG, "title": "Demo", "first-release-date": "1992-03", "primary-type": "Album",
            "artist-credit": [{"artist": {"id": BAND, "name": "Example"}}]});
        let recs = map_release_group(&rg, &bands).unwrap();
        assert_eq!(recs.entities[0].kind, EntityKind::Release);
        assert_eq!(recs.edges[0].kind, EdgeKind::Released);
        assert!(map_release_group(&rg, &HashSet::new()).is_none());
        let release = serde_json::json!({"id": RG, "date": "1992-03-01", "release-group": {"id": RG},
            "artist-credit": [{"artist": {"id": BAND, "name": "Example"}}],
            "label-info": [{"catalog-number": "EX 001", "label": {"id": LABEL, "name": "Example Records"}}, {"label": null}]});
        let recs = map_release(&release, &bands).unwrap();
        assert_eq!(recs.edges.len(), 1);
        assert_eq!(recs.edges[0].kind, EdgeKind::ReleasedOn);
        assert_eq!(recs.edges[0].attrs["catno"], "EX 001");
        assert_eq!(recs.edges[0].dst.name.as_deref(), Some("Example Records"));
        assert!(recs.edges[0].via_release.is_some());
    }

    #[test]
    fn plan_and_parse() {
        let c = connector();
        let r = FetchRef {
            kind: EntityKind::Band,
            external_id: Some(BAND.to_owned()),
            url: None,
            hint: None,
        };
        let reqs = c.plan(&r, &KnownIds::default()).unwrap();
        assert_eq!(reqs[0].url.as_str(), format!("https://musicbrainz.org/ws/2/artist/{BAND}?inc=aliases+tags+genres+artist-rels+url-rels&fmt=json"));
        let bare = FetchRef {
            kind: EntityKind::Band,
            external_id: None,
            url: None,
            hint: None,
        };
        assert!(c.plan(&bare, &KnownIds::default()).unwrap().is_empty());
        let doc = test_doc(
            "https://musicbrainz.org/ws/2/artist/x",
            "application/json",
            artist().to_string().as_bytes(),
            Some("artist"),
        );
        assert_eq!(c.parse(&doc).unwrap().entities.len(), 1);
        let bad = test_doc(
            "https://musicbrainz.org/ws/2/artist/x",
            "application/json",
            b"{}",
            Some("artist"),
        );
        assert!(matches!(c.parse(&bad), Err(ParseError::Drift(_))));
    }

    #[test]
    fn helpers() {
        assert_eq!(next_pass("artist"), Some("artist:neighbours"));
        assert_eq!(next_pass("label"), None);
        let sums = "abc  other.tar.xz\n0123456789abcdef0123456789abcdef0123456789abcdef0123456789ABCDEF *artist.tar.xz\n";
        assert_eq!(
            checksum_for(sums, "artist.tar.xz").as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert_eq!(checksum_for(sums, "label.tar.xz"), None);
        assert_eq!(
            id_from_url("https://example.bandcamp.com/")
                .map(|(e, _)| e.key())
                .as_deref(),
            Some("bandcamp:example")
        );
        assert_eq!(
            id_from_url("https://www.metal-archives.com/bands/Example/777")
                .map(|(e, _)| e.key())
                .as_deref(),
            Some("ma:777")
        );
        assert!(id_from_url("https://example.org/").is_none());
    }
}
