//! Last.fm (`sources/lastfm.md`): crowd tags. A weak, entity-level signal
//! only (G-16): tags never become claims. Needs `secrets.lastfm_key`; the
//! transport adds the key, so it never appears in a stored URL.
//!
//! An artist is looked up by MBID when one is known, otherwise by name —
//! but only when the name belongs to one stored entity, since a lookup by a
//! shared name would attach one band's tags to another.

use bb_core::enums::EntityKind;
use bb_core::text::TextBlock;
use bb_core::Result;
use serde_json::Value;

use crate::connector::{
    ApiEndpoint, Backfill, Connector, ExtRef, FetchRef, FetchRequest, KnownIds, ParseError,
    ParsedRecords, RawDoc, TextOutput, WeakSignal,
};
use crate::sources::musicbrainz::is_mbid;
use crate::sources::{arr_at, drift, str_at, url_with};

const SURFACE: &[ApiEndpoint] = &[ApiEndpoint::api("ws.audioscrobbler.com", "/2.0/")];
const API: &str = "https://ws.audioscrobbler.com/2.0/";
/// Tags shown in the stored field.
const MAX_TAGS: usize = 25;
/// Tags below this weight (0–100) are noise.
const MIN_COUNT: i64 = 5;
/// Tags that are a weak signal, with the `weak_label.signal` they map to.
const SIGNAL_TAGS: &[(&str, &str)] = &[
    ("nsbm", "tag_nsbm"),
    ("national socialist black metal", "tag_nsbm"),
    ("rac", "tag_rac"),
    ("rock against communism", "tag_rac"),
    ("white power", "tag_white_power"),
    ("neo-nazi", "tag_nazi"),
    ("nazi", "tag_nazi"),
    ("rechtsrock", "tag_rechtsrock"),
    ("antifascist", "tag_antifascist"),
    ("rabm", "tag_antifascist"),
];

/// The Last.fm connector.
#[derive(Debug, Clone, Copy, Default)]
pub struct LastFm;

/// `(name, count)` of the tags in a `artist.gettoptags` response.
#[must_use]
pub fn top_tags(value: &Value) -> Vec<(String, i64)> {
    let Some(top) = value.get("toptags") else {
        return Vec::new();
    };
    arr_at(top, "tag")
        .iter()
        .filter_map(|t| {
            // `count` is a number in some responses and a string in others.
            let count = t.get("count").and_then(|c| {
                c.as_i64()
                    .or_else(|| c.as_str().and_then(|s| s.parse().ok()))
            })?;
            Some((str_at(t, &["name"])?.to_lowercase(), count))
        })
        .filter(|(_, count)| *count >= MIN_COUNT)
        .collect()
}

impl Connector for LastFm {
    fn name(&self) -> &'static str {
        "lastfm"
    }

    fn api_surface(&self) -> &'static [ApiEndpoint] {
        SURFACE
    }

    fn applies_to(&self, kind: EntityKind) -> bool {
        kind == EntityKind::Band
    }

    fn backfill(&self) -> Backfill {
        Backfill::AnyEntity
    }

    fn primary_domain(&self) -> Option<&'static str> {
        Some("audioscrobbler.com")
    }

    fn interval_multiplier(&self, _tier: Option<i16>) -> Option<f64> {
        Some(4.0)
    }

    fn required_secret(&self) -> Option<&'static str> {
        Some("lastfm_key")
    }

    fn plan(&self, r: &FetchRef, known: &KnownIds) -> Result<Vec<FetchRequest>> {
        let base = [
            ("method", "artist.gettoptags"),
            ("format", "json"),
            ("autocorrect", "0"),
        ];
        let mbid = r
            .external_id
            .as_deref()
            .filter(|i| is_mbid(i))
            .or_else(|| known.first("mb").filter(|i| is_mbid(i)));
        let lookup: Option<(&str, &str)> = match mbid {
            Some(id) => Some(("mbid", id)),
            None => match known.first("lastfm").or(known.name.as_deref()) {
                Some(name) if known.first("lastfm").is_some() || !known.name_shared => {
                    Some(("artist", name))
                }
                _ => None,
            },
        };
        let Some(pair) = lookup else {
            return Ok(Vec::new());
        };
        let mut params: Vec<(&str, &str)> = base.to_vec();
        params.push(pair);
        Ok(vec![
            FetchRequest::json(url_with(API, &params)?).tag("toptags")
        ])
    }

    fn parse(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        let value = doc.json()?;
        let mut out = ParsedRecords::default();
        if let Some(code) = value.get("error").and_then(Value::as_i64) {
            // 6 = artist not found: a valid, empty answer.
            return if code == 6 {
                Ok(out)
            } else {
                Err(ParseError::Malformed(format!("last.fm error {code}")))
            };
        }
        if value.get("toptags").is_none() {
            return Err(drift("response without `toptags`"));
        }
        let tags = top_tags(&value);
        if tags.is_empty() {
            return Ok(out);
        }
        // The slug Last.fm uses for the artist is its identifier there.
        if let Some(artist) = str_at(&value, &["toptags", "@attr", "artist"]) {
            out.self_ids.push(ExtRef::new("lastfm", artist));
        }
        let listed: Vec<String> = tags
            .iter()
            .take(MAX_TAGS)
            .map(|(name, count)| format!("{name} ({count})"))
            .collect();
        out.text = TextOutput::Blocks(vec![TextBlock::field(
            "Last.fm user tags",
            &listed.join(", "),
        )]);
        for (name, count) in &tags {
            if let Some((_, signal)) = SIGNAL_TAGS.iter().find(|(tag, _)| tag == name) {
                let value = (*count as f32 / 100.0).clamp(0.0, 1.0);
                // Two spellings can map to one signal; keep the stronger.
                match out.weak.iter_mut().find(|w| w.signal == *signal) {
                    Some(existing) => existing.value = existing.value.max(value),
                    None => out.weak.push(WeakSignal {
                        subject: None,
                        source: "lastfm".to_owned(),
                        signal: (*signal).to_owned(),
                        value,
                    }),
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::generic_html::test_doc;

    fn parse(body: &str) -> std::result::Result<ParsedRecords, ParseError> {
        LastFm.parse(&test_doc(
            "https://ws.audioscrobbler.com/2.0/?method=artist.gettoptags",
            "application/json",
            body.as_bytes(),
            Some("toptags"),
        ))
    }

    #[test]
    fn tags_and_signals() {
        let recs = parse(r#"{"toptags":{"tag":[{"name":"Black Metal","count":100},{"name":"NSBM","count":"40"},{"name":"national socialist black metal","count":12},{"name":"seen live","count":2}],"@attr":{"artist":"Example"}}}"#).unwrap();
        assert_eq!(recs.self_ids, vec![ExtRef::new("lastfm", "Example")]);
        assert_eq!(recs.weak.len(), 1);
        assert_eq!(recs.weak[0].signal, "tag_nsbm");
        assert!((recs.weak[0].value - 0.4).abs() < 1e-6);
        let TextOutput::Blocks(blocks) = &recs.text else {
            panic!("expected blocks");
        };
        assert_eq!(
            blocks[0].text,
            "Last.fm user tags: black metal (100), nsbm (40), national socialist black metal (12)"
        );
    }

    #[test]
    fn errors() {
        assert!(
            parse(r#"{"error":6,"message":"The artist you supplied could not be found"}"#)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            parse(r#"{"error":29,"message":"Rate limit exceeded"}"#),
            Err(ParseError::Malformed(_))
        ));
        assert!(matches!(parse("{}"), Err(ParseError::Drift(_))));
    }

    #[test]
    fn plan_prefers_mbid_and_refuses_shared_names() {
        let bare = FetchRef {
            kind: EntityKind::Band,
            external_id: None,
            url: None,
            hint: None,
        };
        let mut known = KnownIds {
            name: Some("Example".into()),
            ..KnownIds::default()
        };
        let by_name = LastFm.plan(&bare, &known).unwrap();
        assert!(by_name[0].url.as_str().ends_with("&artist=Example"));
        known.name_shared = true;
        assert!(LastFm.plan(&bare, &known).unwrap().is_empty());
        known.ids.insert(
            "mb".into(),
            vec!["0383dadf-2a4e-4d10-a46a-e9e041da8eb3".into()],
        );
        let by_id = LastFm.plan(&bare, &known).unwrap();
        assert!(by_id[0]
            .url
            .as_str()
            .contains("mbid=0383dadf-2a4e-4d10-a46a-e9e041da8eb3"));
    }
}
