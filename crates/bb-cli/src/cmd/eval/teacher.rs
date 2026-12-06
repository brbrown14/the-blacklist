//! `eval teacher`: the teacher on a fixed chunk set, live or from a cassette
//! (`docs/07-evaluation-gold-set/harness.md`, "Teacher recorded mode").
//!
//! The set is `eval/<set>/chunks.jsonl`, one object per line:
//!
//! ```json
//! {"chunk_key": "<content_hash>:<seq>", "ref_id": "b-mb-…", "stream": "fresh", "item_id": "…"}
//! ```
//!
//! `ref_id` (or `"target": {"source", "id"}`) names the target entity;
//! `stream` (default `fresh`) and `item_id` (default `<chunk_key>|<ref_id>`)
//! are optional.
//!
//! Every row becomes a `train_label` row of the connected database (an
//! existing row for the same chunk, card and teacher version is put back to
//! `queued`), and the production labelling code (`teacher::label::run`)
//! fills it. The command therefore runs only with the `eval` or `dev`
//! profile.
//!
//! The cassette is a [`TeacherModel`] wrapper. Its key is the one
//! `blacklist_eval.cassette` computes; `response` holds the parsed reply as
//! JSON text, not the raw HTTP body (the body does not pass through the
//! `TeacherModel` trait), and token counts are not known here. When the same
//! request is asked twice in a `record` run (the retry after an invalid
//! reply), the later reply is the one stored.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use anyhow::Context as _;
use async_trait::async_trait;
use bb_analysis::teacher::{self, label, Pass};
use bb_core::config::Profile;
use bb_core::ids::TrainLabelId;
use bb_core::inference::{ChatMessage, TeacherModel, TeacherOptions};
use bb_core::jobs::TeacherLabel;
use bb_core::version::sha256_hex;
use bb_core::Error;
use bb_db::queue::JobCtx;
use bb_db::repo::card::load_card;
use bb_db::repo::eval as eval_repo;
use bb_db::repo::learning::{self, NewTrainLabel};
use serde_json::{json, Value};
use time::OffsetDateTime;
use uuid::Uuid;

use super::reference::{self, ClaimItem, Snapshot};
use super::{
    absolute, canonical_json, emit, eval_root, git_commit, millis, num, read_jsonl, wall_now,
    write_json,
};
use crate::cmd::Ctx;

const SHARD_SUFFIX: &str = ".jsonl.zst";
const CASSETTE_SERVICE: &str = "teacher-cassette";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Replay only; a request that was not recorded is an error.
    Recorded,
    /// Ask the teacher and store every reply.
    Record,
    /// Ask the teacher; the cassette is not touched.
    Live,
}

impl Mode {
    fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "recorded" => Ok(Self::Recorded),
            "record" => Ok(Self::Record),
            "live" => Ok(Self::Live),
            other => anyhow::bail!("--mode must be recorded, record or live, not {other:?}"),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Recorded => "recorded",
            Self::Record => "record",
            Self::Live => "live",
        }
    }
}

// ---------------------------------------------------------------------------
// Cassette
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Store {
    entries: BTreeMap<String, Value>,
    dirty: bool,
}

#[derive(Debug, Default)]
struct State {
    /// By family directory name (`extract@3`).
    stores: BTreeMap<String, Store>,
    calls: u64,
    schema_failures: u64,
    /// Keys asked for in recorded mode that the cassette does not hold.
    misses: BTreeSet<String>,
    /// Entries that could not be read back.
    corrupt: BTreeSet<String>,
}

struct Cassette {
    mode: Mode,
    inner: Arc<dyn TeacherModel>,
    stamp: String,
    model: String,
    /// `eval/cassettes/teacher/<model>`.
    root: PathBuf,
    extract_dir: String,
    verify_dir: String,
    state: Mutex<State>,
}

fn read_store(dir: &Path) -> anyhow::Result<Store> {
    let mut store = Store::default();
    if !dir.is_dir() {
        return Ok(store);
    }
    let mut shards: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(SHARD_SUFFIX))
        {
            shards.push(path);
        }
    }
    shards.sort();
    for shard in shards {
        let packed =
            std::fs::read(&shard).with_context(|| format!("reading {}", shard.display()))?;
        let bytes = zstd::stream::decode_all(packed.as_slice())
            .with_context(|| format!("{}: not zstd", shard.display()))?;
        let text =
            String::from_utf8(bytes).with_context(|| format!("{}: not UTF-8", shard.display()))?;
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let row: Value = serde_json::from_str(line)
                .with_context(|| format!("{}:{}: not valid JSON", shard.display(), i + 1))?;
            let key = row
                .get("key")
                .and_then(Value::as_str)
                .with_context(|| format!("{}:{}: entry without key", shard.display(), i + 1))?
                .to_owned();
            store.entries.insert(key, row);
        }
    }
    Ok(store)
}

fn write_store(dir: &Path, store: &Store) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut shards: BTreeMap<&str, String> = BTreeMap::new();
    for (key, entry) in &store.entries {
        let prefix = key
            .get(..2)
            .with_context(|| format!("cassette key {key:?} is too short"))?;
        let text = shards.entry(prefix).or_default();
        text.push_str(&canonical_json(entry));
        text.push('\n');
    }
    for (prefix, text) in shards {
        let path = dir.join(format!("{prefix}{SHARD_SUFFIX}"));
        let packed = zstd::stream::encode_all(text.as_bytes(), 19)
            .with_context(|| format!("compressing {}", path.display()))?;
        std::fs::write(&path, packed).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

impl Cassette {
    fn open(
        mode: Mode,
        inner: Arc<dyn TeacherModel>,
        cfg: &bb_core::config::Config,
        teacher_version: &str,
    ) -> anyhow::Result<Self> {
        let model = cfg.teacher.model.clone();
        let safe_model: String = model
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "-_.@".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let root = eval_root()
            .join("cassettes")
            .join("teacher")
            .join(safe_model);
        let extract_dir = format!("extract@{}", cfg.teacher.extract.prompt_version);
        let verify_dir = format!("verify@{}", cfg.teacher.verify.prompt_version);
        let mut state = State::default();
        if mode != Mode::Live {
            for family in [&extract_dir, &verify_dir] {
                let dir = root.join(family);
                anyhow::ensure!(
                    mode != Mode::Recorded || dir.is_dir(),
                    "no teacher cassette at {}: record one with `eval teacher --mode record`",
                    dir.display()
                );
                // A record run starts from an empty store: requests the
                // current prompts no longer make must not stay behind.
                let store = if mode == Mode::Recorded {
                    read_store(&dir)?
                } else {
                    Store::default()
                };
                state.stores.insert(family.clone(), store);
            }
        }
        // `<model>@<sha[:12]>`: the part of the teacher version before the
        // prompt families. The same in every mode, so that a replay stamps
        // its labels as the recording did.
        let stamp = teacher_version
            .split('/')
            .next()
            .unwrap_or(teacher_version)
            .to_owned();
        Ok(Self {
            mode,
            inner,
            stamp,
            model,
            root,
            extract_dir,
            verify_dir,
            state: Mutex::new(state),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn family(&self, opts: &TeacherOptions) -> &str {
        if opts.schema_name == Pass::Extract.schema_name() {
            &self.extract_dir
        } else {
            &self.verify_dir
        }
    }

    /// The request as the cassette keys it (`blacklist_eval.cassette.KEY_FIELDS`).
    fn request(&self, messages: &[ChatMessage], schema: &Value, opts: &TeacherOptions) -> Value {
        let messages: Vec<Value> = messages
            .iter()
            .map(|m| json!({"role": m.role, "content": m.content}))
            .collect();
        json!({
            "model": self.model,
            "messages": messages,
            "response_format": {
                "type": "json_schema",
                "json_schema": {"name": opts.schema_name, "strict": true, "schema": schema},
            },
            "temperature": num(opts.temperature),
            "max_tokens": opts.max_tokens,
            "seed": opts.seed,
        })
    }

    fn replay(&self, key: &str, family: &str, schema: &Value) -> bb_core::Result<Value> {
        let entry = self
            .state()
            .stores
            .get(family)
            .and_then(|s| s.entries.get(key))
            .cloned();
        let short = key.get(..12).unwrap_or(key);
        let Some(entry) = entry else {
            self.state().misses.insert(key.to_owned());
            return Err(Error::upstream_fatal(
                CASSETTE_SERVICE,
                format!("no recorded reply for request {short} ({family})"),
            ));
        };
        if let Some(message) = entry.get("error").and_then(Value::as_str) {
            self.state().schema_failures += 1;
            return Err(Error::upstream_fatal("teacher", message));
        }
        let parsed = entry
            .get("response")
            .and_then(Value::as_str)
            .and_then(|s| serde_json::from_str::<Value>(s).ok());
        let Some(value) = parsed else {
            self.state().corrupt.insert(key.to_owned());
            return Err(Error::upstream_fatal(
                CASSETTE_SERVICE,
                format!("the recorded reply for request {short} is not JSON"),
            ));
        };
        if teacher::validate(schema, &value).is_err() {
            self.state().schema_failures += 1;
        }
        Ok(value)
    }

    /// Writes the stores a record run filled. Returns the number of entries.
    fn flush(&self) -> anyhow::Result<usize> {
        let state = self.state();
        let mut written = 0usize;
        for (family, store) in &state.stores {
            if store.dirty {
                let dir = self.root.join(family);
                // Shards of the previous recording go away with it.
                if dir.is_dir() {
                    for entry in std::fs::read_dir(&dir)
                        .with_context(|| format!("reading {}", dir.display()))?
                    {
                        let path = entry?.path();
                        if path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.ends_with(SHARD_SUFFIX))
                        {
                            std::fs::remove_file(&path)
                                .with_context(|| format!("removing {}", path.display()))?;
                        }
                    }
                }
                write_store(&dir, store)?;
                written += store.entries.len();
            }
        }
        Ok(written)
    }
}

#[async_trait]
impl TeacherModel for Cassette {
    fn model_stamp(&self) -> &str {
        &self.stamp
    }

    async fn complete_json(
        &self,
        messages: &[ChatMessage],
        schema: &Value,
        opts: &TeacherOptions,
    ) -> bb_core::Result<Value> {
        let family = self.family(opts).to_owned();
        let request = self.request(messages, schema, opts);
        let key = sha256_hex(canonical_json(&request).as_bytes());
        self.state().calls += 1;
        if self.mode == Mode::Recorded {
            return self.replay(&key, &family, schema);
        }

        let started = Instant::now();
        let result = self.inner.complete_json(messages, schema, opts).await;
        let latency_ms = millis(started);
        let recorded = match &result {
            Ok(value) => {
                if teacher::validate(schema, value).is_err() {
                    self.state().schema_failures += 1;
                }
                Some((value.to_string(), Value::Null))
            }
            Err(e) if !e.is_retryable() => {
                self.state().schema_failures += 1;
                Some((String::new(), json!(e.to_string())))
            }
            // The server is down or busy: the job fails, nothing is recorded.
            Err(_) => None,
        };
        if let (Mode::Record, Some((response, error))) = (self.mode, recorded) {
            let mut entry = json!({
                "key": key,
                "request": request,
                "response": response,
                "prompt_tokens": Value::Null,
                "completion_tokens": Value::Null,
                "latency_ms": latency_ms,
            });
            if !error.is_null() {
                entry["error"] = error;
            }
            let mut state = self.state();
            let store = state.stores.entry(family).or_default();
            store.entries.insert(key, entry);
            store.dirty = true;
        }
        result
    }
}

// ---------------------------------------------------------------------------
// The set
// ---------------------------------------------------------------------------

struct SetRow {
    item_id: String,
    chunk_key: String,
    ref_id: Option<String>,
    stream: &'static str,
    lang: String,
    label_id: TrainLabelId,
}

fn stream_of(row: &Value, where_: &str) -> anyhow::Result<&'static str> {
    match row.get("stream").and_then(Value::as_str).unwrap_or("fresh") {
        "uncertainty" => Ok("uncertainty"),
        "disagreement" => Ok("disagreement"),
        "coverage" => Ok("coverage"),
        "fresh" => Ok("fresh"),
        "random" => Ok("random"),
        other => anyhow::bail!("{where_}: unknown stream {other:?}"),
    }
}

/// `(source, external id)` of the row's target: `target.{source,id}`, else
/// the two parts of `ref_id` (`b-<source>-<external id>`).
fn target_of(row: &Value) -> Option<(String, String)> {
    if let Some(t) = row.get("target") {
        let id = match t.get("id")? {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => return None,
        };
        return Some((t.get("source")?.as_str()?.to_owned(), id));
    }
    let rest = row.get("ref_id")?.as_str()?.strip_prefix("b-")?;
    let (source, id) = rest.split_once('-')?;
    (!source.is_empty() && !id.is_empty()).then(|| (source.to_owned(), id.to_owned()))
}

fn spans_json(spans: impl Iterator<Item = (String, u64, u64)>) -> Value {
    Value::Array(
        spans
            .map(|(tag, start, end)| json!({"tag": tag, "start": start, "end": end}))
            .collect(),
    )
}

fn span_of(v: &Value) -> Option<(u64, u64)> {
    let (s, e) = (v.get("start")?.as_u64()?, v.get("end")?.as_u64()?);
    (e > s).then_some((s, e))
}

/// The rows of `teacher_items.jsonl` for one labelled set row. Clicks come
/// from the snapshot's claim items on the same chunk and band; a teacher
/// claim and a click belong together when their quotes overlap.
fn items_of(row: &SetRow, located: &Value, clicks: &[&ClaimItem]) -> Vec<Value> {
    let holdout = located
        .get("split")
        .and_then(Value::as_str)
        .is_some_and(|s| s != "train");
    let base = |item_id: String, stage: &str| {
        json!({
            "item_id": item_id,
            "stage": stage,
            "lang": row.lang,
            "stream": row.stream,
            "holdout": holdout,
            "chunk_key": row.chunk_key,
            "ref_id": row.ref_id,
            "teacher": Value::Null,
            "student": Value::Null,
            "click": Value::Null,
        })
    };
    let mut out: Vec<Value> = Vec::new();

    // S1: the teacher's chunk label. The snapshot holds no chunk-level click.
    let mut s1 = base(format!("{}:s1", row.item_id), "s1");
    if located.pointer("/s1/use").and_then(Value::as_bool) == Some(true) {
        s1["teacher"] = located.pointer("/s1/label").cloned().unwrap_or(Value::Null);
    }
    out.push(s1);

    // S2: span lists.
    let mut s2 = base(format!("{}:s2", row.item_id), "s2");
    let teacher_spans = located
        .pointer("/s2/spans")
        .and_then(Value::as_array)
        .map(|spans| {
            spans_json(spans.iter().filter_map(|s| {
                let (start, end) = span_of(s)?;
                Some((s.get("label")?.as_str()?.to_owned(), start, end))
            }))
        });
    s2["teacher_spans"] = teacher_spans.unwrap_or(Value::Null);
    s2["click_spans"] = if clicks.is_empty() {
        Value::Null
    } else {
        spans_json(clicks.iter().map(|c| {
            (
                "EVIDENCE".to_owned(),
                c.quote_start as u64,
                c.quote_end as u64,
            )
        }))
    };
    out.push(s2);

    // Claims.
    let empty = Vec::new();
    let claims = located
        .get("claims")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let mut used: BTreeSet<usize> = BTreeSet::new();
    for (i, claim) in claims.iter().enumerate() {
        if claim.get("status").and_then(Value::as_str) != Some("located") {
            continue;
        }
        let quote = claim.get("quote").and_then(span_of);
        let matched = quote.and_then(|(s, e)| {
            clicks
                .iter()
                .enumerate()
                .filter(|(j, _)| !used.contains(j))
                .map(|(j, c)| {
                    (
                        j,
                        (e.min(c.quote_end as u64)).saturating_sub(s.max(c.quote_start as u64)),
                    )
                })
                .filter(|(_, overlap)| *overlap > 0)
                .max_by_key(|(j, overlap)| (*overlap, std::cmp::Reverse(*j)))
                .map(|(j, _)| j)
        });
        if let Some(j) = matched {
            used.insert(j);
        }
        let click = matched.and_then(|j| clicks.get(j).copied());
        let id = |stage: &str| match click {
            Some(c) => format!("{}:{stage}", c.ref_claim_id),
            None => format!("{}:t{i}:{stage}", row.item_id),
        };
        let used_for = |stage: &str| {
            claim
                .pointer(&format!("/use/{stage}"))
                .and_then(Value::as_bool)
                == Some(true)
        };
        let text_at = |pointer: &str| {
            claim
                .pointer(pointer)
                .filter(|v| v.is_string())
                .cloned()
                .unwrap_or(Value::Null)
        };
        let opt = |v: Option<&String>| v.map_or(Value::Null, |s| json!(s));

        let mut s3 = base(id("s3"), "s3");
        let mut s3p = base(id("s3_polarity"), "s3_polarity");
        if used_for("s3") {
            s3["teacher"] = text_at("/s3/claim_type");
            s3p["teacher"] = text_at("/s3/polarity");
        }
        let mut s4 = base(id("s4"), "s4");
        if used_for("s4") {
            s4["teacher"] = text_at("/s4/label");
        }
        // S5 rows carry verdicts on both sides (the reviewer clicks a
        // verdict, and the teacher's verdict is what its S5 label is derived
        // from).
        let mut s5 = base(id("s5"), "s5");
        s5["teacher"] = text_at("/verdict");
        if let Some(c) = click {
            s3["click"] = opt(c.claim_type.as_ref());
            s3p["click"] = opt(c.polarity.as_ref());
            s4["click"] = opt(c.subject.as_ref());
            s5["click"] = opt(c.verdict.as_ref());
        }
        out.extend([s3, s3p, s4, s5]);
    }

    // Clicks the teacher gave no claim for: no teacher label, so they do not
    // count towards teacher precision, but the row shows the gap.
    for (j, c) in clicks.iter().enumerate() {
        if used.contains(&j) {
            continue;
        }
        let pairs = [
            ("s3", &c.claim_type),
            ("s3_polarity", &c.polarity),
            ("s4", &c.subject),
            ("s5", &c.verdict),
        ];
        for (stage, click) in pairs {
            if let Some(click) = click {
                let mut item = base(format!("{}:{stage}", c.ref_claim_id), stage);
                item["click"] = json!(click);
                out.push(item);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The command
// ---------------------------------------------------------------------------

/// `eval teacher`.
#[allow(clippy::too_many_lines)]
pub async fn run(set: &str, mode: &str, reference: Option<&Path>, ctx: &Ctx) -> anyhow::Result<()> {
    let mode = Mode::parse(mode)?;
    let set_path = eval_root().join(set).join("chunks.jsonl");
    anyhow::ensure!(
        set_path.is_file(),
        "the chunk set {} does not exist",
        set_path.display()
    );
    let raw_rows = read_jsonl(&set_path)?;
    anyhow::ensure!(!raw_rows.is_empty(), "{} is empty", set_path.display());
    let snapshot = reference.map(Snapshot::load).transpose()?;

    let env = ctx.env().await?;
    anyhow::ensure!(
        matches!(env.cfg.profile, Profile::Eval | Profile::Dev),
        "eval teacher writes train_label rows; it runs only with the eval or dev profile (BB_PROFILE=eval), not {}",
        env.cfg.profile.as_str()
    );
    anyhow::ensure!(
        mode == Mode::Recorded || !env.cfg.teacher.stub,
        "[teacher] stub = true: --mode {} needs the real teacher server ({})",
        mode.as_str(),
        env.cfg.teacher.base_url
    );
    let teacher_version = teacher::teacher_version(&env.cfg);
    let cassette = Arc::new(Cassette::open(
        mode,
        Arc::clone(&env.teacher),
        &env.cfg,
        &teacher_version,
    )?);
    let as_model: Arc<dyn TeacherModel> = cassette.clone();
    let env = env.with_teacher(as_model);
    let started_at = wall_now();

    // --- Queue the set ----------------------------------------------------------
    let mut rows: Vec<SetRow> = Vec::with_capacity(raw_rows.len());
    {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let mut seen: BTreeSet<(Uuid, Uuid)> = BTreeSet::new();
        let mut seen_ids: BTreeSet<String> = BTreeSet::new();
        for (i, raw) in raw_rows.iter().enumerate() {
            let where_ = format!("{}:{}", set_path.display(), i + 1);
            let chunk_key = raw
                .get("chunk_key")
                .and_then(Value::as_str)
                .with_context(|| format!("{where_}: missing chunk_key"))?
                .to_owned();
            let ref_id = raw.get("ref_id").and_then(Value::as_str).map(str::to_owned);
            let stream = stream_of(raw, &where_)?;
            let (hash, seq) = reference::split_chunk_key(&chunk_key)
                .with_context(|| format!("{where_}: chunk_key is not <content_hash>:<seq>"))?;
            let chunk = eval_repo::chunk_by_key(&mut conn, hash, seq)
                .await?
                .with_context(|| format!("{where_}: chunk {chunk_key} is not in this database (restore the frozen corpus)"))?;

            // The target: through the snapshot's band when there is one (all
            // its external IDs), else through the row itself.
            let band = ref_id.as_deref().and_then(|id| {
                snapshot
                    .as_ref()
                    .and_then(|s| s.bands.iter().find(|b| b.ref_id == id))
            });
            let entity_id = match band {
                Some(band) => reference::resolve_band(&mut conn, band).await?.first().copied(),
                None => match target_of(raw) {
                    Some((source, id)) => reference::resolve_external(&mut conn, &source, &id).await?,
                    None => anyhow::bail!("{where_}: needs ref_id (b-<source>-<external id>) or target.source and target.id"),
                },
            }
            .with_context(|| format!("{where_}: the target entity is not in this database"))?;

            anyhow::ensure!(
                seen.insert((chunk.chunk_id.0, entity_id.0)),
                "{where_}: the chunk and target are listed twice"
            );
            let item_id = raw.get("item_id").and_then(Value::as_str).map_or_else(
                || format!("{chunk_key}|{}", ref_id.as_deref().unwrap_or("-")),
                str::to_owned,
            );
            anyhow::ensure!(
                seen_ids.insert(item_id.clone()),
                "{where_}: item_id {item_id} is used twice"
            );

            let card = load_card(&mut conn, entity_id).await?;
            let now = OffsetDateTime::now_utc();
            let new = NewTrainLabel {
                id: TrainLabelId::new(),
                chunk_id: chunk.chunk_id,
                entity_id,
                card_hash: card.hash,
                teacher_version: teacher_version.clone(),
                stream,
                lang: chunk.lang.clone(),
                sampled_at: now,
            };
            let label_id = if learning::insert_queued(&mut conn, &new).await? {
                new.id
            } else {
                eval_repo::requeue_train_label(
                    &mut conn,
                    chunk.chunk_id,
                    &card.hash,
                    &teacher_version,
                    stream,
                    now,
                )
                .await?
                .with_context(|| {
                    format!("{where_}: the train_label row could neither be inserted nor found")
                })?
            };
            rows.push(SetRow {
                item_id,
                chunk_key,
                ref_id,
                stream,
                lang: chunk.lang,
                label_id,
            });
        }
    }

    // --- Label --------------------------------------------------------------------
    let job = JobCtx::detached("teacher.label", env.pool.clone(), Arc::clone(&env.clock));
    let payload = TeacherLabel {
        v: 1,
        train_label_ids: rows.iter().map(|r| r.label_id).collect(),
    };
    let labelled = label::run(&env, &job, &payload).await;
    // A record run keeps what it got even when the teacher went away midway.
    let recorded_entries = if mode == Mode::Record {
        cassette.flush()?
    } else {
        0
    };
    let report = labelled.context("teacher labelling")?;

    // --- Output -------------------------------------------------------------------
    let run_id = Uuid::now_v7().to_string();
    let dir = eval_root().join("runs").join(&run_id);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    rows.sort_by(|a, b| a.item_id.cmp(&b.item_id));

    let mut labels_text = String::new();
    let mut items: Vec<Value> = Vec::new();
    let mut statuses: BTreeMap<String, u64> = BTreeMap::new();
    {
        let mut conn = bb_db::acquire(&env.pool).await?;
        for row in &rows {
            let (status, payload, located) = eval_repo::train_label_result(&mut conn, row.label_id)
                .await?
                .with_context(|| format!("train_label {} is gone", row.label_id))?;
            anyhow::ensure!(
                status != "queued",
                "train_label {} ({}) was not labelled",
                row.label_id,
                row.item_id
            );
            *statuses.entry(status.clone()).or_default() += 1;
            // No row IDs and no times: the file is compared by hash.
            let line = json!({
                "item_id": row.item_id,
                "chunk_key": row.chunk_key,
                "ref_id": row.ref_id,
                "stream": row.stream,
                "status": status,
                "payload": payload,
                "located": located,
            });
            labels_text.push_str(&canonical_json(&line));
            labels_text.push('\n');

            if let Some(located) = located.as_ref().filter(|l| l.get("claims").is_some()) {
                let clicks: Vec<&ClaimItem> = match (&snapshot, &row.ref_id) {
                    (Some(s), Some(ref_id)) => s
                        .claims_of(ref_id)
                        .filter(|c| c.chunk_key == row.chunk_key)
                        .collect(),
                    _ => Vec::new(),
                };
                items.extend(items_of(row, located, &clicks));
            }
        }
    }
    let labels_path = dir.join("teacher_labels.jsonl");
    std::fs::write(&labels_path, &labels_text)
        .with_context(|| format!("writing {}", labels_path.display()))?;
    super::write_jsonl(&dir.join("teacher_items.jsonl"), &items)?;

    let (calls, schema_failures, misses, corrupt) = {
        let state = cassette.state();
        (
            state.calls,
            state.schema_failures,
            state.misses.len(),
            state.corrupt.len(),
        )
    };
    let info = json!({
        "run_id": run_id,
        "set": set,
        "mode": mode.as_str(),
        "teacher_version": teacher_version,
        "calls": calls,
        "misses": misses,
        "schema_failures": schema_failures,
        "corrupt_entries": corrupt,
        "rows": rows.len(),
        "statuses": statuses,
        "skipped_rows": report.skipped,
        "recorded_entries": recorded_entries,
        "clicks_from": snapshot.as_ref().map(|s| s.name.clone()),
        "labels_sha256": sha256_hex(labels_text.as_bytes()),
        "started_at": started_at,
        "finished_at": wall_now(),
        "git_commit": git_commit(),
    });
    write_json(&dir.join("teacher.json"), &info)?;
    emit(&json!({
        "run_dir": absolute(&dir),
        "teacher_version": teacher_version,
        "calls": calls,
        "misses": misses,
        "schema_failures": schema_failures,
    }))?;
    anyhow::ensure!(
        corrupt == 0,
        "{corrupt} cassette entr(ies) could not be read back; see teacher.json"
    );
    Ok(())
}
