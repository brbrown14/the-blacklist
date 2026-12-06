//! Reading a reference snapshot (`bands.jsonl`, `claims.jsonl`,
//! `er_pairs.jsonl`, `splits.json`, `manifest.json`;
//! `docs/07-evaluation-gold-set/gold-set-spec.md`). Validation belongs to
//! `blacklist_eval validate`; this reader only takes what the commands need
//! and refuses rows it cannot use.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use bb_core::ids::EntityId;
use bb_db::repo::entity;
use bb_db::Conn;
use serde_json::Value;

use super::{eval_root, read_json, read_jsonl, read_jsonl_optional};

/// External-ID sources in the order of preference `ref_id` is derived in.
pub const ID_SOURCES: [&str; 4] = ["mb", "ma", "discogs", "wikidata"];

/// One band-level reference item.
#[derive(Debug, Clone)]
#[allow(dead_code)] // every field of the file format is kept
pub struct Band {
    /// Stable reference ID (`b-<source>-<external id>`).
    pub ref_id: String,
    /// External IDs, preferred source first.
    pub ids: Vec<(String, String)>,
    /// Band name.
    pub name: String,
    /// Country code.
    pub country: Option<String>,
    /// First active year.
    pub begin_year: Option<i64>,
    /// Reviewed tier.
    pub tier: Option<i64>,
    /// `train`, `val` or `test`.
    pub split: Option<String>,
    /// The latest click for the band (`superseded_by` is null).
    pub live: bool,
    /// Excluded from gated metrics until the owner settles it.
    pub inconsistent: bool,
}

/// One claim-level reference item, as far as the commands need it.
#[derive(Debug, Clone)]
pub struct ClaimItem {
    /// Item ID.
    pub ref_claim_id: String,
    /// The band it belongs to.
    pub ref_id: String,
    /// `<content_hash>:<seq>`.
    pub chunk_key: String,
    /// Quote start (byte offset into the chunk text).
    pub quote_start: usize,
    /// Quote end (exclusive).
    pub quote_end: usize,
    /// The quote, when the snapshot carries it.
    pub quote: Option<String>,
    /// Claim type.
    pub claim_type: Option<String>,
    /// Polarity.
    pub polarity: Option<String>,
    /// `yes`, `no` or `cannot_tell`.
    pub subject: Option<String>,
    /// Reviewed verdict.
    pub verdict: Option<String>,
    /// Chunk language.
    pub lang: Option<String>,
    /// The latest click for the item.
    pub live: bool,
}

/// One entity-resolution pair.
#[derive(Debug, Clone)]
#[allow(clippy::struct_field_names)] // field names follow the file format
pub struct Pair {
    /// Pair ID.
    pub pair_id: String,
    /// `(source, external id)` of the first entity.
    pub a: (String, String),
    /// `(source, external id)` of the second entity.
    pub b: (String, String),
}

/// A loaded snapshot.
#[derive(Debug, Clone)]
#[allow(dead_code)] // `dir` is for the commands that are not written yet
pub struct Snapshot {
    /// Its directory.
    pub dir: PathBuf,
    /// Its name (`r<date>`).
    pub name: String,
    /// Band items, in file order.
    pub bands: Vec<Band>,
    /// Claim items, in file order.
    pub claims: Vec<ClaimItem>,
    /// Pairs, in file order.
    pub pairs: Vec<Pair>,
    /// `splits.json`.
    pub splits: Value,
    /// `manifest.json` (an empty object when absent).
    pub manifest: Value,
}

fn text(row: &Value, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn offset(row: &Value, key: &str) -> Option<usize> {
    row.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
}

fn external(row: &Value, key: &str) -> Option<(String, String)> {
    let side = row.get(key)?;
    let id = match side.get("id")? {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    Some((side.get("source")?.as_str()?.to_owned(), id))
}

fn parse_band(
    row: &Value,
    where_: &str,
    group_split: &BTreeMap<String, String>,
) -> anyhow::Result<Band> {
    let ref_id = text(row, "ref_id").with_context(|| format!("{where_}: missing ref_id"))?;
    let mut ids: Vec<(String, String)> = Vec::new();
    if let Some(map) = row.get("ids").and_then(Value::as_object) {
        let as_text = |v: &Value| match v {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        for source in ID_SOURCES {
            if let Some(id) = map.get(source).and_then(as_text) {
                ids.push((source.to_owned(), id));
            }
        }
        for (source, v) in map {
            if !ID_SOURCES.contains(&source.as_str()) {
                if let Some(id) = as_text(v) {
                    ids.push((source.clone(), id));
                }
            }
        }
    }
    anyhow::ensure!(
        !ids.is_empty(),
        "{where_}: band {ref_id} has no external ID"
    );
    let split = text(row, "split")
        .or_else(|| text(row, "group").and_then(|g| group_split.get(&g).cloned()));
    Ok(Band {
        ref_id,
        ids,
        name: text(row, "name").unwrap_or_default(),
        country: text(row, "country"),
        begin_year: row.get("begin_year").and_then(Value::as_i64),
        tier: row
            .get("tier")
            .and_then(Value::as_i64)
            .filter(|t| (0..=4).contains(t)),
        split,
        live: row.get("superseded_by").is_none_or(Value::is_null),
        inconsistent: row
            .get("inconsistent")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn parse_claim(row: &Value, where_: &str) -> anyhow::Result<ClaimItem> {
    let ref_claim_id =
        text(row, "ref_claim_id").with_context(|| format!("{where_}: missing ref_claim_id"))?;
    let ref_id = text(row, "ref_id").with_context(|| format!("{where_}: missing ref_id"))?;
    let chunk_key =
        text(row, "chunk_key").with_context(|| format!("{where_}: missing chunk_key"))?;
    let (Some(quote_start), Some(quote_end)) =
        (offset(row, "quote_start"), offset(row, "quote_end"))
    else {
        anyhow::bail!("{where_}: missing quote offsets");
    };
    anyhow::ensure!(quote_end > quote_start, "{where_}: invalid quote offsets");
    Ok(ClaimItem {
        ref_claim_id,
        ref_id,
        chunk_key,
        quote_start,
        quote_end,
        quote: text(row, "quote"),
        claim_type: text(row, "claim_type"),
        polarity: text(row, "polarity"),
        subject: text(row, "subject"),
        verdict: text(row, "verdict"),
        lang: text(row, "lang"),
        live: row.get("superseded_by").is_none_or(Value::is_null),
    })
}

/// Splits `<content_hash>:<seq>`.
pub fn split_chunk_key(chunk_key: &str) -> Option<(&str, i32)> {
    let (hash, seq) = chunk_key.rsplit_once(':')?;
    Some((hash, seq.parse().ok()?))
}

impl Snapshot {
    /// Loads a snapshot from a directory, or from `eval/reference/<name>`.
    pub fn load(reference: &Path) -> anyhow::Result<Self> {
        let dir = if reference.is_dir() {
            reference.to_path_buf()
        } else {
            eval_root().join("reference").join(reference)
        };
        anyhow::ensure!(
            dir.is_dir(),
            "reference snapshot not found: {} (also tried {})",
            reference.display(),
            dir.display()
        );
        let manifest = if dir.join("manifest.json").is_file() {
            read_json(&dir.join("manifest.json"))?
        } else {
            Value::Object(serde_json::Map::new())
        };
        let splits = read_json(&dir.join("splits.json"))?;
        let mut group_split: BTreeMap<String, String> = BTreeMap::new();
        if let Some(groups) = splits.get("groups").and_then(Value::as_object) {
            for (id, group) in groups {
                if let Some(split) = group.get("split").and_then(Value::as_str) {
                    group_split.insert(id.clone(), split.to_owned());
                }
            }
        }
        let bands_path = dir.join("bands.jsonl");
        let mut bands = Vec::new();
        for (i, row) in read_jsonl(&bands_path)?.iter().enumerate() {
            bands.push(parse_band(
                row,
                &format!("{}:{}", bands_path.display(), i + 1),
                &group_split,
            )?);
        }
        let claims_path = dir.join("claims.jsonl");
        let mut claims = Vec::new();
        for (i, row) in read_jsonl_optional(&claims_path)?.iter().enumerate() {
            claims.push(parse_claim(
                row,
                &format!("{}:{}", claims_path.display(), i + 1),
            )?);
        }
        let pairs_path = dir.join("er_pairs.jsonl");
        let mut pairs = Vec::new();
        for (i, row) in read_jsonl_optional(&pairs_path)?.iter().enumerate() {
            let where_ = format!("{}:{}", pairs_path.display(), i + 1);
            let pair_id =
                text(row, "pair_id").with_context(|| format!("{where_}: missing pair_id"))?;
            let (Some(a), Some(b)) = (external(row, "a"), external(row, "b")) else {
                anyhow::bail!("{where_}: a and b need source and id");
            };
            pairs.push(Pair { pair_id, a, b });
        }
        let name = text(&manifest, "snapshot")
            .or_else(|| text(&splits, "snapshot"))
            .or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "unknown".to_owned());
        Ok(Self {
            dir,
            name,
            bands,
            claims,
            pairs,
            splits,
            manifest,
        })
    }

    /// The gated bands (live, not inconsistent) a run on `split` covers, in
    /// `ref_id` order. `split` is `train`, `val`, `test`, `ci`, `all` or a
    /// comma-separated list of the first three.
    pub fn bands_for(&self, split: &str) -> anyhow::Result<Vec<&Band>> {
        let gated = self.bands.iter().filter(|b| b.live && !b.inconsistent);
        let mut out: Vec<&Band> = match split {
            "all" => gated.collect(),
            "ci" => {
                let ci: BTreeSet<&str> = self
                    .splits
                    .get("ci")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                gated.filter(|b| ci.contains(b.ref_id.as_str())).collect()
            }
            other => {
                let wanted: BTreeSet<&str> = other
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                for s in &wanted {
                    anyhow::ensure!(matches!(*s, "train" | "val" | "test"), "unknown split: {s}");
                }
                anyhow::ensure!(!wanted.is_empty(), "no split given");
                gated
                    .filter(|b| b.split.as_deref().is_some_and(|s| wanted.contains(s)))
                    .collect()
            }
        };
        out.sort_by(|a, b| a.ref_id.cmp(&b.ref_id));
        out.dedup_by(|a, b| a.ref_id == b.ref_id);
        Ok(out)
    }

    /// `(T3/T4 bands, other bands)` of the test split, gated bands only.
    pub fn test_counts(&self) -> (i64, i64) {
        let mut serious = 0i64;
        let mut other = 0i64;
        for b in self
            .bands
            .iter()
            .filter(|b| b.live && !b.inconsistent && b.split.as_deref() == Some("test"))
        {
            match b.tier {
                Some(3 | 4) => serious += 1,
                Some(_) => other += 1,
                None => {}
            }
        }
        (serious, other)
    }

    /// The live claim items of one band.
    pub fn claims_of<'a>(&'a self, ref_id: &'a str) -> impl Iterator<Item = &'a ClaimItem> + 'a {
        self.claims
            .iter()
            .filter(move |c| c.live && c.ref_id == ref_id)
    }

    /// The seed recorded in `splits.json`.
    pub fn seed(&self) -> Option<i64> {
        self.splits.get("seed").and_then(Value::as_i64)
    }
}

/// The entity an external ID belongs to (the survivor of merges).
pub async fn resolve_external(
    conn: &mut Conn,
    source: &str,
    id: &str,
) -> anyhow::Result<Option<EntityId>> {
    Ok(entity::find_by_external_id(conn, source, id).await?)
}

/// Resolves a band through its external IDs, preferred source first.
/// Returns every distinct entity found, in that order; more than one means
/// the IDs disagree.
pub async fn resolve_band(conn: &mut Conn, band: &Band) -> anyhow::Result<Vec<EntityId>> {
    let mut found: Vec<EntityId> = Vec::new();
    for (source, id) in &band.ids {
        if let Some(entity) = resolve_external(conn, source, id).await? {
            if !found.contains(&entity) {
                found.push(entity);
            }
        }
    }
    Ok(found)
}
