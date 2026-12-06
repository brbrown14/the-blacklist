//! Process-wide caches of the pipeline: the alias gazetteer, the lexicon
//! matcher, the token counter, the language detector and the per-domain
//! boilerplate hashes.
//!
//! The gazetteer is hot-reloaded without restarts. Every process keeps its
//! own copy; `kv_state['pipeline.gazetteer_generation']` is the shared
//! signal: `maint.alias_automaton` bumps it and every process rebuilds when
//! it next looks (at most `pipeline.mention.delta_interval_secs` later).
//! Between full builds, aliases with a higher ID than the newest alias of
//! the build are matched by a small delta automaton.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use arc_swap::ArcSwapOption;
use bb_core::config::{Config, EmbedFilter};
use bb_core::{Error, Result};
use bb_db::queue::JobCtx;
use bb_db::repo::chunk::{self as chunk_repo, GazetteerRow};
use bb_db::repo::{lexicon as lexicon_repo, settings};
use bb_db::Env;
use uuid::Uuid;

use crate::data;
use crate::langdetect::LangDetector;
use crate::mention::{compute_ambiguity, Automaton, Gazetteer, LexiconMatcher};
use crate::tokens::{self, TokenCounter};

/// `kv_state` key of the gazetteer generation counter.
pub const KV_GAZETTEER_GENERATION: &str = "pipeline.gazetteer_generation";

/// Rows read per page of the gazetteer build.
const GAZETTEER_PAGE: i64 = 20_000;

/// A delta larger than this triggers a full rebuild instead.
const MAX_DELTA_ROWS: usize = 200_000;

/// How long the lexicon matcher is used before its version is re-checked.
const LEXICON_CHECK: Duration = Duration::from_secs(60);

/// How long the boilerplate sets and the chunk-count estimate are cached.
const SLOW_CACHE: Duration = Duration::from_secs(600);

/// Per-domain boilerplate block hashes.
pub type Boilerplate = HashMap<String, HashSet<Vec<u8>>>;

/// The caches. One per process.
pub struct PipelineState {
    gazetteer: ArcSwapOption<Gazetteer>,
    build_lock: tokio::sync::Mutex<()>,
    lexicon: Mutex<Option<(Instant, Arc<LexiconMatcher>)>>,
    tokens: OnceLock<Arc<dyn TokenCounter>>,
    lang: OnceLock<LangDetector>,
    boilerplate: Mutex<Option<(Instant, Arc<Boilerplate>)>>,
    chunk_count: Mutex<Option<(Instant, i64)>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// The process-wide state.
pub fn state() -> &'static PipelineState {
    static STATE: OnceLock<PipelineState> = OnceLock::new();
    STATE.get_or_init(|| PipelineState {
        gazetteer: ArcSwapOption::const_empty(),
        build_lock: tokio::sync::Mutex::new(()),
        lexicon: Mutex::new(None),
        tokens: OnceLock::new(),
        lang: OnceLock::new(),
        boilerplate: Mutex::new(None),
        chunk_count: Mutex::new(None),
    })
}

async fn blocking<T, F>(f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::internal(format!("blocking task failed: {e}")))?
}

/// Runs CPU-bound work off the async threads.
pub async fn cpu<T, F>(f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    blocking(f).await
}

// ---------------------------------------------------------------------------
// Gazetteer
// ---------------------------------------------------------------------------

async fn generation(env: &Env) -> Result<i64> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    Ok(settings::get_state(&mut conn, KV_GAZETTEER_GENERATION)
        .await?
        .and_then(|v| v.as_i64())
        .unwrap_or(0))
}

/// Bumps the shared generation counter, so that every process rebuilds its
/// gazetteer. Returns the new value.
pub async fn bump_generation(env: &Env) -> Result<i64> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let next = settings::get_state(&mut conn, KV_GAZETTEER_GENERATION)
        .await?
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        + 1;
    settings::set_state(&mut conn, KV_GAZETTEER_GENERATION, &serde_json::json!(next)).await?;
    Ok(next)
}

async fn read_rows(env: &Env, mut after: Uuid, cap: usize) -> Result<Vec<GazetteerRow>> {
    let mut rows: Vec<GazetteerRow> = Vec::new();
    let mut conn = bb_db::acquire(&env.pool).await?;
    loop {
        let page = chunk_repo::gazetteer_page(&mut conn, after, GAZETTEER_PAGE).await?;
        let Some(last) = page.last() else { break };
        after = last.id;
        let short = (page.len() as i64) < GAZETTEER_PAGE;
        rows.extend(page);
        if short || rows.len() > cap {
            break;
        }
    }
    Ok(rows)
}

/// What a full build did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct BuildReport {
    /// Alias rows read.
    pub aliases: usize,
    /// Distinct patterns in the automaton.
    pub patterns: usize,
    /// Aliases flagged ambiguous.
    pub ambiguous: usize,
    /// `entity_alias.ambiguous` values changed.
    pub flags_changed: u64,
    /// Heap bytes of the automaton.
    pub memory_bytes: usize,
    /// Build time in milliseconds.
    pub build_ms: u64,
}

async fn build_full(env: &Env) -> Result<(Arc<Gazetteer>, BuildReport)> {
    let started = Instant::now();
    let generation = generation(env).await?;
    let rows = read_rows(env, Uuid::nil(), usize::MAX).await?;
    let max_alias_id = rows.last().map_or(Uuid::nil(), |r| r.id);
    let aliases = rows.len();

    let (automaton, set_true, set_false, ambiguous) = blocking(move || {
        let ambiguous = compute_ambiguity(&rows, data::common_words());
        let automaton = Automaton::build(&rows, &ambiguous)?;
        let set_true: Vec<Uuid> = rows
            .iter()
            .filter(|r| !r.ambiguous && ambiguous.contains(&r.id))
            .map(|r| r.id)
            .collect();
        let set_false: Vec<Uuid> = rows
            .iter()
            .filter(|r| r.ambiguous && !ambiguous.contains(&r.id))
            .map(|r| r.id)
            .collect();
        Ok((automaton, set_true, set_false, ambiguous.len()))
    })
    .await?;

    let mut flags_changed = 0u64;
    {
        let mut conn = bb_db::acquire(&env.pool).await?;
        for batch in set_true.chunks(5000) {
            flags_changed += chunk_repo::set_aliases_ambiguous(&mut conn, batch, true).await?;
        }
        for batch in set_false.chunks(5000) {
            flags_changed += chunk_repo::set_aliases_ambiguous(&mut conn, batch, false).await?;
        }
    }
    let report = BuildReport {
        aliases,
        patterns: automaton.len(),
        ambiguous,
        flags_changed,
        memory_bytes: automaton.memory_usage(),
        build_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    };
    metrics::gauge!("bb_pipeline_automaton_patterns").set(report.patterns as f64);
    metrics::gauge!("bb_pipeline_automaton_bytes").set(report.memory_bytes as f64);
    metrics::histogram!("bb_pipeline_automaton_build_seconds")
        .record(started.elapsed().as_secs_f64());
    tracing::info!(
        aliases,
        patterns = report.patterns,
        ambiguous,
        build_ms = report.build_ms,
        "alias automaton built"
    );
    let now = Instant::now();
    let gaz = Gazetteer {
        full: Arc::new(automaton),
        delta: None,
        delta_rows: Vec::new(),
        max_alias_id,
        generation,
        built: now,
        delta_checked: now,
    };
    Ok((Arc::new(gaz), report))
}

/// Rebuilds the gazetteer of this process from scratch.
pub async fn rebuild_gazetteer(env: &Env) -> Result<BuildReport> {
    let st = state();
    let _guard = st.build_lock.lock().await;
    let (gaz, report) = build_full(env).await?;
    st.gazetteer.store(Some(gaz));
    Ok(report)
}

/// Adds the aliases created since the last look to the delta automaton.
/// Returns `None` when a full rebuild is needed instead.
async fn refresh_delta(env: &Env, current: &Arc<Gazetteer>) -> Result<Option<Arc<Gazetteer>>> {
    let new_rows = read_rows(env, current.max_alias_id, MAX_DELTA_ROWS).await?;
    if current.delta_rows.len() + new_rows.len() > MAX_DELTA_ROWS {
        return Ok(None);
    }
    let now = Instant::now();
    if new_rows.is_empty() {
        return Ok(Some(Arc::new(Gazetteer {
            full: Arc::clone(&current.full),
            delta: current.delta.clone(),
            delta_rows: current.delta_rows.clone(),
            max_alias_id: current.max_alias_id,
            generation: current.generation,
            built: current.built,
            delta_checked: now,
        })));
    }
    let max_alias_id = new_rows.last().map_or(current.max_alias_id, |r| r.id);
    let mut rows = current.delta_rows.clone();
    rows.extend(new_rows);
    let full = Arc::clone(&current.full);
    let (generation, built) = (current.generation, current.built);
    let gaz = blocking(move || {
        let delta = rebuild_delta(&full, &rows)?;
        Ok(Gazetteer {
            full,
            delta,
            delta_rows: rows,
            max_alias_id,
            generation,
            built,
            delta_checked: now,
        })
    })
    .await?;
    metrics::gauge!("bb_pipeline_automaton_delta_patterns")
        .set(gaz.delta.as_ref().map_or(0, |d| d.len()) as f64);
    Ok(Some(Arc::new(gaz)))
}

/// Builds the delta automaton. A new alias is ambiguous by the single-row
/// rules, by its stored flag, or when the full automaton already knows its
/// matching form for another entity.
fn rebuild_delta(full: &Automaton, rows: &[GazetteerRow]) -> Result<Option<Arc<Automaton>>> {
    if rows.is_empty() {
        return Ok(None);
    }
    let mut ambiguous = compute_ambiguity(rows, data::common_words());
    for r in rows {
        if r.ambiguous || full.owners(&r.alias_norm).iter().any(|e| *e != r.entity_id) {
            ambiguous.insert(r.id);
        }
    }
    Automaton::build(rows, &ambiguous).map(|a| Some(Arc::new(a)))
}

/// The current gazetteer, building or refreshing it when due.
pub async fn gazetteer(env: &Env) -> Result<Arc<Gazetteer>> {
    let st = state();
    let delta_interval = Duration::from_secs(env.cfg.pipeline.mention.delta_interval_secs.max(1));
    let rebuild_interval =
        Duration::from_secs(env.cfg.pipeline.mention.rebuild_interval_secs.max(60));
    if let Some(g) = st.gazetteer.load_full() {
        if g.delta_checked.elapsed() < delta_interval {
            return Ok(g);
        }
    }
    let _guard = st.build_lock.lock().await;
    // Another task may have refreshed it while this one waited.
    let current = st.gazetteer.load_full();
    if let Some(g) = &current {
        if g.delta_checked.elapsed() < delta_interval {
            return Ok(Arc::clone(g));
        }
        let shared = generation(env).await?;
        if shared == g.generation && g.built.elapsed() < rebuild_interval {
            if let Some(next) = refresh_delta(env, g).await? {
                st.gazetteer.store(Some(Arc::clone(&next)));
                return Ok(next);
            }
        }
    }
    let (gaz, _) = build_full(env).await?;
    st.gazetteer.store(Some(Arc::clone(&gaz)));
    Ok(gaz)
}

/// Lease length of the queue a job runs on.
#[must_use]
pub fn lease_for(cfg: &Config, queue: &str) -> Duration {
    Duration::from_secs(
        cfg.queue
            .settings(queue)
            .map_or(300, |s| s.lease_secs)
            .max(30),
    )
}

/// Extends the lease of a running job. Failures are logged, not returned:
/// losing a heartbeat only risks a duplicate run, which handlers tolerate.
pub async fn heartbeat(env: &Env, ctx: &JobCtx) {
    let lease = lease_for(&env.cfg, &ctx.queue);
    match bb_db::acquire(&ctx.pool).await {
        Ok(mut conn) => {
            if let Err(e) = bb_db::queue::heartbeat(&mut conn, ctx.job_id, &ctx.worker, lease).await
            {
                tracing::warn!(error = %e, job = %ctx.job_id, "heartbeat failed");
            }
        }
        Err(e) => tracing::warn!(error = %e, job = %ctx.job_id, "heartbeat: no connection"),
    }
}

/// [`gazetteer`] for a job: a first build can take minutes, so the job's
/// lease is extended while it waits.
pub async fn gazetteer_for_job(env: &Env, ctx: &JobCtx) -> Result<Arc<Gazetteer>> {
    if let Some(g) = state().gazetteer.load_full() {
        if g.delta_checked.elapsed()
            < Duration::from_secs(env.cfg.pipeline.mention.delta_interval_secs.max(1))
        {
            return Ok(g);
        }
    }
    let task_env = env.clone();
    let mut handle = tokio::spawn(async move { gazetteer(&task_env).await });
    let beat = lease_for(&env.cfg, &ctx.queue) / 3;
    loop {
        tokio::select! {
            joined = &mut handle => {
                return joined.map_err(|e| Error::internal(format!("gazetteer build task failed: {e}")))?;
            }
            () = tokio::time::sleep(beat) => heartbeat(env, ctx).await,
        }
    }
}

// ---------------------------------------------------------------------------
// Lexicon, tokens, language, boilerplate
// ---------------------------------------------------------------------------

/// The lexicon matcher for the current `lexicon_version`.
pub async fn lexicon(env: &Env) -> Result<Arc<LexiconMatcher>> {
    let st = state();
    let cached = lock(&st.lexicon).clone();
    if let Some((at, m)) = &cached {
        if at.elapsed() < LEXICON_CHECK {
            return Ok(Arc::clone(m));
        }
    }
    let mut conn = bb_db::acquire(&env.pool).await?;
    let version = settings::lexicon_version(&mut conn).await?;
    if let Some((_, m)) = cached {
        if m.version == version {
            *lock(&st.lexicon) = Some((Instant::now(), Arc::clone(&m)));
            return Ok(m);
        }
    }
    let terms = lexicon_repo::active_terms(&mut conn).await?;
    let matcher = Arc::new(LexiconMatcher::build(&terms, version)?);
    *lock(&st.lexicon) = Some((Instant::now(), Arc::clone(&matcher)));
    Ok(matcher)
}

/// Drops the cached lexicon matcher (after a seed or a publish).
pub fn invalidate_lexicon() {
    *lock(&state().lexicon) = None;
}

/// The token counter, or `None` while the tokenizer file is missing (and
/// `inference.fake` is off).
pub async fn token_counter(env: &Env) -> Result<Option<Arc<dyn TokenCounter>>> {
    let st = state();
    if let Some(t) = st.tokens.get() {
        return Ok(Some(Arc::clone(t)));
    }
    let cfg = Arc::clone(&env.cfg);
    let loaded = blocking(move || tokens::load(&cfg)).await?;
    Ok(loaded.map(|t| Arc::clone(st.tokens.get_or_init(|| t))))
}

/// The language detector.
pub fn lang_detector(env: &Env) -> &'static LangDetector {
    state()
        .lang
        .get_or_init(|| LangDetector::new(&env.cfg.pipeline.lang))
}

/// Per-domain boilerplate hashes (cached for ten minutes).
pub async fn boilerplate(env: &Env) -> Result<Arc<Boilerplate>> {
    let st = state();
    if let Some((at, b)) = lock(&st.boilerplate).as_ref() {
        if at.elapsed() < SLOW_CACHE {
            return Ok(Arc::clone(b));
        }
    }
    let mut conn = bb_db::acquire(&env.pool).await?;
    let mut map: Boilerplate = HashMap::new();
    for (domain, hash) in chunk_repo::load_boilerplate(&mut conn).await? {
        map.entry(domain).or_default().insert(hash);
    }
    let arc = Arc::new(map);
    *lock(&st.boilerplate) = Some((Instant::now(), Arc::clone(&arc)));
    Ok(arc)
}

/// Whether the volume filter applies (`pipeline.embed.filter`): `auto`
/// turns it on once the chunk table is estimated above the threshold.
pub async fn filter_on(env: &Env) -> Result<bool> {
    let embed = &env.cfg.pipeline.embed;
    match embed.filter {
        EmbedFilter::Off => Ok(false),
        EmbedFilter::On => Ok(true),
        EmbedFilter::Auto => {
            let st = state();
            let cached = *lock(&st.chunk_count);
            let count = match cached {
                Some((at, n)) if at.elapsed() < SLOW_CACHE => n,
                _ => {
                    let mut conn = bb_db::acquire(&env.pool).await?;
                    let n = chunk_repo::chunk_count_estimate(&mut conn).await?;
                    *lock(&st.chunk_count) = Some((Instant::now(), n));
                    n
                }
            };
            Ok(u64::try_from(count).unwrap_or(0) > embed.filter_threshold)
        }
    }
}
