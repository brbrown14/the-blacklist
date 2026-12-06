//! Discogs (`sources/discogs.md`): label rosters, name variations and band
//! membership. Monthly XML dumps (CC0, `dump_licence` basis) and the API
//! (`api_terms` basis; needs `secrets.discogs_token`).
//!
//! External IDs (source `discogs`) carry a type prefix because Discogs
//! numbers artists, labels and releases separately: `a123`, `l123`, `r123`.
//!
//! Dump passes: `Seed::Dump { file: "artists" }` then `"labels"`. Discogs
//! artists carry no genre, so a dump pass only fills in artists and labels
//! whose Discogs ID another source has already asserted.
//!
//! Options: `dump_date` (`YYYYMMDD`, required for dump seeds), `dump_base`.

use async_trait::async_trait;
use bb_core::config::ConnectorConfig;
use bb_core::enums::{EdgeKind, EntityKind};
use bb_core::{Error, Result};
use serde_json::Value;

use crate::connector::{
    AliasKind, AliasRecord, ApiEndpoint, Backfill, Connector, DiscoverCtx, Discovery, EdgeEnd,
    EdgeRecord, EntityRecord, ExtRef, FetchRef, FetchRequest, KnownIds, ParseError, ParsedRecords,
    RawDoc, Seed,
};
use crate::dump::{self, Checkpoint, DumpFormat, DumpRecord, DumpSpec};
use crate::sources::{arr_at, drift, str_at, url};
use crate::xml::XmlNode;

const SURFACE: &[ApiEndpoint] = &[
    ApiEndpoint::api("api.discogs.com", "/"),
    ApiEndpoint::dump("discogs-data-dumps.s3.us-west-2.amazonaws.com", "/data/"),
];
const DEFAULT_DUMP_BASE: &str = "https://discogs-data-dumps.s3.us-west-2.amazonaws.com/data/";
const API: &str = "https://api.discogs.com";

/// The Discogs connector.
#[derive(Debug, Clone)]
pub struct Discogs {
    dump_base: String,
    dump_date: Option<String>,
}

/// One artist or label, whether read from the dump or the API.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profile {
    /// Numeric ID.
    pub id: String,
    /// Name as listed, possibly with a `(2)` suffix.
    pub name: String,
    /// Real name (people) — personal data.
    pub realname: Option<String>,
    /// Name variations.
    pub variations: Vec<String>,
    /// Aliases: `(id, name)`.
    pub aliases: Vec<(String, String)>,
    /// Members: `(id, name)`.
    pub members: Vec<(String, String)>,
    /// Groups this artist is in: `(id, name)`.
    pub groups: Vec<(String, String)>,
    /// Parent label: `(id, name)`.
    pub parent: Option<(String, String)>,
    /// Sub-labels: `(id, name)`.
    pub sublabels: Vec<(String, String)>,
}

/// Splits Discogs' numeric disambiguation suffix off a name:
/// `"Example (2)"` → `("Example", Some("2"))`.
#[must_use]
pub fn split_suffix(name: &str) -> (&str, Option<&str>) {
    let name = name.trim();
    if let Some(open) = name.rfind(" (") {
        let inner = &name[open + 2..];
        if let Some(n) = inner.strip_suffix(')') {
            if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                return (name[..open].trim_end(), Some(n));
            }
        }
    }
    (name, None)
}

fn is_numeric(s: &str) -> bool {
    !s.is_empty() && s.len() <= 12 && s.chars().all(|c| c.is_ascii_digit())
}

fn artist_ext(id: &str) -> ExtRef {
    ExtRef::new("discogs", format!("a{id}"))
}

fn label_ext(id: &str) -> ExtRef {
    ExtRef::new("discogs", format!("l{id}"))
}

fn id_name_children(node: &XmlNode, list: &str) -> Vec<(String, String)> {
    let Some(parent) = node.child(list) else {
        return Vec::new();
    };
    parent
        .children_named("name")
        .filter_map(|n| {
            Some((
                n.attr("id").filter(|i| is_numeric(i))?.to_owned(),
                n.text.trim().to_owned(),
            ))
        })
        .filter(|(_, name)| !name.is_empty())
        .collect()
}

/// Reads an `<artist>` element of the dump.
#[must_use]
pub fn artist_from_xml(node: &XmlNode) -> Option<Profile> {
    let id = node.text_of("id").filter(|i| is_numeric(i))?.to_owned();
    let name = node.text_of("name")?.to_owned();
    Some(Profile {
        id,
        name,
        realname: node.text_of("realname").map(str::to_owned),
        variations: node
            .child("namevariations")
            .map(|v| {
                v.children_named("name")
                    .map(|n| n.text.trim().to_owned())
                    .collect()
            })
            .unwrap_or_default(),
        aliases: id_name_children(node, "aliases"),
        members: id_name_children(node, "members"),
        groups: id_name_children(node, "groups"),
        parent: None,
        sublabels: Vec::new(),
    })
}

/// Reads a `<label>` element of the dump.
#[must_use]
pub fn label_from_xml(node: &XmlNode) -> Option<Profile> {
    let id = node.text_of("id").filter(|i| is_numeric(i))?.to_owned();
    let name = node.text_of("name")?.to_owned();
    let parent = node.child("parentLabel").and_then(|p| {
        Some((
            p.attr("id").filter(|i| is_numeric(i))?.to_owned(),
            p.text.trim().to_owned(),
        ))
    });
    let sublabels = node
        .child("sublabels")
        .map(|s| {
            s.children_named("label")
                .filter_map(|l| {
                    Some((
                        l.attr("id").filter(|i| is_numeric(i))?.to_owned(),
                        l.text.trim().to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Profile {
        id,
        name,
        parent,
        sublabels,
        ..Profile::default()
    })
}

fn id_name_json(v: &Value, key: &str) -> Vec<(String, String)> {
    arr_at(v, key)
        .iter()
        .filter_map(|x| {
            Some((
                x.get("id").and_then(Value::as_u64)?.to_string(),
                str_at(x, &["name"])?.to_owned(),
            ))
        })
        .collect()
}

/// Reads an API artist or label document.
#[must_use]
pub fn profile_from_json(v: &Value) -> Option<Profile> {
    let id = v.get("id").and_then(Value::as_u64)?.to_string();
    let name = str_at(v, &["name"])?.to_owned();
    Some(Profile {
        id,
        name,
        realname: str_at(v, &["realname"]).map(str::to_owned),
        variations: arr_at(v, "namevariations")
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        aliases: id_name_json(v, "aliases"),
        members: id_name_json(v, "members"),
        groups: id_name_json(v, "groups"),
        parent: v.get("parent_label").and_then(|p| {
            Some((
                p.get("id").and_then(Value::as_u64)?.to_string(),
                str_at(p, &["name"])?.to_owned(),
            ))
        }),
        sublabels: id_name_json(v, "sublabels"),
    })
}

/// Records of an artist profile.
#[must_use]
pub fn artist_records(p: &Profile) -> ParsedRecords {
    let (name, suffix) = split_suffix(&p.name);
    // An artist with members is a group; one that is in groups is a person.
    let kind = if p.members.is_empty() && (!p.groups.is_empty() || p.realname.is_some()) {
        EntityKind::Person
    } else {
        EntityKind::Band
    };
    let ext = artist_ext(&p.id);
    let mut rec = EntityRecord::new(ext.clone(), kind, name);
    rec.url = Some(format!("https://www.discogs.com/artist/{}", p.id));
    rec.disambiguation = suffix.map(|n| format!("Discogs ({n})"));
    for v in &p.variations {
        let (v, _) = split_suffix(v);
        if !v.is_empty() && v != name {
            rec.aliases.push(AliasRecord::new(v));
        }
    }
    // The real name is personal data (G-12). It is kept, as `legal_name`
    // (never shown), only for people who are members of a band: there it
    // helps entity resolution tell namesakes apart.
    if kind == EntityKind::Person && !p.groups.is_empty() {
        if let Some(real) = p.realname.as_deref().filter(|r| *r != name) {
            rec.aliases
                .push(AliasRecord::of_kind(real, AliasKind::LegalName));
        }
    }
    let mut out = ParsedRecords::default();
    out.about.push(ext.clone());
    let this = EdgeEnd::named(ext, kind, name);
    for (id, member) in &p.members {
        let (member, _) = split_suffix(member);
        out.edges.push(EdgeRecord::new(
            EdgeEnd::named(artist_ext(id), EntityKind::Person, member),
            this.clone(),
            EdgeKind::MemberOf,
        ));
    }
    if kind == EntityKind::Person {
        for (id, group) in &p.groups {
            let (group, _) = split_suffix(group);
            out.edges.push(EdgeRecord::new(
                this.clone(),
                EdgeEnd::named(artist_ext(id), EntityKind::Band, group),
                EdgeKind::MemberOf,
            ));
        }
    }
    out.entities.push(rec);
    out
}

/// Records of a label profile.
#[must_use]
pub fn label_records(p: &Profile) -> ParsedRecords {
    let (name, suffix) = split_suffix(&p.name);
    let ext = label_ext(&p.id);
    let mut rec = EntityRecord::new(ext.clone(), EntityKind::Label, name);
    rec.url = Some(format!("https://www.discogs.com/label/{}", p.id));
    rec.disambiguation = suffix.map(|n| format!("Discogs ({n})"));
    let mut out = ParsedRecords::default();
    out.about.push(ext.clone());
    let this = EdgeEnd::named(ext, EntityKind::Label, name);
    if let Some((id, parent)) = &p.parent {
        let (parent, _) = split_suffix(parent);
        out.edges.push(EdgeRecord::new(
            this.clone(),
            EdgeEnd::named(label_ext(id), EntityKind::Label, parent),
            EdgeKind::SublabelOf,
        ));
    }
    for (id, sub) in &p.sublabels {
        let (sub, _) = split_suffix(sub);
        out.edges.push(EdgeRecord::new(
            EdgeEnd::named(label_ext(id), EntityKind::Label, sub),
            this.clone(),
            EdgeKind::SublabelOf,
        ));
    }
    out.entities.push(rec);
    out
}

impl Discogs {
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
        let dump_date = cfg
            .str_opt("dump_date")
            .filter(|d| d.len() == 8 && d.chars().all(|c| c.is_ascii_digit()))
            .map(str::to_owned);
        Self {
            dump_base: base,
            dump_date,
        }
    }
}

#[async_trait]
impl Connector for Discogs {
    fn name(&self) -> &'static str {
        "discogs"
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
        Backfill::WithExternalId("discogs")
    }

    fn primary_domain(&self) -> Option<&'static str> {
        Some("discogs.com")
    }

    fn interval_multiplier(&self, _tier: Option<i16>) -> Option<f64> {
        Some(2.0)
    }

    fn required_secret(&self) -> Option<&'static str> {
        Some("discogs_token")
    }

    async fn discover(&self, ctx: &DiscoverCtx, seed: Seed) -> Result<Discovery> {
        let Seed::Dump { file, checkpoint } = seed else {
            return Err(Error::invalid("discogs discovers from dump seeds only"));
        };
        let date = self.dump_date.as_deref().ok_or_else(|| {
            Error::invalid("connectors.discogs.options.dump_date (YYYYMMDD) is not set")
        })?;
        let (record, prefix, next) = match file.as_str() {
            "artists" => ("artist", 'a', Some("labels")),
            "labels" => ("label", 'l', None),
            other => {
                return Err(Error::invalid(format!(
                    "discogs has no dump pass {other:?}"
                )))
            }
        };
        let spec = DumpSpec {
            connector: "discogs",
            file: file.clone(),
            url: url(&format!(
                "{}{}/discogs_{date}_{file}.xml.gz",
                self.dump_base,
                &date[..4]
            ))?,
            format: DumpFormat::GzXml {
                record: record.to_owned(),
            },
            sha256: None,
        };
        let known = ctx.external_ids("discogs", None, false).await?;
        let is_artist = record == "artist";
        let outcome = dump::import(
            ctx,
            spec,
            Checkpoint::from_seed(checkpoint.as_ref()),
            move |rec| {
                let DumpRecord::Xml(node) = rec else {
                    return None;
                };
                let id = node.text_of("id")?;
                if !known.contains(&format!("{prefix}{id}")) {
                    return None;
                }
                if is_artist {
                    artist_from_xml(&node).map(|p| artist_records(&p))
                } else {
                    label_from_xml(&node).map(|p| label_records(&p))
                }
            },
        )
        .await?;
        Ok(Discovery {
            next: next.map(|f| Seed::Dump {
                file: f.to_owned(),
                checkpoint: None,
            }),
            records_written: outcome.report.entities + outcome.report.edges,
            ..Discovery::default()
        })
    }

    fn plan(&self, r: &FetchRef, known: &KnownIds) -> Result<Vec<FetchRequest>> {
        let ids: Vec<&str> = match r.external_id.as_deref() {
            Some(id) => vec![id],
            None => known.all("discogs").iter().map(String::as_str).collect(),
        };
        let mut out = Vec::new();
        for id in ids {
            let (path, tag) = match id.chars().next() {
                Some('a') => ("artists", "artist"),
                Some('l') => ("labels", "label"),
                // Releases are not fetched one by one.
                _ => continue,
            };
            let number = &id[1..];
            if is_numeric(number) {
                out.push(FetchRequest::json(url(&format!("{API}/{path}/{number}"))?).tag(tag));
            }
        }
        Ok(out)
    }

    fn parse(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        let value = doc.json()?;
        let profile = profile_from_json(&value)
            .ok_or_else(|| drift("discogs document without id or name"))?;
        Ok(if doc.tag_is("label") {
            label_records(&profile)
        } else {
            artist_records(&profile)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::generic_html::test_doc;
    use crate::xml::read_records;

    #[test]
    fn suffixes() {
        assert_eq!(split_suffix("Example (2)"), ("Example", Some("2")));
        assert_eq!(split_suffix("Example (Live)"), ("Example (Live)", None));
        assert_eq!(split_suffix(" Plain "), ("Plain", None));
    }

    #[test]
    fn artist_from_dump() {
        let xml = r#"<artists><artist><id>42</id><name>Example (3)</name><namevariations><name>Exampel</name></namevariations>
            <members><name id="7">Some Person</name><name id="x">bad</name></members></artist></artists>"#;
        let mut profiles = Vec::new();
        read_records(xml.as_bytes(), "artist", |n| {
            profiles.extend(artist_from_xml(&n));
            Ok(true)
        })
        .unwrap();
        let recs = artist_records(&profiles[0]);
        let e = &recs.entities[0];
        assert_eq!((e.name.as_str(), e.kind), ("Example", EntityKind::Band));
        assert_eq!(e.ext, ExtRef::new("discogs", "a42"));
        assert_eq!(e.disambiguation.as_deref(), Some("Discogs (3)"));
        assert_eq!(e.aliases.len(), 1);
        assert_eq!(recs.edges.len(), 1);
        assert_eq!(recs.edges[0].src.ext, ExtRef::new("discogs", "a7"));
    }

    #[test]
    fn person_real_name_only_for_band_members() {
        let solo = Profile {
            id: "1".into(),
            name: "Stage Name".into(),
            realname: Some("Real Name".into()),
            ..Profile::default()
        };
        assert!(artist_records(&solo).entities[0].aliases.is_empty());
        let member = Profile {
            groups: vec![("9".into(), "Band".into())],
            ..solo
        };
        let recs = artist_records(&member);
        assert_eq!(recs.entities[0].aliases[0].kind, AliasKind::LegalName);
        assert_eq!(recs.edges[0].kind, EdgeKind::MemberOf);
        assert_eq!(recs.edges[0].dst.ext, ExtRef::new("discogs", "a9"));
    }

    #[test]
    fn label_api_document() {
        let body = br#"{"id": 5, "name": "Example Records", "parent_label": {"id": 6, "name": "Parent"}, "sublabels": [{"id": 8, "name": "Sub (2)"}]}"#;
        let doc = test_doc(
            "https://api.discogs.com/labels/5",
            "application/json",
            body,
            Some("label"),
        );
        let c = Discogs::new(&ConnectorConfig::default());
        let recs = c.parse(&doc).unwrap();
        assert_eq!(recs.entities[0].kind, EntityKind::Label);
        assert_eq!(recs.edges.len(), 2);
        assert_eq!(recs.edges[0].dst.ext, ExtRef::new("discogs", "l6"));
        assert_eq!(recs.edges[1].src.name.as_deref(), Some("Sub"));
        let r = FetchRef {
            kind: EntityKind::Label,
            external_id: Some("l5".into()),
            url: None,
            hint: None,
        };
        assert_eq!(
            c.plan(&r, &KnownIds::default()).unwrap()[0].url.as_str(),
            "https://api.discogs.com/labels/5"
        );
        let release = FetchRef {
            kind: EntityKind::Release,
            external_id: Some("r5".into()),
            url: None,
            hint: None,
        };
        assert!(c.plan(&release, &KnownIds::default()).unwrap().is_empty());
    }
}
