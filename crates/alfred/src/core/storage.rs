//! Persistent storage on redb (pure Rust, embedded, crash-safe).
//!
//! - `kv`: JSON documents (registries, automations, users, config).
//! - `history`: (entity_id, ts_ms) → compact state snapshot.
//! - `logbook`: (ts_ms, seq) → logbook entry.
//!
//! Writes to history/logbook are batched by the recorder to spare SD cards.

use anyhow::{Context as _, Result};
use chrono::{DateTime, TimeZone, Utc};
use redb::{Database, ReadableTable, TableDefinition};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const KV: TableDefinition<&str, &[u8]> = TableDefinition::new("kv");
const HISTORY: TableDefinition<(&str, i64), &[u8]> = TableDefinition::new("history");
const LOGBOOK: TableDefinition<(i64, u64), &[u8]> = TableDefinition::new("logbook");
/// (entity_id, hour start ms) → hourly statistics row (kept forever; tiny).
const STATS: TableDefinition<(&str, i64), &[u8]> = TableDefinition::new("statistics");

#[derive(Clone)]
pub struct Storage {
    db: Arc<Database>,
    seq: Arc<AtomicU64>,
    path: std::path::PathBuf,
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
        let db = Database::create(path).with_context(|| format!("opening database {}", path.display()))?;
        restrict(path, 0o600);
        let w = db.begin_write()?;
        {
            w.open_table(KV)?;
            w.open_table(HISTORY)?;
            w.open_table(LOGBOOK)?;
            w.open_table(STATS)?;
        }
        w.commit()?;
        Ok(Self { db: Arc::new(db), seq: Arc::new(AtomicU64::new(0)), path: path.to_owned() })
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
        let out = Database::create(dest)?;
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
            let src = r.open_table(STATS)?;
            let mut dst = w.open_table(STATS)?;
            for e in src.iter()? {
                let (k, v) = e?;
                dst.insert(k.value(), v.value())?;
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
        let w = self.db.begin_write()?;
        {
            let mut t = w.open_table(KV)?;
            t.insert(key, bytes.as_slice())?;
        }
        w.commit()?;
        Ok(())
    }

    pub fn delete(&self, key: &str) -> Result<bool> {
        let w = self.db.begin_write()?;
        let existed = {
            let mut t = w.open_table(KV)?;
            let r = t.remove(key)?.is_some();
            r
        };
        w.commit()?;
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

    // ---------- history ----------

    pub fn history_append(&self, points: &[(String, HistoryPoint)]) -> Result<()> {
        if points.is_empty() {
            return Ok(());
        }
        let w = self.db.begin_write()?;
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
        w.commit()?;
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
        let w = self.db.begin_write()?;
        {
            let mut t = w.open_table(LOGBOOK)?;
            for e in entries {
                let seq = self.seq.fetch_add(1, Ordering::Relaxed);
                t.insert((e.when.timestamp_millis(), seq), serde_json::to_vec(e)?.as_slice())?;
            }
        }
        w.commit()?;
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
        if rows.is_empty() {
            return Ok(());
        }
        let w = self.db.begin_write()?;
        {
            let mut t = w.open_table(STATS)?;
            for (e, ts, v) in rows {
                t.insert((e.as_str(), *ts), serde_json::to_vec(v)?.as_slice())?;
            }
        }
        w.commit()?;
        Ok(())
    }

    /// Rows with start in [start_ms, end_ms).
    pub fn stats_range(&self, entity_id: &str, start_ms: i64, end_ms: i64) -> Result<Vec<(i64, Value)>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(STATS)?;
        let mut out = vec![];
        for e in t.range((entity_id, start_ms)..(entity_id, end_ms))? {
            let (k, v) = e?;
            out.push((k.value().1, serde_json::from_slice(v.value())?));
        }
        Ok(out)
    }

    /// Latest row strictly before `before_ms`.
    pub fn stats_last_before(&self, entity_id: &str, before_ms: i64) -> Result<Option<(i64, Value)>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(STATS)?;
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

    /// Remove history + logbook older than `before`. Returns rows removed.
    pub fn purge(&self, before: DateTime<Utc>) -> Result<usize> {
        let cutoff = before.timestamp_millis();
        let w = self.db.begin_write()?;
        let mut removed = 0;
        {
            let mut t = w.open_table(HISTORY)?;
            let stale: Vec<(String, i64)> = t
                .iter()?
                .filter_map(|i| i.ok())
                .map(|(k, _)| {
                    let (id, ts) = k.value();
                    (id.to_owned(), ts)
                })
                .filter(|(_, ts)| *ts < cutoff)
                .collect();
            for (id, ts) in &stale {
                t.remove((id.as_str(), *ts))?;
            }
            removed += stale.len();
            let mut l = w.open_table(LOGBOOK)?;
            let stale: Vec<(i64, u64)> = l.range((i64::MIN, 0)..(cutoff, 0))?.filter_map(|i| i.ok()).map(|(k, _)| k.value()).collect();
            for k in &stale {
                l.remove(*k)?;
            }
            removed += stale.len();
        }
        w.commit()?;
        Ok(removed)
    }
}

pub fn ts_millis(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).single().unwrap_or_else(Utc::now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_snapshot_roundtrip() {
        let (s, d) = Storage::temp();
        s.set("a/b", &serde_json::json!({"x": 1})).unwrap();
        let p = d.path().join("copy.redb");
        s.export_to(&p).unwrap();
        let c = Storage::open(&p).unwrap();
        assert_eq!(c.get::<Value>("a/b").unwrap().unwrap()["x"], 1);
    }
    use chrono::Duration;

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
