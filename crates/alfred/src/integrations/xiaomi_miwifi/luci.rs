//! MiWiFi local "luci" HTTP API (stock Xiaomi router firmware).
//!
//! Protocol, as implemented by Home Assistant's `xiaomi` device tracker and
//! the community `dmamontov/hass-miwifi` client:
//!
//! - login: `POST /cgi-bin/luci/api/xqsystem/login`, form `username=admin`,
//!   `logtype=2`, `nonce=0_<mac>_<unix>_<rand>`,
//!   `password=H(nonce + H(password + KEY))` with H = SHA-1 (older firmware)
//!   or SHA-256 (newer firmware), hex encoded. Answer `{"code":0,"token":…}`.
//! - every other call: `GET /cgi-bin/luci/;stok=<token>/api/<path>`, answer
//!   `{"code":0,…}`; an expired session answers code 401 / "Invalid token".
//!
//! The admin password and the `stok` token are never logged: errors are built
//! from status codes only (reqwest errors are stripped of their URL, which
//! carries the token).

use anyhow::Result;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Public salt baked into the router's web UI (`CLIENT_PUBLIC_KEY` in hass-miwifi).
pub const KEY: &str = "a2ffa5c9be07488bbb04a3a47d3c5f6a";
pub const USERNAME: &str = "admin";
pub const LOGIN_TYPE: &str = "2";
pub const NONCE_TYPE: &str = "0";

pub const P_DEVICE_LIST: &str = "misystem/devicelist";
pub const P_WIFI_CLIENTS: &str = "xqnetwork/wifi_connect_devices";
pub const P_WAN_INFO: &str = "xqnetwork/wan_info";
pub const P_INIT_INFO: &str = "xqsystem/init_info";

/// Password hash function of the login.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Hash {
    Sha1,
    Sha256,
}

impl Hash {
    pub fn as_str(self) -> &'static str {
        match self {
            Hash::Sha1 => "sha1",
            Hash::Sha256 => "sha256",
        }
    }
    pub fn hex(self, s: &str) -> String {
        use sha1::Digest as _;
        match self {
            Hash::Sha1 => hex::encode(sha1::Sha1::digest(s.as_bytes())),
            Hash::Sha256 => hex::encode(sha2::Sha256::digest(s.as_bytes())),
        }
    }
}

/// `encryption` option: fixed, or auto (SHA-1 first, SHA-256 on rejection; the
/// working one is remembered).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Fixed(Hash),
}

impl Mode {
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(str::to_ascii_lowercase).as_deref() {
            Some("sha1") => Mode::Fixed(Hash::Sha1),
            Some("sha256") => Mode::Fixed(Hash::Sha256),
            _ => Mode::Auto,
        }
    }
}

/// `H(nonce + H(password + KEY))`.
pub fn password_hash(h: Hash, nonce: &str, password: &str) -> String {
    h.hex(&format!("{nonce}{}", h.hex(&format!("{password}{KEY}"))))
}

/// `0_<mac>_<unix seconds>_<0..999>` (the web UI uses the client's MAC).
pub fn nonce(mac: &str, unix: i64, rand: u32) -> String {
    format!("{NONCE_TYPE}_{mac}_{unix}_{}", rand % 1000)
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum LuciError {
    #[error("the router rejected the admin password")]
    Auth,
    #[error("session expired")]
    TokenExpired,
    #[error("login paused after failed attempts (retry in {0} s) to avoid locking the router admin")]
    RateLimited(u64),
    #[error("router unreachable: {0}")]
    Connection(String),
    #[error("router error {code}: {msg}")]
    Api { code: i64, msg: String },
    #[error("unexpected router response: {0}")]
    Parse(String),
}

/// Lenient integer: `1`, `"1"`.
pub fn int(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
}

/// Classify a luci JSON answer (HTTP status already OK-ish).
pub fn classify(status: u16, body: &Value) -> Result<(), LuciError> {
    if status == 401 || status == 403 {
        return Err(LuciError::TokenExpired);
    }
    let msg = body.get("msg").and_then(Value::as_str).unwrap_or_default();
    let code = body.get("code").and_then(int);
    if code == Some(401) || msg.to_ascii_lowercase().contains("invalid token") {
        return Err(LuciError::TokenExpired);
    }
    if !(200..300).contains(&status) {
        return Err(LuciError::Connection(format!("HTTP {status}")));
    }
    match code {
        Some(0) => Ok(()),
        Some(c) => Err(LuciError::Api { code: c, msg: msg.chars().take(120).collect() }),
        None => Err(LuciError::Parse("no code field".into())),
    }
}

// ------------------------------------------------------------- login limiter

/// Failed-login budget per router, shared by every client in the process
/// (entry reloads cannot reset it): at most `max` failed attempts per `window`.
pub struct LoginGate {
    fails: VecDeque<Instant>,
    max: usize,
    window: Duration,
}

impl LoginGate {
    pub fn new(max: usize, window: Duration) -> Self {
        Self { fails: VecDeque::new(), max, window }
    }
    /// Ok when an attempt is allowed now, else the wait.
    pub fn try_attempt(&mut self, now: Instant) -> Result<(), Duration> {
        while self.fails.front().is_some_and(|t| now.duration_since(*t) >= self.window) {
            self.fails.pop_front();
        }
        if self.fails.len() >= self.max {
            let oldest = *self.fails.front().expect("non-empty");
            return Err(self.window.saturating_sub(now.duration_since(oldest)).max(Duration::from_secs(1)));
        }
        Ok(())
    }
    pub fn failed(&mut self, now: Instant) {
        self.fails.push_back(now);
    }
    pub fn succeeded(&mut self) {
        self.fails.clear();
    }
}

pub const LOGIN_MAX_FAILS: usize = 3;
pub const LOGIN_WINDOW: Duration = Duration::from_secs(15 * 60);

static GATES: Lazy<Mutex<HashMap<String, LoginGate>>> = Lazy::new(|| Mutex::new(HashMap::new()));

fn gate<R>(base: &str, f: impl FnOnce(&mut LoginGate) -> R) -> R {
    let mut g = GATES.lock();
    f(g.entry(base.to_owned()).or_insert_with(|| LoginGate::new(LOGIN_MAX_FAILS, LOGIN_WINDOW)))
}

/// Router error code for a rejected login nonce (replayed / not newer than the last one).
pub const CODE_INVALID_NONCE: i64 = 1582;

/// Last nonce timestamp per router. The router rejects a nonce whose time is not newer than the
/// previous login's from the same device id (error 1582), so two logins in one second (SHA-1 then
/// SHA-256 in auto mode, or setup followed by the entry's first login) must be spaced out.
static LAST_NONCE: Lazy<Mutex<HashMap<String, i64>>> = Lazy::new(|| Mutex::new(HashMap::new()));

/// A nonce timestamp strictly newer than the last one used for `base`, and how long to wait for it.
fn next_nonce_time(base: &str, now: i64) -> (i64, u64) {
    let mut m = LAST_NONCE.lock();
    let last = m.get(base).copied().unwrap_or(i64::MIN);
    let t = now.max(last.saturating_add(1));
    m.insert(base.to_owned(), t);
    (t, (t - now).max(0) as u64)
}

/// `newEncryptMode` of the unauthenticated `xqsystem/init_info`: 1 = SHA-256, 0 = SHA-1.
pub fn parse_encrypt_mode(v: &Value) -> Option<Hash> {
    match v.get("newEncryptMode").and_then(int) {
        Some(1) => Some(Hash::Sha256),
        Some(0) => Some(Hash::Sha1),
        _ => None,
    }
}

// -------------------------------------------------------------------- client

pub struct Luci {
    base: String,
    password: String,
    mode: Mode,
    client: reqwest::Client,
    nonce_mac: String,
    token: Mutex<Option<String>>,
    hash: Mutex<Option<Hash>>,
}

impl std::fmt::Debug for Luci {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Luci").field("base", &self.base).field("mode", &self.mode).field("logged_in", &self.token.lock().is_some()).finish_non_exhaustive()
    }
}

fn conn_err(e: reqwest::Error) -> LuciError {
    let e = e.without_url();
    let kind = if e.is_timeout() {
        "timeout"
    } else if e.is_connect() {
        "connection failed"
    } else if e.is_decode() {
        return LuciError::Parse("not JSON".into());
    } else {
        "request failed"
    };
    LuciError::Connection(kind.into())
}

impl Luci {
    /// `host` is `ip` or `ip:port` (plain HTTP, like the router's web UI).
    pub fn new(host: &str, password: &str, mode: Mode, known: Option<Hash>, nonce_mac: &str, timeout: Duration) -> Self {
        let client = reqwest::Client::builder().timeout(timeout).connect_timeout(timeout.min(Duration::from_secs(5))).redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default();
        let hash = match mode {
            Mode::Fixed(h) => Some(h),
            Mode::Auto => known,
        };
        Self { base: format!("http://{host}"), password: password.to_owned(), mode, client, nonce_mac: nonce_mac.to_owned(), token: Mutex::new(None), hash: Mutex::new(hash) }
    }

    /// Hash in use (after a successful login, or configured).
    pub fn hash(&self) -> Option<Hash> {
        *self.hash.lock()
    }
    pub fn logged_in(&self) -> bool {
        self.token.lock().is_some()
    }

    async fn login_once(&self, h: Hash) -> Result<String, LuciError> {
        if let Err(wait) = gate(&self.base, |g| g.try_attempt(Instant::now())) {
            return Err(LuciError::RateLimited(wait.as_secs().max(1)));
        }
        let (t, wait) = next_nonce_time(&self.base, chrono::Utc::now().timestamp());
        if wait > 0 {
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
        let n = nonce(&self.nonce_mac, t, rand::random::<u32>());
        let form = [("username", USERNAME.to_owned()), ("logtype", LOGIN_TYPE.to_owned()), ("password", password_hash(h, &n, &self.password)), ("nonce", n)];
        let r = self.client.post(format!("{}/cgi-bin/luci/api/xqsystem/login", self.base)).form(&form).send().await.map_err(conn_err)?;
        let status = r.status().as_u16();
        let body: Value = r.json().await.unwrap_or(Value::Null);
        let code = body.get("code").and_then(int);
        let token = body.get("token").and_then(Value::as_str).filter(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric()));
        match (code, token) {
            (Some(0), Some(t)) => {
                gate(&self.base, |g| g.succeeded());
                Ok(t.to_owned())
            }
            _ if status == 401 || status == 403 || code == Some(401) => {
                gate(&self.base, |g| g.failed(Instant::now()));
                Err(LuciError::Auth)
            }
            _ if !(200..300).contains(&status) => Err(LuciError::Connection(format!("HTTP {status}"))),
            // Not a password problem: the next login with a newer nonce can succeed.
            _ if code == Some(CODE_INVALID_NONCE) => Err(LuciError::Api { code: CODE_INVALID_NONCE, msg: "Invalid nonce".into() }),
            _ => {
                // Unknown refusal: count it like a wrong password (protect the admin lock-out).
                gate(&self.base, |g| g.failed(Instant::now()));
                Err(LuciError::Api { code: code.unwrap_or(-1), msg: body.get("msg").and_then(Value::as_str).unwrap_or("login refused").chars().take(120).collect() })
            }
        }
    }

    /// The hash the router announces before login (`newEncryptMode`), if it says.
    async fn probe_hash(&self) -> Option<Hash> {
        let r = self.client.get(format!("{}/cgi-bin/luci/api/xqsystem/init_info", self.base)).send().await.ok()?;
        parse_encrypt_mode(&r.json::<Value>().await.ok()?)
    }

    /// Log in. In auto mode the router's announced hash goes first (one attempt when it says),
    /// else SHA-1 then SHA-256. A rejected nonce is retried once with a newer one.
    pub async fn login(&self) -> Result<Hash, LuciError> {
        let order: Vec<Hash> = match (self.mode, self.hash()) {
            (Mode::Fixed(h), _) | (Mode::Auto, Some(h)) => vec![h],
            (Mode::Auto, None) => match self.probe_hash().await {
                Some(h) => vec![h],
                None => vec![Hash::Sha1, Hash::Sha256],
            },
        };
        let mut last = LuciError::Auth;
        for h in order {
            let mut r = self.login_once(h).await;
            if matches!(r, Err(LuciError::Api { code: CODE_INVALID_NONCE, .. })) {
                r = self.login_once(h).await;
            }
            match r {
                Ok(t) => {
                    *self.token.lock() = Some(t);
                    *self.hash.lock() = Some(h);
                    return Ok(h);
                }
                Err(LuciError::Auth) => last = LuciError::Auth,
                Err(e) => return Err(e),
            }
        }
        // A remembered hash that stopped working (firmware update): retry auto next time.
        if self.mode == Mode::Auto {
            *self.hash.lock() = None;
        }
        Err(last)
    }

    async fn get_once(&self, path: &str) -> Result<Value, LuciError> {
        let tok = self.token.lock().clone().ok_or(LuciError::TokenExpired)?;
        let r = self.client.get(format!("{}/cgi-bin/luci/;stok={tok}/api/{path}", self.base)).send().await.map_err(conn_err)?;
        let status = r.status().as_u16();
        let body: Value = match r.json().await {
            Ok(v) => v,
            Err(_) if status == 401 || status == 403 => Value::Null,
            Err(_) => return Err(if (200..300).contains(&status) { LuciError::Parse("not JSON".into()) } else { LuciError::Connection(format!("HTTP {status}")) }),
        };
        classify(status, &body)?;
        Ok(body)
    }

    /// Authenticated GET; logs in when needed and once more when the session expired.
    pub async fn get(&self, path: &str) -> Result<Value, LuciError> {
        if !self.logged_in() {
            self.login().await?;
        }
        match self.get_once(path).await {
            Err(LuciError::TokenExpired) => {
                *self.token.lock() = None;
                self.login().await?;
                self.get_once(path).await
            }
            r => r,
        }
    }
}

// ------------------------------------------------------------------- parsing

/// How a client is attached (`type` of `misystem/devicelist`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conn {
    Wired,
    Wifi24,
    Wifi5,
    Guest,
    Wifi5Game,
    Unknown,
}

impl Conn {
    pub fn from_type(t: Option<i64>) -> Self {
        match t {
            Some(0) => Conn::Wired,
            Some(1) => Conn::Wifi24,
            Some(2) => Conn::Wifi5,
            Some(3) => Conn::Guest,
            Some(6) => Conn::Wifi5Game,
            _ => Conn::Unknown,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Conn::Wired => "wired",
            Conn::Wifi24 => "2.4 GHz",
            Conn::Wifi5 => "5 GHz",
            Conn::Guest => "guest Wi-Fi",
            Conn::Wifi5Game => "5 GHz (game)",
            Conn::Unknown => "unknown",
        }
    }
    pub fn is_wifi(self) -> bool {
        matches!(self, Conn::Wifi24 | Conn::Wifi5 | Conn::Guest | Conn::Wifi5Game)
    }
}

/// One router client.
#[derive(Debug, Clone, PartialEq)]
pub struct Client {
    /// Lower-case `aa:bb:cc:dd:ee:ff`.
    pub mac: String,
    pub name: String,
    pub ip: Option<String>,
    pub online: bool,
    pub conn: Conn,
    pub signal: Option<i64>,
    /// Seconds connected (the router's `online` counter), when reported.
    pub connected_s: Option<u64>,
    /// Mesh node / repeater itself.
    pub is_ap: bool,
}

/// `misystem/devicelist` → clients (entries without a valid MAC are skipped).
pub fn parse_device_list(v: &Value) -> Result<Vec<Client>, LuciError> {
    let list = v.get("list").and_then(Value::as_array).ok_or_else(|| LuciError::Parse("devicelist without list".into()))?;
    let mut out = vec![];
    for d in list {
        let Some(mac) = d.get("mac").and_then(Value::as_str).and_then(crate::integrations::tvcommon::norm_mac) else { continue };
        let name = ["name", "oname"].iter().filter_map(|k| d.get(*k).and_then(Value::as_str)).map(str::trim).find(|s| !s.is_empty()).unwrap_or(&mac).chars().take(64).collect();
        let ip0 = d.get("ip").and_then(Value::as_array).and_then(|a| a.first());
        let ip = ip0.and_then(|i| i.get("ip")).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        let connected_s = ip0.and_then(|i| i.get("online")).or_else(|| d.get("statistics").and_then(|s| s.get("online"))).and_then(int).and_then(|n| u64::try_from(n).ok());
        out.push(Client {
            mac,
            name,
            ip,
            online: d.get("online").and_then(int).is_none_or(|o| o == 1),
            conn: Conn::from_type(d.get("type").and_then(int)),
            signal: None,
            connected_s,
            is_ap: d.get("isap").and_then(int).is_some_and(|x| x != 0),
        });
    }
    Ok(out)
}

/// `xqnetwork/wifi_connect_devices` → (mac, signal, wifiIndex).
pub fn parse_wifi_clients(v: &Value) -> Vec<(String, Option<i64>, Option<i64>)> {
    v.get("list")
        .and_then(Value::as_array)
        .map(|l| l.iter().filter_map(|d| Some((d.get("mac").and_then(Value::as_str).and_then(crate::integrations::tvcommon::norm_mac)?, d.get("signal").and_then(int), d.get("wifiIndex").and_then(int)))).collect())
        .unwrap_or_default()
}

/// Merge signal strength (and the band when the device list lacks it).
pub fn merge_wifi(clients: &mut [Client], wifi: &[(String, Option<i64>, Option<i64>)]) {
    for c in clients.iter_mut() {
        if let Some((_, sig, idx)) = wifi.iter().find(|w| w.0 == c.mac) {
            c.signal = *sig;
            if c.conn == Conn::Unknown {
                // hass-miwifi: wifiIndex 3 is the game band (type 6).
                c.conn = Conn::from_type(idx.map(|i| if i == 3 { 6 } else { i }));
            }
        }
    }
}

/// `xqnetwork/wan_info` → WAN link up.
pub fn parse_wan_up(v: &Value) -> Option<bool> {
    let info = v.get("info")?;
    info.get("link").and_then(int).or_else(|| info.get("status").and_then(int)).map(|x| x == 1)
}

/// `xqsystem/init_info` → (model, hardware, firmware).
pub fn parse_init_info(v: &Value) -> (Option<String>, Option<String>, Option<String>) {
    let s = |k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    (s("model").or_else(|| s("routername")), s("hardware"), s("romversion"))
}
