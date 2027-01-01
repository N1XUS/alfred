//! Persistent storage on redb (pure Rust, embedded, crash-safe).
//!
//! - `kv`: JSON documents (registries, automations, users, config).
//! - `history`: (entity_id, ts_ms) → compact state snapshot.
//! - `logbook`: (ts_ms, seq) → logbook entry.
//!
//! Writes to history/logbook are batched by the recorder to spare SD cards,
//! and those batches skip the disk sync: they reach the disk with the next
//! synced commit (any settings change, or at least every [`SYNC_EVERY`]). A
//! power cut loses at most that much history; the database stays consistent.

use anyhow::{Context as _, Result};
use chrono::{DateTime, Utc};
use redb::{Database, Durability, ReadableTable, TableDefinition};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Longest time history batches go without a disk sync.
pub const SYNC_EVERY: Duration = Duration::from_secs(60);

/// redb page cache (read + write). redb's default is 1 GiB, which on a 1 GiB
/// Pi lets the cache grow with every history page the recorder, the purge scan
/// or a history query touches. The OS file cache still serves repeat reads.
const CACHE_BYTES: usize = 16 * 1024 * 1024;

fn create_db(path: &Path) -> std::result::Result<Database, redb::DatabaseError> {
    redb::Builder::new().set_cache_size(CACHE_BYTES).create(path)
}

/// [`create_db`]; `checking` hears the progress (0.0 to 1.0) of the full check redb does when the
/// file was not closed with [`Storage::sync`].
fn create_db_with(path: &Path, checking: impl Fn(f64) + 'static) -> std::result::Result<Database, redb::DatabaseError> {
    redb::Builder::new().set_cache_size(CACHE_BYTES).set_repair_callback(move |s| checking(s.progress())).create(path)
}

const KV: TableDefinition<&str, &[u8]> = TableDefinition::new("kv");
const HISTORY: TableDefinition<(&str, i64), &[u8]> = TableDefinition::new("history");
const LOGBOOK: TableDefinition<(i64, u64), &[u8]> = TableDefinition::new("logbook");
/// (entity_id, hour start ms) → hourly statistics row (kept forever; tiny).
const STATS: TableDefinition<(&str, i64), &[u8]> = TableDefinition::new("statistics");
/// (entity_id, 5-minute start ms) → short-term statistics row (same shape; purged
/// after `recorder.short_term_keep_days`).
const STATS_SHORT: TableDefinition<(&str, i64), &[u8]> = TableDefinition::new("statistics_short_term");
type StatsTable = TableDefinition<'static, (&'static str, i64), &'static [u8]>;

#[derive(Clone)]
pub struct Storage {
    db: Arc<Database>,
    seq: Arc<AtomicU64>,
    path: std::path::PathBuf,
    writes: Arc<Writes>,
    /// Set by [`Self::close`]: every later write is refused.
    closed: Arc<AtomicBool>,
}

/// Write counters (Settings → System → disk writes), to spot what wears the SD card.
struct Writes {
    since: Instant,
    commits: AtomicU64,
    synced: AtomicU64,
    /// Milliseconds since `since` when the next bulk commit must sync.
    sync_due_ms: AtomicU64,
    /// Settings writes per key area (first path segment).
    areas: parking_lot::Mutex<HashMap<String, u64>>,
}

impl Writes {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            commits: AtomicU64::new(0),
            synced: AtomicU64::new(0),
            sync_due_ms: AtomicU64::new(SYNC_EVERY.as_millis() as u64),
            areas: parking_lot::Mutex::new(HashMap::new()),
        }
    }
    fn now_ms(&self) -> u64 {
        self.since.elapsed().as_millis() as u64
    }
    /// Durability for a bulk (history/logbook/statistics) commit: no sync
    /// unless the last synced commit is older than [`SYNC_EVERY`].
    fn bulk(&self) -> Durability {
        if self.now_ms() >= self.sync_due_ms.load(Ordering::Relaxed) {
            Durability::Immediate
        } else {
            Durability::None
        }
    }
    fn count(&self, d: Durability) {
        self.commits.fetch_add(1, Ordering::Relaxed);
        if matches!(d, Durability::Immediate) {
            self.synced.fetch_add(1, Ordering::Relaxed);
            self.sync_due_ms.store(self.now_ms() + SYNC_EVERY.as_millis() as u64, Ordering::Relaxed);
        }
    }
}

/// Commit with `d` and count it.
fn commit(w: redb::WriteTransaction, writes: &Writes, d: Durability) -> Result<()> {
    let mut w = w;
    w.set_durability(d);
    w.commit()?;
    writes.count(d);
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HistoryPoint {
    pub state: String,
    #[serde(default)]
    pub attributes: serde_json::Map<String, Value>,
    pub last_changed: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LogbookEntry {
    pub when: DateTime<Utc>,
    #[serde(default)]
    pub entity_id: Option<String>,
    pub name: String,
    pub message: String,
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default)]
    pub context_user_id: Option<String>,
}

impl Storage {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(path, |_| {})
    }

    /// [`Self::open`]; `checking` is called with the progress while the whole file is checked
    /// (after a power cut; minutes for a large file on a Pi).
    pub fn open_with(path: &Path, checking: impl Fn(f64) + 'static) -> Result<Self> {
        let db = create_db_with(path, checking).with_context(|| format!("opening database {}", path.display()))?;
        restrict(path, 0o600);
        let w = db.begin_write()?;
        {
            w.open_table(KV)?;
            w.open_table(HISTORY)?;
            w.open_table(LOGBOOK)?;
            w.open_table(STATS)?;
            w.open_table(STATS_SHORT)?;
        }
        w.commit()?;
        Ok(Self { db: Arc::new(db), seq: Arc::new(AtomicU64::new(0)), path: path.to_owned(), writes: Arc::new(Writes::new()), closed: Arc::default() })
    }

    /// Every write starts here: one at a time, and none once [`Self::close`] has begun its own.
    fn begin_write(&self) -> Result<redb::WriteTransaction> {
        let w = self.db.begin_write()?;
        // Checked while holding the write lock: a write that waited behind `close` sees it.
        anyhow::ensure!(!self.closed.load(Ordering::Acquire), "the database is closed: Alfred is shutting down");
        Ok(w)
    }

    /// In-memory-ish storage for tests (temp file).
    #[cfg(test)]
    pub fn temp() -> (Self, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let s = Self::open(&dir.path().join("t.redb")).unwrap();
        (s, dir)
    }

    /// Write a consistent snapshot of every table into a fresh database at
    /// `dest` (one read transaction, so concurrent writes are not mixed in).
    pub fn export_to(&self, dest: &Path) -> Result<()> {
        let _ = std::fs::remove_file(dest);
        let out = create_db(dest)?;
        let r = self.db.begin_read()?;
        let w = out.begin_write()?;
        {
            let src = r.open_table(KV)?;
            let mut dst = w.open_table(KV)?;
            for e in src.iter()? {
                let (k, v) = e?;
                dst.insert(k.value(), v.value())?;
            }
            let src = r.open_table(HISTORY)?;
            let mut dst = w.open_table(HISTORY)?;
            for e in src.iter()? {
                let (k, v) = e?;
                dst.insert(k.value(), v.value())?;
            }
            let src = r.open_table(LOGBOOK)?;
            let mut dst = w.open_table(LOGBOOK)?;
            for e in src.iter()? {
                let (k, v) = e?;
                dst.insert(k.value(), v.value())?;
            }
            for table in [STATS, STATS_SHORT] {
                let src = r.open_table(table)?;
                let mut dst = w.open_table(table)?;
                for e in src.iter()? {
                    let (k, v) = e?;
                    dst.insert(k.value(), v.value())?;
                }
            }
        }
        w.commit()?;
        Ok(())
    }

    pub fn size_bytes(&self) -> u64 {
        std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0)
    }

    // ---------- kv ----------

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(KV)?;
        match t.get(key)? {
            Some(v) => Ok(Some(serde_json::from_slice(v.value()).with_context(|| format!("decoding kv {key}"))?)),
            None => Ok(None),
        }
    }

    pub fn set<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> Result<()> {
        let bytes = serde_json::to_vec(value)?;
        let w = self.begin_write()?;
        {
            let mut t = w.open_table(KV)?;
            t.insert(key, bytes.as_slice())?;
        }
        commit(w, &self.writes, Durability::Immediate)?;
        self.count_area(key);
        Ok(())
    }

    /// [`Self::set`] without a disk sync of its own (unless one is due): for
    /// frequently rewritten, low-value keys (an automation's `last_triggered`).
    /// It reaches the disk with the next synced commit (within [`SYNC_EVERY`])
    /// or [`Self::sync`] at shutdown; a power cut may lose it.
    pub fn set_lazy<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> Result<()> {
        let bytes = serde_json::to_vec(value)?;
        let w = self.begin_write()?;
        {
            let mut t = w.open_table(KV)?;
            t.insert(key, bytes.as_slice())?;
        }
        commit(w, &self.writes, self.writes.bulk())?;
        self.count_area(key);
        Ok(())
    }

    pub fn delete(&self, key: &str) -> Result<bool> {
        let w = self.begin_write()?;
        let existed = {
            let mut t = w.open_table(KV)?;
            let r = t.remove(key)?.is_some();
            r
        };
        commit(w, &self.writes, Durability::Immediate)?;
        self.count_area(key);
        Ok(existed)
    }

    /// All kv entries whose key starts with `prefix`.
    pub fn scan<T: DeserializeOwned>(&self, prefix: &str) -> Result<Vec<(String, T)>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(KV)?;
        let mut out = Vec::new();
        for item in t.range(prefix..)? {
            let (k, v) = item?;
            let k = k.value();
            if !k.starts_with(prefix) {
                break;
            }
            match serde_json::from_slice(v.value()) {
                Ok(v) => out.push((k.to_owned(), v)),
                Err(e) => tracing::warn!("skipping undecodable kv {k}: {e}"),
            }
        }
        Ok(out)
    }

    /// Write several kv entries in one synced transaction: all of them or none.
    pub fn set_many(&self, items: &[(&str, Value)]) -> Result<()> {
        let w = self.begin_write()?;
        {
            let mut t = w.open_table(KV)?;
            for (k, v) in items {
                t.insert(*k, serde_json::to_vec(v)?.as_slice())?;
            }
        }
        commit(w, &self.writes, Durability::Immediate)?;
        for (k, _) in items {
            self.count_area(k);
        }
        Ok(())
    }

    /// Write many kv entries in one transaction without a disk sync of its own
    /// (like [`Self::set_lazy`]): for append-only logs written in batches.
    pub fn set_many_lazy<T: Serialize>(&self, items: &[(String, T)]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let w = self.begin_write()?;
        {
            let mut t = w.open_table(KV)?;
            for (k, v) in items {
                t.insert(k.as_str(), serde_json::to_vec(v)?.as_slice())?;
            }
        }
        commit(w, &self.writes, self.writes.bulk())?;
        self.count_area(&items[0].0);
        Ok(())
    }

    /// Delete many keys in one transaction (lazy durability, see [`Self::set_many_lazy`]).
    pub fn delete_many_lazy(&self, keys: &[String]) -> Result<usize> {
        if keys.is_empty() {
            return Ok(0);
        }
        let w = self.begin_write()?;
        let mut n = 0;
        {
            let mut t = w.open_table(KV)?;
            for k in keys {
                if t.remove(k.as_str())?.is_some() {
                    n += 1;
                }
            }
        }
        commit(w, &self.writes, self.writes.bulk())?;
        self.count_area(&keys[0]);
        Ok(n)
    }

    /// Keys starting with `prefix` (sorted), without decoding the values.
    pub fn keys(&self, prefix: &str) -> Result<Vec<String>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(KV)?;
        let mut out = Vec::new();
        for item in t.range(prefix..)? {
            let (k, _) = item?;
            let k = k.value();
            if !k.starts_with(prefix) {
                break;
            }
            out.push(k.to_owned());
        }
        Ok(out)
    }

    /// Walk the entries under `prefix` newest key first, starting below `before`
    /// (exclusive) when given; `f` returns false to stop.
    pub fn scan_rev<T: DeserializeOwned>(&self, prefix: &str, before: Option<&str>, mut f: impl FnMut(&str, T) -> bool) -> Result<()> {
        let r = self.db.begin_read()?;
        let t = r.open_table(KV)?;
        // Every key under the prefix sorts below prefix + U+FFFF.
        let end = format!("{prefix}\u{ffff}");
        let upper = match before {
            Some(b) if b.starts_with(prefix) => b.to_owned(),
            _ => end,
        };
        for item in t.range(prefix..upper.as_str())?.rev() {
            let (k, v) = item?;
            let k = k.value();
            match serde_json::from_slice(v.value()) {
                Ok(v) => {
                    if !f(k, v) {
                        break;
                    }
                }
                Err(e) => tracing::warn!("skipping undecodable kv {k}: {e}"),
            }
        }
        Ok(())
    }

    fn count_area(&self, key: &str) {
        let area = key.split('/').next().unwrap_or(key);
        *self.writes.areas.lock().entry(area.to_owned()).or_default() += 1;
    }

    /// Sync whatever bulk commits have not reached the disk yet, and save what redb needs to open
    /// the file at once next time. The process exits without dropping the database, so nothing else
    /// saves it. Not done on every commit: it writes about 1 MB, against 12 KB. Any later synced
    /// write undoes the second part: a shutdown uses [`Self::close`].
    pub fn sync(&self) -> Result<()> {
        self.finish(self.begin_write()?)
    }

    /// Clean shutdown: [`Self::sync`], then refuse every write. Background tasks may still be
    /// writing, and one synced commit after this would make the next start check the whole file.
    pub fn close(&self) -> Result<()> {
        let w = self.begin_write()?;
        self.closed.store(true, Ordering::Release);
        self.finish(w).inspect_err(|_| self.closed.store(false, Ordering::Release))
    }

    fn finish(&self, mut w: redb::WriteTransaction) -> Result<()> {
        w.set_quick_repair(true);
        commit(w, &self.writes, Durability::Immediate)
    }

    /// Write counters since start: commits and disk syncs per hour, and the
    /// settings areas written most.
    pub fn writes(&self) -> Value {
        let w = &self.writes;
        let secs = w.since.elapsed().as_secs_f64().max(1.0);
        let per_hour = |n: u64| (n as f64 * 3600.0 / secs).round() as u64;
        let mut areas: Vec<(String, u64)> = w.areas.lock().iter().map(|(k, v)| (k.clone(), *v)).collect();
        areas.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        areas.truncate(8);
        let commits = w.commits.load(Ordering::Relaxed);
        let synced = w.synced.load(Ordering::Relaxed);
        serde_json::json!({
            "since_s": secs as u64,
            "commits": commits,
            "synced": synced,
            "commits_per_hour": per_hour(commits),
            "synced_per_hour": per_hour(synced),
            "top_settings": areas.into_iter().map(|(area, n)| serde_json::json!({ "area": area, "writes": n, "per_hour": per_hour(n) })).collect::<Vec<_>>(),
        })
    }

    // ---------- history ----------

    pub fn history_append(&self, points: &[(String, HistoryPoint)]) -> Result<()> {
        if points.is_empty() {
            return Ok(());
        }
        let w = self.begin_write()?;
        {
            let mut t = w.open_table(HISTORY)?;
            for (entity_id, p) in points {
                let bytes = serde_json::to_vec(p)?;
                let mut ts = p.last_changed.timestamp_millis();
                // Keep distinct keys for same-millisecond changes.
                while t.get((entity_id.as_str(), ts))?.is_some() {
                    ts += 1;
                }
                t.insert((entity_id.as_str(), ts), bytes.as_slice())?;
            }
        }
        commit(w, &self.writes, self.writes.bulk())?;
        Ok(())
    }

    /// History of one entity in [start, end]. Includes the last point before
    /// `start` (clamped to start) so graphs begin with the correct value.
    pub fn history(&self, entity_id: &str, start: DateTime<Utc>, end: DateTime<Utc>, limit: usize) -> Result<Vec<HistoryPoint>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(HISTORY)?;
        let (s, e) = (start.timestamp_millis(), end.timestamp_millis());
        let mut out = Vec::new();
        if let Some(prev) = t.range((entity_id, i64::MIN)..(entity_id, s))?.next_back() {
            let (_, v) = prev?;
            let mut p: HistoryPoint = serde_json::from_slice(v.value())?;
            p.last_changed = start;
            out.push(p);
        }
        for item in t.range((entity_id, s)..=(entity_id, e))? {
            let (_, v) = item?;
            out.push(serde_json::from_slice(v.value())?);
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    // ---------- logbook ----------

    pub fn logbook_append(&self, entries: &[LogbookEntry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let w = self.begin_write()?;
        {
            let mut t = w.open_table(LOGBOOK)?;
            for e in entries {
                let seq = self.seq.fetch_add(1, Ordering::Relaxed);
                t.insert((e.when.timestamp_millis(), seq), serde_json::to_vec(e)?.as_slice())?;
            }
        }
        commit(w, &self.writes, self.writes.bulk())?;
        Ok(())
    }

    pub fn logbook(&self, start: DateTime<Utc>, end: DateTime<Utc>, entity_id: Option<&str>, limit: usize) -> Result<Vec<LogbookEntry>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(LOGBOOK)?;
        let mut out = Vec::new();
        // Newest first.
        for item in t.range((start.timestamp_millis(), 0)..=(end.timestamp_millis(), u64::MAX))?.rev() {
            let (_, v) = item?;
            let e: LogbookEntry = serde_json::from_slice(v.value())?;
            if entity_id.is_none_or(|id| e.entity_id.as_deref() == Some(id)) {
                out.push(e);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    // ---------- statistics ----------

    pub fn stats_put(&self, rows: &[(String, i64, Value)]) -> Result<()> {
        self.rows_put(STATS, rows)
    }

    /// Rows with start in [start_ms, end_ms).
    pub fn stats_range(&self, entity_id: &str, start_ms: i64, end_ms: i64) -> Result<Vec<(i64, Value)>> {
        self.rows_range(STATS, entity_id, start_ms, end_ms)
    }

    /// Latest row strictly before `before_ms`.
    pub fn stats_last_before(&self, entity_id: &str, before_ms: i64) -> Result<Option<(i64, Value)>> {
        self.rows_last_before(STATS, entity_id, before_ms)
    }

    /// Short-term (5-minute) rows.
    pub fn stats_short_put(&self, rows: &[(String, i64, Value)]) -> Result<()> {
        self.rows_put(STATS_SHORT, rows)
    }

    pub fn stats_short_range(&self, entity_id: &str, start_ms: i64, end_ms: i64) -> Result<Vec<(i64, Value)>> {
        self.rows_range(STATS_SHORT, entity_id, start_ms, end_ms)
    }

    pub fn stats_short_last_before(&self, entity_id: &str, before_ms: i64) -> Result<Option<(i64, Value)>> {
        self.rows_last_before(STATS_SHORT, entity_id, before_ms)
    }

    /// Drop short-term rows that start before `before_ms`. Seeks entity by entity
    /// (no full scan of the table). Returns rows removed.
    pub fn stats_short_purge(&self, before_ms: i64) -> Result<usize> {
        let w = self.begin_write()?;
        let removed = purge_per_entity(&mut w.open_table(STATS_SHORT)?, before_ms)?;
        if removed == 0 {
            w.abort()?;
            return Ok(0);
        }
        commit(w, &self.writes, self.writes.bulk())?;
        Ok(removed)
    }

    fn rows_put(&self, table: StatsTable, rows: &[(String, i64, Value)]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let w = self.begin_write()?;
        {
            let mut t = w.open_table(table)?;
            for (e, ts, v) in rows {
                t.insert((e.as_str(), *ts), serde_json::to_vec(v)?.as_slice())?;
            }
        }
        commit(w, &self.writes, self.writes.bulk())?;
        Ok(())
    }

    fn rows_range(&self, table: StatsTable, entity_id: &str, start_ms: i64, end_ms: i64) -> Result<Vec<(i64, Value)>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(table)?;
        let mut out = vec![];
        for e in t.range((entity_id, start_ms)..(entity_id, end_ms))? {
            let (k, v) = e?;
            out.push((k.value().1, serde_json::from_slice(v.value())?));
        }
        Ok(out)
    }

    fn rows_last_before(&self, table: StatsTable, entity_id: &str, before_ms: i64) -> Result<Option<(i64, Value)>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(table)?;
        let mut it = t.range((entity_id, i64::MIN)..(entity_id, before_ms))?;
        match it.next_back() {
            Some(e) => {
                let (k, v) = e?;
                Ok(Some((k.value().1, serde_json::from_slice(v.value())?)))
            }
            None => Ok(None),
        }
    }

    /// Distinct entity ids that have statistics.
    pub fn stats_entities(&self) -> Result<Vec<String>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(STATS)?;
        let mut out: Vec<String> = vec![];
        for e in t.iter()? {
            let (k, _) = e?;
            let id = k.value().0;
            if out.last().map(String::as_str) != Some(id) {
                out.push(id.to_owned());
            }
        }
        Ok(out)
    }

    /// Last history point strictly before `t` (value at the start of a window).
    pub fn history_before(&self, entity_id: &str, t: DateTime<Utc>) -> Result<Option<HistoryPoint>> {
        let r = self.db.begin_read()?;
        let tb = r.open_table(HISTORY)?;
        let mut it = tb.range((entity_id, i64::MIN)..(entity_id, t.timestamp_millis()))?;
        match it.next_back() {
            Some(e) => Ok(Some(serde_json::from_slice(e?.1.value())?)),
            None => Ok(None),
        }
    }

    /// Every settings key with the size of its value (selective reset: sizes per category).
    pub fn kv_sizes(&self) -> Result<Vec<(String, usize)>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(KV)?;
        let mut out = Vec::new();
        for e in t.iter()? {
            let (k, v) = e?;
            out.push((k.value().to_owned(), v.value().len()));
        }
        Ok(out)
    }

    /// Rows in the history, logbook and statistics tables (both tiers).
    pub fn bulk_counts(&self) -> Result<(u64, u64, u64)> {
        use redb::ReadableTableMetadata;
        let r = self.db.begin_read()?;
        Ok((r.open_table(HISTORY)?.len()?, r.open_table(LOGBOOK)?.len()?, r.open_table(STATS)?.len()? + r.open_table(STATS_SHORT)?.len()?))
    }

    /// Copy this database into `dest` in one write transaction (selective reset): every
    /// settings key goes through `keep` (`None` drops it, `Some(bytes)` writes those
    /// bytes), and the history / logbook / statistics tables are copied only when
    /// `bulk`. Returns (keys copied, keys dropped). Nothing reaches `dest` if it fails.
    pub fn copy_filtered_into(&self, dest: &Storage, bulk: bool, mut keep: impl FnMut(&str, &[u8]) -> Option<Vec<u8>>) -> Result<(usize, usize)> {
        let r = self.db.begin_read()?;
        let w = dest.begin_write()?;
        let (mut kept, mut dropped) = (0, 0);
        {
            let src = r.open_table(KV)?;
            let mut dst = w.open_table(KV)?;
            for e in src.iter()? {
                let (k, v) = e?;
                match keep(k.value(), v.value()) {
                    Some(bytes) => {
                        dst.insert(k.value(), bytes.as_slice())?;
                        kept += 1;
                    }
                    None => dropped += 1,
                }
            }
            if bulk {
                let src = r.open_table(HISTORY)?;
                let mut dst = w.open_table(HISTORY)?;
                for e in src.iter()? {
                    let (k, v) = e?;
                    dst.insert(k.value(), v.value())?;
                }
                let src = r.open_table(LOGBOOK)?;
                let mut dst = w.open_table(LOGBOOK)?;
                for e in src.iter()? {
                    let (k, v) = e?;
                    dst.insert(k.value(), v.value())?;
                }
                for table in [STATS, STATS_SHORT] {
                    let src = r.open_table(table)?;
                    let mut dst = w.open_table(table)?;
                    for e in src.iter()? {
                        let (k, v) = e?;
                        dst.insert(k.value(), v.value())?;
                    }
                }
            }
        }
        commit(w, &dest.writes, Durability::Immediate)?;
        Ok((kept, dropped))
    }

    /// Per-entity retention: history points of `entity_id` older than `before` are deleted,
    /// or (with `strip`) kept without those attributes (e.g. coordinates). Returns rows touched.
    pub fn history_prune_entity(&self, entity_id: &str, before: DateTime<Utc>, strip: Option<&[&str]>) -> Result<usize> {
        let cutoff = before.timestamp_millis();
        let w = self.begin_write()?;
        let mut n = 0;
        {
            let mut t = w.open_table(HISTORY)?;
            let old: Vec<(i64, Vec<u8>)> =
                t.range((entity_id, i64::MIN)..(entity_id, cutoff))?.filter_map(|i| i.ok()).map(|(k, v)| (k.value().1, v.value().to_vec())).collect();
            for (ts, bytes) in old {
                match strip {
                    None => {
                        t.remove((entity_id, ts))?;
                        n += 1;
                    }
                    Some(keys) => {
                        let Ok(mut p) = serde_json::from_slice::<HistoryPoint>(&bytes) else { continue };
                        let removed = keys.iter().filter(|k| p.attributes.remove(**k).is_some()).count();
                        if removed > 0 {
                            t.insert((entity_id, ts), serde_json::to_vec(&p)?.as_slice())?;
                            n += 1;
                        }
                    }
                }
            }
        }
        commit(w, &self.writes, Durability::Immediate)?;
        Ok(n)
    }

    /// Remove history + logbook older than `before`. Returns rows removed.
    /// History is deleted entity by entity, by key range (no table-wide scan and
    /// no list of every stale key in memory).
    pub fn purge(&self, before: DateTime<Utc>) -> Result<usize> {
        use redb::ReadableTableMetadata;
        let cutoff = before.timestamp_millis();
        let w = self.begin_write()?;
        let mut removed = purge_per_entity(&mut w.open_table(HISTORY)?, cutoff)?;
        {
            let mut l = w.open_table(LOGBOOK)?;
            let n = l.len()?;
            l.retain_in((i64::MIN, 0)..(cutoff, 0), |_, _| false)?;
            removed += n.saturating_sub(l.len()?) as usize;
        }
        if removed == 0 {
            w.abort()?;
            return Ok(0);
        }
        commit(w, &self.writes, Durability::Immediate)?;
        Ok(removed)
    }
}

/// Delete the rows of an `(entity_id, time)` table older than `before_ms`, seeking
/// entity by entity. Returns rows removed.
fn purge_per_entity(t: &mut redb::Table<(&'static str, i64), &'static [u8]>, before_ms: i64) -> Result<usize> {
    use redb::ReadableTableMetadata;
    use std::ops::Bound;
    let before = t.len()?;
    let mut next = t.first()?.map(|(k, _)| k.value().0.to_owned());
    while let Some(id) = next {
        t.retain_in((id.as_str(), i64::MIN)..(id.as_str(), before_ms), |_, _| false)?;
        next = t.range::<(&str, i64)>((Bound::Excluded((id.as_str(), i64::MAX)), Bound::Unbounded))?.next().transpose()?.map(|(k, _)| k.value().0.to_owned());
    }
    Ok(before.saturating_sub(t.len()?) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn export_snapshot_roundtrip() {
        let (s, d) = Storage::temp();
        s.set("a/b", &serde_json::json!({"x": 1})).unwrap();
        let p = d.path().join("copy.redb");
        s.export_to(&p).unwrap();
        let c = Storage::open(&p).unwrap();
        assert_eq!(c.get::<Value>("a/b").unwrap().unwrap()["x"], 1);
    }

    #[test]
    fn history_batches_skip_the_disk_sync_until_due() {
        let (s, d) = Storage::temp();
        let base = s.writes.synced.load(Ordering::Relaxed);
        let p = |i: i64| {
            (
                "sensor.t".to_owned(),
                HistoryPoint { state: i.to_string(), attributes: Default::default(), last_changed: Utc.timestamp_millis_opt(1_700_000_000_000 + i).unwrap() },
            )
        };
        for i in 0..5 {
            s.history_append(&[p(i)]).unwrap();
        }
        // Opening synced recently: the batches are committed but not synced.
        assert_eq!(s.writes.synced.load(Ordering::Relaxed), base);
        assert_eq!(s.writes.commits.load(Ordering::Relaxed), base + 5);
        let all = s.history("sensor.t", Utc.timestamp_millis_opt(0).unwrap(), Utc::now(), 100).unwrap();
        assert_eq!(all.len(), 5);
        // Settings writes always sync; and once SYNC_EVERY has passed a batch syncs too.
        s.set("smart_mow/days", &1).unwrap();
        assert_eq!(s.writes.synced.load(Ordering::Relaxed), base + 1);
        s.writes.sync_due_ms.store(0, Ordering::Relaxed);
        s.history_append(&[p(9)]).unwrap();
        assert_eq!(s.writes.synced.load(Ordering::Relaxed), base + 2);
        s.history_append(&[p(10)]).unwrap();
        assert_eq!(s.writes.synced.load(Ordering::Relaxed), base + 2);
        assert_eq!(s.writes()["top_settings"][0]["area"], "smart_mow");
        // A clean sync makes the unsynced batches durable across a reopen.
        s.sync().unwrap();
        let path = d.path().join("t.redb");
        drop(s);
        let r = Storage::open(&path).unwrap();
        assert_eq!(r.history("sensor.t", Utc.timestamp_millis_opt(0).unwrap(), Utc::now(), 100).unwrap().len(), 7);
    }
    use chrono::Duration;

    #[test]
    fn lazy_set_skips_the_disk_sync_but_survives_a_clean_sync() {
        let (s, d) = Storage::temp();
        let base = s.writes.synced.load(Ordering::Relaxed);
        for i in 0..5 {
            s.set_lazy("automations/a", &i).unwrap();
        }
        assert_eq!(s.writes.synced.load(Ordering::Relaxed), base, "no fsync per write");
        assert_eq!(s.get::<i32>("automations/a").unwrap(), Some(4));
        s.sync().unwrap();
        let path = d.path().join("t.redb");
        drop(s);
        assert_eq!(Storage::open(&path).unwrap().get::<i32>("automations/a").unwrap(), Some(4));
    }

    #[test]
    fn only_an_unclean_stop_checks_the_whole_file() {
        let (s, d) = Storage::temp();
        s.set("a", &1).unwrap();
        // A copy of the file as it is now: what a process that just exits leaves behind.
        let checked = |name: &str| {
            let copy = d.path().join(name);
            std::fs::copy(d.path().join("t.redb"), &copy).unwrap();
            let seen = Arc::new(AtomicBool::new(false));
            let flag = seen.clone();
            let r = Storage::open_with(&copy, move |_| flag.store(true, Ordering::Relaxed)).unwrap();
            assert_eq!(r.get::<i32>("a").unwrap(), Some(1));
            seen.load(Ordering::Relaxed)
        };
        assert!(checked("cut.redb"));
        s.sync().unwrap();
        assert!(!checked("clean.redb"));
        // A batch that was not synced does not undo it.
        s.set_lazy("b", &2).unwrap();
        assert!(!checked("lazy.redb"));
    }

    #[test]
    fn a_late_write_does_not_undo_a_clean_close() {
        let (s, d) = Storage::temp();
        s.set("a", &1).unwrap();
        // A task that is still writing while the hub closes the database.
        let (late, stop) = (s.clone(), Arc::new(AtomicBool::new(false)));
        let stopped = stop.clone();
        let writer = std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                let _ = late.set("late", &1);
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(30));
        s.close().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        stop.store(true, Ordering::Relaxed);
        writer.join().unwrap();
        assert!(s.set("a", &2).is_err());
        assert_eq!(s.get::<i32>("a").unwrap(), Some(1), "reading still works");

        let copy = d.path().join("copy.redb");
        std::fs::copy(d.path().join("t.redb"), &copy).unwrap();
        let checked = Arc::new(AtomicBool::new(false));
        let flag = checked.clone();
        let r = Storage::open_with(&copy, move |_| flag.store(true, Ordering::Relaxed)).unwrap();
        assert!(!checked.load(Ordering::Relaxed), "the next start checks the whole file");
        r.set("a", &3).unwrap();
    }

    #[test]
    fn kv_roundtrip_and_scan() {
        let (s, _d) = Storage::temp();
        s.set("automation/a", &serde_json::json!({"x":1})).unwrap();
        s.set("automation/b", &serde_json::json!({"x":2})).unwrap();
        s.set("other", &1).unwrap();
        let v: Vec<(String, Value)> = s.scan("automation/").unwrap();
        assert_eq!(v.len(), 2);
        assert!(s.delete("automation/a").unwrap());
        assert_eq!(s.scan::<Value>("automation/").unwrap().len(), 1);
        assert_eq!(s.get::<i32>("other").unwrap(), Some(1));
    }

    #[test]
    fn history_range_includes_prior_point() {
        let (s, _d) = Storage::temp();
        let t0 = Utc::now() - Duration::hours(2);
        let p = |st: &str, t| HistoryPoint { state: st.into(), attributes: Default::default(), last_changed: t };
        s.history_append(&[
            ("sensor.a".into(), p("1", t0)),
            ("sensor.a".into(), p("2", t0 + Duration::hours(1))),
            ("sensor.b".into(), p("x", t0 + Duration::hours(1))),
        ])
        .unwrap();
        let start = t0 + Duration::minutes(30);
        let h = s.history("sensor.a", start, Utc::now(), 100).unwrap();
        assert_eq!(h.iter().map(|p| p.state.as_str()).collect::<Vec<_>>(), vec!["1", "2"]);
        assert_eq!(h[0].last_changed, start);
        let removed = s.purge(t0 + Duration::minutes(1)).unwrap();
        assert_eq!(removed, 1);
    }

    #[test]
    fn purge_removes_old_rows_of_every_entity_only() {
        let (s, _d) = Storage::temp();
        let now = Utc::now();
        let p = |st: &str, t| HistoryPoint { state: st.into(), attributes: Default::default(), last_changed: t };
        let mut pts = vec![];
        for e in ["light.a", "sensor.b", "sensor.c", "z.only_old"] {
            for h in [50, 40, 30] {
                pts.push((e.to_owned(), p("old", now - Duration::hours(h))));
            }
            if e != "z.only_old" {
                pts.push((e.to_owned(), p("new", now - Duration::hours(1))));
            }
        }
        s.history_append(&pts).unwrap();
        let entry = |h: i64| LogbookEntry {
            when: now - Duration::hours(h),
            entity_id: Some("light.a".into()),
            name: "A".into(),
            message: "on".into(),
            domain: None,
            context_user_id: None,
        };
        s.logbook_append(&[entry(48), entry(36), entry(2)]).unwrap();
        assert_eq!(s.purge(now - Duration::hours(24)).unwrap(), 12 + 2);
        for e in ["light.a", "sensor.b", "sensor.c"] {
            let h = s.history(e, now - Duration::days(5), now, 100).unwrap();
            assert_eq!(h.iter().map(|p| p.state.as_str()).collect::<Vec<_>>(), vec!["new"], "{e}");
        }
        assert!(s.history("z.only_old", now - Duration::days(5), now, 100).unwrap().is_empty());
        assert_eq!(s.logbook(now - Duration::days(5), now, None, 100).unwrap().len(), 1);
        assert_eq!(s.purge(now - Duration::hours(24)).unwrap(), 0, "nothing left to purge");
    }
}

/// Owner-only permissions (Unix): the database holds integration secrets
/// (tokens, passwords, local keys) in plain text, so other local users must
/// not read it. Best effort: a failure is logged, not fatal.
pub fn restrict(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)) {
            tracing::warn!("could not restrict permissions of {}: {e}", path.display());
        }
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

#[cfg(all(test, unix))]
mod perm_tests {
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn database_is_owner_only() {
        let (s, _d) = super::Storage::temp();
        let mode = std::fs::metadata(&s.path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
