//! Address search for zones (docs/map.md): a small proxy to an OpenStreetMap Nominatim
//! `search` endpoint, **off by default** (core config `geocoding`).
//!
//! Privacy: only the typed text, the result language and a generic `Alfred-hub/<version>`
//! User-Agent leave the hub (no home location bias, no contact details, no user data).
//! Usage policy: at most one request per second per server (callers wait in a short queue,
//! else "too many searches"), results cached (100 entries, 24 h), 8 s timeout, no redirects.

use crate::i18n::Msg;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Public OpenStreetMap Nominatim (usage policy: ≤ 1 request/s, identifying User-Agent, caching).
pub const NOMINATIM: &str = "https://nominatim.openstreetmap.org";
pub const MIN_QUERY: usize = 3;
pub const MAX_QUERY: usize = 200;
const LIMIT: usize = 5;
const CACHE_SIZE: usize = 100;
const CACHE_TTL: Duration = Duration::from_secs(24 * 3600);
const TIMEOUT: Duration = Duration::from_secs(8);
const INTERVAL: Duration = Duration::from_secs(1);
/// Longest a search waits for its turn before it is refused (429).
const MAX_WAIT: Duration = Duration::from_secs(2);
const MAX_BODY: usize = 512 * 1024;

/// Core config `geocoding`: address search in the zone editor and for the assistant.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Geocoding {
    pub enabled: bool,
    /// Nominatim base URL (http or https; a self-hosted server works); `/search` is appended.
    pub url: String,
    /// SSRF guard (#49): `url` may be a local network address (self-hosted Nominatim on the
    /// LAN or this machine). Off by default; migrated on for saved local URLs.
    pub allow_local: bool,
}

impl Default for Geocoding {
    fn default() -> Self {
        Self { enabled: false, url: NOMINATIM.into(), allow_local: false }
    }
}

impl Geocoding {
    /// Trim the URL (and a trailing `/`), then check it: http(s), a host, no credentials,
    /// query or fragment, ≤ 300 chars.
    pub fn normalize(&mut self) -> Result<(), String> {
        self.url = self.url.trim().trim_end_matches('/').to_owned();
        valid_base(&self.url)?;
        crate::net_guard::check_str(&self.url, self.allow_local).map_err(|e| e.to_string())
    }
}

fn valid_base(u: &str) -> Result<(), String> {
    let bad = || "address search URL must be an http:// or https:// address without credentials, query or fragment".to_owned();
    if u.len() > 300 || u.chars().any(|c| c.is_whitespace() || c == '"' || c == '<' || c == '>') {
        return Err(bad());
    }
    let p = url::Url::parse(u).map_err(|_| bad())?;
    if !matches!(p.scheme(), "http" | "https")
        || p.host_str().is_none_or(str::is_empty)
        || !p.username().is_empty()
        || p.password().is_some()
        || p.query().is_some()
        || p.fragment().is_some()
    {
        return Err(bad());
    }
    Ok(())
}

/// One search result, normalized.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Place {
    /// Short name (the place's own name, else the first part of the full address).
    pub name: String,
    /// Full address as the server wrote it.
    pub display_name: String,
    pub lat: f64,
    pub lon: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// `[south, west, north, east]` in degrees.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f64; 4]>,
}

/// Why a search gave no results.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// Address search is off (core config `geocoding.enabled`).
    Disabled,
    /// Query too short / long.
    Query(Msg),
    /// Rate limited: try again after this many seconds.
    Busy(u64),
    /// The server failed (timeout, unreachable, HTTP error, unreadable answer).
    Failed(Msg),
}

impl Error {
    pub fn msg(&self) -> Msg {
        match self {
            Error::Disabled => Msg::new("geocode.error.disabled"),
            Error::Query(m) | Error::Failed(m) => m.clone(),
            Error::Busy(s) => Msg::new("geocode.error.rate_limited").p("seconds", *s),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg().en())
    }
}

impl std::error::Error for Error {}

type Key = (String, String, String);
/// (stored at, last used tick, results).
type Entry = (Instant, u64, Vec<Place>);

/// Rate limiter + cache. [`Geocoder::global`] in the hub; tests make their own.
pub struct Geocoder {
    /// Base URL → when its next request may start.
    next: Mutex<HashMap<String, Instant>>,
    /// (base URL, language, query) → (stored at, last used, results).
    cache: Mutex<HashMap<Key, Entry>>,
    tick: std::sync::atomic::AtomicU64,
    timeout: Duration,
    /// Guarded clients: [public only, local addresses allowed].
    client: [OnceLock<reqwest::Client>; 2],
}

impl Default for Geocoder {
    fn default() -> Self {
        Self::with_timeout(TIMEOUT)
    }
}

impl Geocoder {
    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            next: Mutex::new(HashMap::new()),
            cache: Mutex::new(HashMap::new()),
            tick: Default::default(),
            timeout,
            client: [OnceLock::new(), OnceLock::new()],
        }
    }

    pub fn global() -> &'static Geocoder {
        static G: OnceLock<Geocoder> = OnceLock::new();
        G.get_or_init(Geocoder::default)
    }

    fn client(&self, allow_local: bool) -> &reqwest::Client {
        self.client[usize::from(allow_local)].get_or_init(|| {
            let b = crate::net_guard::builder(allow_local)
                .timeout(self.timeout)
                .connect_timeout(self.timeout.min(Duration::from_secs(5)))
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(user_agent());
            crate::integrations::http_client(b, Some(self.timeout))
        })
    }

    /// Search `query` (trimmed, 3–200 chars) with results in `lang` (a locale code).
    pub async fn search(&self, cfg: &Geocoding, query: &str, lang: &str) -> Result<Vec<Place>, Error> {
        if !cfg.enabled {
            return Err(Error::Disabled);
        }
        let q = query.split_whitespace().collect::<Vec<_>>().join(" ");
        let n = q.chars().count();
        if n < MIN_QUERY {
            return Err(Error::Query(Msg::new("geocode.error.query_short").p("min", MIN_QUERY)));
        }
        if n > MAX_QUERY {
            return Err(Error::Query(Msg::new("geocode.error.query_long").p("max", MAX_QUERY)));
        }
        let base = cfg.url.trim().trim_end_matches('/').to_owned();
        if valid_base(&base).is_err() {
            return Err(Error::Failed(Msg::new("geocode.error.bad_url")));
        }
        if let Err(e) = crate::net_guard::check_str(&base, cfg.allow_local) {
            return Err(Error::Failed(crate::i18n::msg_of(&e).cloned().unwrap_or_else(|| Msg::new("geocode.error.bad_url"))));
        }
        let key = (base.clone(), lang.to_owned(), q.to_lowercase());
        if let Some(hit) = self.cached(&key) {
            return Ok(hit);
        }
        self.wait_turn(&base).await?;
        let places = self.fetch(&base, &q, lang, cfg.allow_local).await?;
        self.store(key, places.clone());
        Ok(places)
    }

    fn cached(&self, key: &Key) -> Option<Vec<Place>> {
        let mut c = self.cache.lock();
        let tick = self.tick.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        match c.get_mut(key) {
            Some((at, used, v)) if at.elapsed() < CACHE_TTL => {
                *used = tick;
                Some(v.clone())
            }
            Some(_) => {
                c.remove(key);
                None
            }
            None => None,
        }
    }

    fn store(&self, key: Key, v: Vec<Place>) {
        let mut c = self.cache.lock();
        c.retain(|_, (at, _, _)| at.elapsed() < CACHE_TTL);
        if c.len() >= CACHE_SIZE {
            if let Some(oldest) = c.iter().min_by_key(|(_, (_, used, _))| *used).map(|(k, _)| k.clone()) {
                c.remove(&oldest);
            }
        }
        let tick = self.tick.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        c.insert(key, (Instant::now(), tick, v));
    }

    /// Take the next 1 s slot for `base`, waiting for it (at most [`MAX_WAIT`]).
    async fn wait_turn(&self, base: &str) -> Result<(), Error> {
        let now = Instant::now();
        let slot = {
            let mut next = self.next.lock();
            let slot = next.get(base).copied().filter(|t| *t > now).unwrap_or(now);
            let wait = slot - now;
            if wait > MAX_WAIT {
                return Err(Error::Busy(wait.as_secs_f64().ceil() as u64));
            }
            next.insert(base.to_owned(), slot + INTERVAL);
            slot
        };
        tokio::time::sleep_until(slot.into()).await;
        Ok(())
    }

    async fn fetch(&self, base: &str, q: &str, lang: &str, allow_local: bool) -> Result<Vec<Place>, Error> {
        let fail = |k: &'static str| Error::Failed(Msg::new(k));
        let limit = LIMIT.to_string();
        let req = self.client(allow_local).get(format!("{base}/search")).query(&[
            ("q", q),
            ("format", "jsonv2"),
            ("limit", limit.as_str()),
            ("accept-language", lang),
        ]);
        let mut res = req.send().await.map_err(|e| match crate::net_guard::msg_in(&e) {
            Some(m) => Error::Failed(m),
            None if e.is_timeout() => fail("geocode.error.timeout"),
            None => fail("geocode.error.unreachable"),
        })?;
        if !res.status().is_success() {
            let status = res.status().as_u16();
            return Err(if status == 429 {
                Error::Busy(INTERVAL.as_secs().max(1))
            } else {
                Error::Failed(Msg::new("geocode.error.server").p("status", status))
            });
        }
        let mut body = Vec::new();
        loop {
            match res.chunk().await {
                Ok(Some(c)) => {
                    body.extend_from_slice(&c);
                    if body.len() > MAX_BODY {
                        return Err(fail("geocode.error.bad_response"));
                    }
                }
                Ok(None) => break,
                Err(e) => return Err(if e.is_timeout() { fail("geocode.error.timeout") } else { fail("geocode.error.unreachable") }),
            }
        }
        let v: Value = serde_json::from_slice(&body).map_err(|_| fail("geocode.error.bad_response"))?;
        parse(&v).ok_or_else(|| fail("geocode.error.bad_response"))
    }
}

/// `Alfred-hub/<version>`: names the app as Nominatim asks, nothing about the home or its people.
pub fn user_agent() -> String {
    format!("Alfred-hub/{}", env!("CARGO_PKG_VERSION"))
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::String(s) => s.trim().parse().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// Nominatim `jsonv2` array → places (entries without valid coordinates skipped).
pub fn parse(v: &Value) -> Option<Vec<Place>> {
    let arr = v.as_array()?;
    Some(
        arr.iter()
            .filter_map(|r| {
                let lat = num(r.get("lat")?)?;
                let lon = num(r.get("lon")?)?;
                if !lat.is_finite() || !lon.is_finite() || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
                    return None;
                }
                let display_name: String = r.get("display_name").and_then(Value::as_str).unwrap_or_default().chars().take(500).collect();
                let own = r.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                let name: String = own.or_else(|| display_name.split(',').next().map(str::trim)).unwrap_or_default().chars().take(100).collect();
                let kind = ["addresstype", "type", "category"]
                    .iter()
                    .find_map(|k| r.get(*k).and_then(Value::as_str))
                    .filter(|s| !s.is_empty() && s.len() <= 40)
                    .map(str::to_owned);
                // Nominatim: boundingbox = [south, north, west, east] as strings.
                let bbox = r.get("boundingbox").and_then(Value::as_array).filter(|b| b.len() == 4).and_then(|b| {
                    let f: Vec<f64> = b.iter().filter_map(num).collect();
                    (f.len() == 4).then(|| [f[0], f[2], f[1], f[3]])
                });
                Some(Place { name, display_name, lat, lon, kind, bbox })
            })
            .collect(),
    )
}

/// Test helper: a fake Nominatim on 127.0.0.1 (never the real one).
#[cfg(test)]
pub(crate) mod testing {
    use parking_lot::Mutex;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Fake Nominatim on 127.0.0.1: records each request head; answers `body` after `delay`.
    pub(crate) async fn fake(status: u16, body: &'static str, delay: Duration) -> (String, Arc<Mutex<Vec<String>>>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = l.accept().await else { return };
                let seen = s2.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let mut got = 0;
                    while !String::from_utf8_lossy(&buf[..got]).contains("\r\n\r\n") {
                        match sock.read(&mut buf[got..]).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => got += n,
                        }
                    }
                    seen.lock().push(String::from_utf8_lossy(&buf[..got]).into_owned());
                    tokio::time::sleep(delay).await;
                    let resp =
                        format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), seen)
    }
}

#[cfg(test)]
mod tests {
    use super::testing::fake;
    use super::*;
    use serde_json::json;
    use std::sync::Arc;

    const ONE: &str = r#"[{"lat":"44.4268","lon":"26.1025","name":"Bucharest","display_name":"Bucharest, Romania","addresstype":"city","boundingbox":["44.33","44.54","25.96","26.23"]},{"lat":"x","lon":"1","display_name":"bad"},{"lat":"48.1","lon":"11.5","name":"","display_name":"Marienplatz 1, Munich, Germany","type":"house"}]"#;

    fn on(url: &str) -> Geocoding {
        Geocoding { enabled: true, url: url.into(), allow_local: true }
    }

    /// SSRF guard (#49): a local server only with "Allow local network addresses".
    #[tokio::test]
    async fn local_server_needs_opt_in() {
        let (url, seen) = fake(200, ONE, Duration::ZERO).await;
        let g = Geocoder::default();
        let public_only = Geocoding { allow_local: false, ..on(&url) };
        assert!(matches!(g.search(&public_only, "Bucharest", "en").await, Err(Error::Failed(m)) if m.key == "net.error.local_blocked"));
        let by_name = Geocoding { allow_local: false, ..on(&url.replace("127.0.0.1", "localhost")) };
        assert!(matches!(g.search(&by_name, "Bucharest", "en").await, Err(Error::Failed(m)) if m.key == "net.error.local_blocked"));
        assert!(seen.lock().is_empty());
        let meta = Geocoding { enabled: true, url: "http://169.254.169.254".into(), allow_local: true };
        assert!(matches!(g.search(&meta, "Bucharest", "en").await, Err(Error::Failed(m)) if m.key == "net.error.never"));
        let mut lan = Geocoding { enabled: true, url: "http://192.168.1.5:8080".into(), allow_local: false };
        assert!(lan.normalize().is_err(), "saving a local URL without the opt-in is refused");
        lan.allow_local = true;
        assert!(lan.normalize().is_ok());
        assert!(Geocoding::default().normalize().is_ok(), "public default");
    }

    #[tokio::test]
    async fn search_passes_query_lang_and_generic_agent() {
        let (url, seen) = fake(200, ONE, Duration::ZERO).await;
        let g = Geocoder::default();
        let r = g.search(&on(&url), "  Bucharest   centre ", "uk").await.unwrap();
        assert_eq!(r.len(), 2, "invalid entry skipped: {r:?}");
        assert_eq!(r[0].name, "Bucharest");
        assert_eq!((r[0].lat, r[0].lon), (44.4268, 26.1025));
        assert_eq!(r[0].kind.as_deref(), Some("city"));
        assert_eq!(r[0].bbox, Some([44.33, 25.96, 44.54, 26.23]));
        assert_eq!(r[1].name, "Marienplatz 1", "short name from display_name");
        let req = seen.lock()[0].clone();
        let line = req.lines().next().unwrap();
        assert!(line.starts_with("GET /search?"), "{line}");
        assert!(line.contains("q=Bucharest+centre") || line.contains("q=Bucharest%20centre"), "{line}");
        assert!(line.contains("format=jsonv2") && line.contains("limit=5") && line.contains("accept-language=uk"), "{line}");
        assert!(!line.contains("viewbox") && !line.contains("email"), "no bias / contact: {line}");
        let ua = req.lines().find(|l| l.to_ascii_lowercase().starts_with("user-agent:")).unwrap();
        assert_eq!(ua.split_once(':').unwrap().1.trim(), format!("Alfred-hub/{}", env!("CARGO_PKG_VERSION")));
        assert!(!req.to_ascii_lowercase().contains("cookie") && !req.to_ascii_lowercase().contains("authorization"));
    }

    #[tokio::test]
    async fn cache_hit_skips_the_server() {
        let (url, seen) = fake(200, ONE, Duration::ZERO).await;
        let g = Geocoder::default();
        let a = g.search(&on(&url), "Bucharest", "en").await.unwrap();
        let b = g.search(&on(&url), "bucharest ", "en").await.unwrap();
        assert_eq!(a, b);
        assert_eq!(seen.lock().len(), 1, "second search served from cache");
        // Another language is another entry.
        g.search(&on(&url), "Bucharest", "ro").await.unwrap();
        assert_eq!(seen.lock().len(), 2);
    }

    #[tokio::test]
    async fn rate_limit_queues_then_refuses() {
        let (url, seen) = fake(200, "[]", Duration::ZERO).await;
        let g = Arc::new(Geocoder::default());
        let start = Instant::now();
        let mut tasks = Vec::new();
        for i in 0..5 {
            let (g, cfg) = (g.clone(), on(&url));
            tasks.push(tokio::spawn(async move { (g.search(&cfg, &format!("query {i}"), "en").await, Instant::now()) }));
        }
        let mut ok = Vec::new();
        let mut busy = 0;
        for t in tasks {
            match t.await.unwrap() {
                (Ok(_), at) => ok.push(at - start),
                (Err(Error::Busy(s)), _) => {
                    assert!(s >= 1);
                    busy += 1
                }
                (Err(e), _) => panic!("{e}"),
            }
        }
        // Slots at 0, 1 and 2 s are taken; later ones would wait > 2 s.
        assert_eq!(ok.len(), 3, "{ok:?}");
        assert_eq!(busy, 2);
        assert_eq!(seen.lock().len(), 3);
        ok.sort();
        assert!(ok[2] >= Duration::from_millis(1900), "≤ 1 request/s: {ok:?}");
        assert_eq!(Error::Busy(2).msg().key, "geocode.error.rate_limited");
    }

    #[tokio::test]
    async fn disabled_short_long_bad_url() {
        let g = Geocoder::default();
        let off = Geocoding::default();
        assert!(!off.enabled, "off by default");
        assert_eq!(g.search(&off, "Bucharest", "en").await, Err(Error::Disabled));
        assert!(matches!(g.search(&on("http://127.0.0.1:9"), "ab", "en").await, Err(Error::Query(m)) if m.key == "geocode.error.query_short"));
        assert!(matches!(g.search(&on("http://127.0.0.1:9"), &"x".repeat(201), "en").await, Err(Error::Query(m)) if m.key == "geocode.error.query_long"));
        assert!(matches!(g.search(&on("ftp://example.org"), "Bucharest", "en").await, Err(Error::Failed(m)) if m.key == "geocode.error.bad_url"));
        for bad in [
            "ftp://x.org",
            "nominatim.org",
            "https://u:p@x.org",
            "https://x.org/?q=1",
            "https://x.org/#a",
            "https://",
            "https://x.org/a b",
            "javascript:alert(1)",
        ] {
            assert!(Geocoding { enabled: true, url: bad.into(), allow_local: true }.normalize().is_err(), "{bad}");
        }
        let mut ok = Geocoding { enabled: true, url: " https://geo.example.org/nominatim/ ".into(), allow_local: false };
        ok.normalize().unwrap();
        assert_eq!(ok.url, "https://geo.example.org/nominatim");
        assert!(Geocoding { enabled: false, url: "http://192.168.1.5:8080".into(), allow_local: true }.normalize().is_ok());
    }

    #[tokio::test]
    async fn timeout_unreachable_server_error_bad_json() {
        let (slow, _) = fake(200, "[]", Duration::from_secs(5)).await;
        let g = Geocoder::with_timeout(Duration::from_millis(300));
        assert!(matches!(g.search(&on(&slow), "Bucharest", "en").await, Err(Error::Failed(m)) if m.key == "geocode.error.timeout"));
        let (err, _) = fake(503, "{}", Duration::ZERO).await;
        let r = Geocoder::default().search(&on(&err), "Bucharest", "en").await;
        assert!(matches!(&r, Err(Error::Failed(m)) if m.key == "geocode.error.server" && m.params["status"] == json!(503)), "{r:?}");
        let (junk, _) = fake(200, "<html>", Duration::ZERO).await;
        assert!(matches!(Geocoder::default().search(&on(&junk), "Bucharest", "en").await, Err(Error::Failed(m)) if m.key == "geocode.error.bad_response"));
        // Nothing listens on port 9 here.
        assert!(
            matches!(Geocoder::default().search(&on("http://127.0.0.1:9"), "Bucharest", "en").await, Err(Error::Failed(m)) if m.key == "geocode.error.unreachable" || m.key == "geocode.error.timeout")
        );
    }
}
