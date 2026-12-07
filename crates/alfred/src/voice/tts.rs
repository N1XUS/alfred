//! Text-to-speech provider abstraction + the WAV cache behind
//! `/api/tts_proxy/<token>.wav`.
//!
//! Cache: `<config dir>/tts_cache/<sha256>.wav`, evicted least-recently-used
//! (mtime is bumped on every hit) above a size cap. Proxy tokens are random
//! 128-bit ids mapped in memory to a cache entry and expire after a TTL, so
//! URLs are unguessable and short-lived and need no auth header (media
//! players and ESPHome satellites fetch them directly).

use super::audio;
use super::wyoming::{self, VoiceSel};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Max synthesized PCM per request (~10 min at 22 kHz mono).
pub const MAX_TTS_BYTES: usize = 32 * 1024 * 1024;
/// Max characters of text per request.
pub const MAX_TEXT: usize = 2000;

#[async_trait]
pub trait TtsProvider: Send + Sync {
    fn id(&self) -> &str;
    async fn synthesize(&self, text: &str, voice: &VoiceSel) -> Result<wyoming::Audio>;
}

pub struct WyomingTts {
    pub id: String,
    pub host: String,
    pub port: u16,
}

#[async_trait]
impl TtsProvider for WyomingTts {
    fn id(&self) -> &str {
        &self.id
    }
    async fn synthesize(&self, text: &str, voice: &VoiceSel) -> Result<wyoming::Audio> {
        wyoming::synthesize(&self.host, self.port, text, voice, MAX_TTS_BYTES).await
    }
}

pub struct TtsCache {
    dir: PathBuf,
    max_bytes: u64,
    ttl: Duration,
    tokens: Mutex<HashMap<String, (String, Instant)>>,
}

const MAX_TOKENS: usize = 2000;

impl TtsCache {
    pub fn new(dir: PathBuf, max_bytes: u64, ttl: Duration) -> Self {
        Self { dir, max_bytes, ttl, tokens: Mutex::new(HashMap::new()) }
    }

    pub fn key(engine: &str, voice: &VoiceSel, text: &str) -> String {
        let mut h = Sha256::new();
        for p in [engine, voice.name.as_deref().unwrap_or(""), voice.language.as_deref().unwrap_or(""), voice.speaker.as_deref().unwrap_or(""), text] {
            h.update(p.as_bytes());
            h.update([0u8]);
        }
        hex::encode(h.finalize())[..40].to_owned()
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.wav"))
    }

    /// Cached WAV path (bumps its LRU time).
    pub fn get(&self, key: &str) -> Option<PathBuf> {
        let p = self.path(key);
        let f = std::fs::File::options().append(true).open(&p).ok()?;
        let _ = f.set_modified(SystemTime::now());
        Some(p)
    }

    pub fn put(&self, key: &str, wav: &[u8]) -> Result<PathBuf> {
        std::fs::create_dir_all(&self.dir)?;
        let p = self.path(key);
        let tmp = self.dir.join(format!(".{key}.tmp"));
        std::fs::write(&tmp, wav)?;
        std::fs::rename(&tmp, &p)?;
        self.prune();
        Ok(p)
    }

    /// Evict least recently used files above the cap.
    pub fn prune(&self) {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = rd
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "wav"))
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((m.modified().ok()?, m.len(), e.path()))
            })
            .collect();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        files.sort_by_key(|f| f.0);
        for (_, len, p) in files {
            if total <= self.max_bytes {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                total -= len;
            }
        }
    }

    /// New unguessable, expiring token for a cached entry.
    pub fn issue(&self, key: &str) -> String {
        let mut b = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut b);
        let t = hex::encode(b);
        let now = Instant::now();
        let mut m = self.tokens.lock();
        m.retain(|_, (_, exp)| *exp > now);
        if m.len() >= MAX_TOKENS {
            if let Some(oldest) = m.iter().min_by_key(|(_, (_, e))| *e).map(|(k, _)| k.clone()) {
                m.remove(&oldest);
            }
        }
        m.insert(t.clone(), (key.to_owned(), now + self.ttl));
        t
    }

    /// Token → cached file, if valid.
    pub fn resolve(&self, token: &str) -> Option<PathBuf> {
        let key = {
            let m = self.tokens.lock();
            let (k, exp) = m.get(token)?;
            (*exp > Instant::now()).then(|| k.clone())?
        };
        self.get(&key)
    }

    pub fn read(&self, key: &str) -> Result<Vec<u8>> {
        let p = self.get(key).ok_or_else(|| anyhow!("TTS audio expired from the cache"))?;
        Ok(std::fs::read(p)?)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// Synthesize through the cache; returns the cache key.
pub async fn synthesize_cached(cache: &TtsCache, p: &dyn TtsProvider, text: &str, voice: &VoiceSel) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        anyhow::bail!("nothing to say");
    }
    if text.chars().count() > MAX_TEXT {
        anyhow::bail!("text is longer than {MAX_TEXT} characters");
    }
    let key = TtsCache::key(p.id(), voice, text);
    if cache.get(&key).is_some() {
        return Ok(key);
    }
    let a = p.synthesize(text, voice).await?;
    cache.put(&key, &audio::wav_encode(a.fmt, &a.pcm))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_cap_and_tokens() {
        let d = tempfile::tempdir().unwrap();
        let c = TtsCache::new(d.path().to_owned(), 250, Duration::from_millis(200));
        c.put("a", &[0u8; 100]).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        c.put("b", &[0u8; 100]).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert!(c.get("a").is_some()); // a is now most recent
        std::thread::sleep(Duration::from_millis(20));
        c.put("c", &[0u8; 100]).unwrap();
        assert!(c.get("b").is_none(), "least recently used evicted");
        assert!(c.get("a").is_some() && c.get("c").is_some());

        let t = c.issue("a");
        assert_eq!(t.len(), 32);
        assert!(c.resolve(&t).is_some());
        assert!(c.resolve("0123").is_none());
        std::thread::sleep(Duration::from_millis(250));
        assert!(c.resolve(&t).is_none(), "token expired");
        assert_ne!(TtsCache::key("x", &VoiceSel::default(), "hi"), TtsCache::key("y", &VoiceSel::default(), "hi"));
    }
}
