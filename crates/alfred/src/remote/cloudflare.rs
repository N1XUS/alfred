//! Cloudflare Tunnel: the hub supervises a locally installed `cloudflared`
//! (remotely-managed tunnel, token mode). See docs/cloudflare-tunnel.md.
//!
//! - The hub never downloads cloudflared; it looks for it on `PATH` (or a configured path).
//! - The tunnel token is a write-only secret: passed to the child via `TUNNEL_TOKEN`
//!   (never argv, so it is not visible in `ps`), never returned by the API, scrubbed
//!   from captured log lines.
//! - Status comes from cloudflared's metrics server (`/ready`, `/metrics` on a random
//!   127.0.0.1 port) with the log lines as fallback.

use crate::core::{Attributes, Context, Hub};
use crate::i18n::{self, Msg};
use anyhow::Result;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU16, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::task::JoinHandle;

/// Connectivity entity: `on` while at least one tunnel connection is registered.
pub const ENTITY: &str = "binary_sensor.remote_tunnel";
/// A repair is raised when the tunnel is enabled but not connected for this long.
pub const REPAIR_AFTER_MIN: i64 = 5;
const K: &str = "remote/cloudflare";
const LOG_LINES: usize = 80;
const LINE_MAX: usize = 400;
const REDACTED: &str = "[redacted]";
/// A pending "test from outside" nonce is answered for this long.
const NONCE_TTL: Duration = Duration::from_secs(60);
/// The tunnel page warns about a misrouted origin for this long after the last such request.
const MISROUTED_FOR_S: i64 = 15 * 60;

/// Marks requests that arrived on the tunnel origin listener (`http.tunnel_port`, loopback):
/// the only place `CF-Connecting-IP` is trusted (#54).
#[derive(Debug, Clone, Copy)]
pub struct TunnelOrigin;

/// The hub's router as served on the tunnel origin listener.
pub fn origin_app(app: axum::Router) -> axum::Router {
    app.layer(axum::Extension(TunnelOrigin))
}

/// Serve the tunnel origin listener (bind it to 127.0.0.1 only) until `shutdown`.
pub async fn serve_origin(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, origin_app(app).into_make_service_with_connect_info::<std::net::SocketAddr>()).with_graceful_shutdown(shutdown).await
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Stored {
    enabled: bool,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    public_url: Option<String>,
    #[serde(default)]
    binary_path: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    NotInstalled,
    Stopped,
    Connecting,
    Connected,
    Error,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::NotInstalled => "not_installed",
            Phase::Stopped => "stopped",
            Phase::Connecting => "connecting",
            Phase::Connected => "connected",
            Phase::Error => "error",
        }
    }
}

/// Supervisor timings (tests shorten them).
#[derive(Debug, Clone)]
pub struct Tuning {
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// How often `/ready` is polled.
    pub poll: Duration,
    /// A run lasting this long resets the backoff.
    pub stable_after: Duration,
    /// How often a missing binary is looked for again.
    pub recheck_missing: Duration,
    /// Directories searched for `cloudflared` (default: `PATH` + /usr/local/bin, /usr/bin).
    pub search_path: Option<Vec<PathBuf>>,
    /// Fixed metrics port instead of a random free one (tests: a fake metrics server).
    pub metrics_port: Option<u16>,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            backoff_min: Duration::from_secs(2),
            backoff_max: Duration::from_secs(120),
            poll: Duration::from_secs(5),
            stable_after: Duration::from_secs(120),
            recheck_missing: Duration::from_secs(60),
            search_path: None,
            metrics_port: None,
        }
    }
}

#[derive(Debug, Default)]
struct Live {
    phase: Option<Phase>,
    /// From `/ready` (authoritative when reachable).
    ready_connections: Option<u32>,
    /// Connection indexes registered according to the log.
    log_conns: BTreeSet<u32>,
    last_error: Option<String>,
    down_since: Option<DateTime<Utc>>,
    connected_since: Option<DateTime<Utc>>,
    logs: VecDeque<String>,
    restarts: u32,
    binary: Option<String>,
    version: Option<String>,
    nonce: Option<(String, Instant)>,
}

impl Live {
    fn connections(&self) -> u32 {
        self.ready_connections.unwrap_or(self.log_conns.len() as u32)
    }
}

pub struct Cloudflared {
    hub: Arc<Hub>,
    tuning: Tuning,
    live: Mutex<Live>,
    task: Mutex<Option<JoinHandle<()>>>,
    generation: AtomicU64,
    /// Cached `enabled` (read on every request for the client IP).
    enabled: AtomicBool,
    http: reqwest::Client,
    /// Port of the tunnel origin listener (0 = not listening).
    origin_port: AtomicU16,
    /// Unix time of the last `CF-Connecting-IP` request from loopback on another listener.
    misrouted_at: AtomicI64,
}

impl Cloudflared {
    pub fn new(hub: Arc<Hub>) -> Arc<Self> {
        Self::with_tuning(hub, Tuning::default())
    }

    pub fn with_tuning(hub: Arc<Hub>, tuning: Tuning) -> Arc<Self> {
        let enabled: bool = hub.storage.get::<Stored>(K).ok().flatten().is_some_and(|s| s.enabled);
        let http =
            reqwest::Client::builder().timeout(Duration::from_secs(3)).no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default();
        Arc::new(Self {
            hub,
            tuning,
            live: Mutex::new(Live::default()),
            task: Mutex::new(None),
            generation: AtomicU64::new(0),
            enabled: AtomicBool::new(enabled),
            http,
            origin_port: AtomicU16::new(0),
            misrouted_at: AtomicI64::new(0),
        })
    }

    /// The tunnel origin listener is up on `127.0.0.1:port` (main.rs).
    pub fn set_origin_port(&self, port: u16) {
        self.origin_port.store(port, Ordering::Relaxed);
    }

    /// A request with `CF-Connecting-IP` reached another listener from loopback while the tunnel
    /// is on: cloudflared most likely still points at the main port (header not trusted there).
    pub fn note_misrouted(&self) {
        self.misrouted_at.store(Utc::now().timestamp(), Ordering::Relaxed);
    }

    fn misrouted(&self) -> bool {
        let at = self.misrouted_at.load(Ordering::Relaxed);
        at != 0 && Utc::now().timestamp() - at < MISROUTED_FOR_S
    }

    fn stored(&self) -> Stored {
        self.hub.storage.get(K).ok().flatten().unwrap_or_default()
    }

    /// The tunnel is configured on (cloudflared requests are expected on loopback).
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn public_url(&self) -> Option<String> {
        self.stored().public_url
    }

    fn search_dirs(&self) -> Vec<PathBuf> {
        if let Some(d) = &self.tuning.search_path {
            return d.clone();
        }
        let mut v: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        for d in ["/usr/local/bin", "/usr/bin"] {
            if !v.iter().any(|x| x == Path::new(d)) {
                v.push(d.into());
            }
        }
        v
    }

    /// The cloudflared executable to run: the configured path, else the first on the search path.
    pub fn find_binary(&self) -> Option<PathBuf> {
        let s = self.stored();
        if let Some(p) = s.binary_path {
            let p = PathBuf::from(p);
            return is_executable(&p).then_some(p);
        }
        self.search_dirs().into_iter().map(|d| d.join("cloudflared")).find(|p| is_executable(p))
    }

    /// Current status (no token, ever). `logs`: include the recent scrubbed log lines (admins).
    pub fn info(&self, logs: bool) -> Value {
        let s = self.stored();
        let bin = self.find_binary();
        let l = self.live.lock();
        let phase = match l.phase {
            Some(p) => p,
            None if bin.is_none() => Phase::NotInstalled,
            None => Phase::Stopped,
        };
        let mut v = json!({
            "enabled": s.enabled,
            "status": phase.as_str(),
            "connections": l.connections(),
            "installed": bin.is_some(),
            "binary": bin.as_ref().map(|p| p.display().to_string()),
            "binary_path": s.binary_path,
            "version": l.version,
            "token_set": s.token.as_deref().is_some_and(|t| !t.is_empty()),
            "public_url": s.public_url,
            "last_error": l.last_error,
            "down_since": l.down_since,
            "connected_since": l.connected_since,
            "restarts": l.restarts,
            "arch": std::env::consts::ARCH,
            "origin_url": match self.origin_port.load(Ordering::Relaxed) {
                0 => Value::Null,
                p => json!(format!("http://localhost:{p}")),
            },
            "origin_misrouted": s.enabled && self.misrouted(),
        });
        if logs {
            v["logs"] = json!(l.logs.iter().collect::<Vec<_>>());
        }
        v
    }

    /// Short form for `GET /api/remote`, diagnostics and the assistant.
    pub fn summary(&self) -> Value {
        let i = self.info(false);
        json!({ "enabled": i["enabled"], "status": i["status"], "connections": i["connections"], "installed": i["installed"], "public_url": i["public_url"], "last_error": i["last_error"] })
    }

    /// Update the configuration (admin). `token` / `public_url` / `binary_path`:
    /// `None` keeps, `""` clears. Restarts the supervisor.
    pub fn configure(self: &Arc<Self>, enabled: Option<bool>, token: Option<String>, public_url: Option<String>, binary_path: Option<String>) -> Result<Value> {
        let mut s = self.stored();
        if let Some(t) = token {
            s.token = normalize_token(&t)?;
        }
        if let Some(u) = public_url {
            s.public_url = normalize_public_url(&u)?;
        }
        if let Some(p) = binary_path {
            s.binary_path = normalize_binary_path(&p)?;
        }
        if let Some(e) = enabled {
            s.enabled = e;
        }
        if s.enabled && s.token.is_none() {
            return Err(i18n::error(Msg::new("remote.cloudflare.error.token_required")));
        }
        self.hub.storage.set(K, &s)?;
        self.enabled.store(s.enabled, Ordering::Relaxed);
        tracing::info!("cloudflare tunnel: configuration saved (enabled: {})", s.enabled);
        self.start();
        Ok(self.info(true))
    }

    /// (Re)start the supervisor from the stored configuration.
    pub fn start(self: &Arc<Self>) {
        self.stop();
        let gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut l = self.live.lock();
            l.phase = None;
            l.ready_connections = None;
            l.log_conns.clear();
            l.last_error = None;
            l.connected_since = None;
        }
        let me = self.clone();
        *self.task.lock() = Some(tokio::spawn(async move { me.run(gen).await }));
    }

    /// Stop cloudflared (the child is killed when its task is dropped).
    pub fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(t) = self.task.lock().take() {
            t.abort();
        }
    }

    fn current(&self, gen: u64) -> bool {
        self.generation.load(Ordering::SeqCst) == gen
    }

    /// Apply a change to the live state and republish the entity (only for the current run).
    fn update(&self, gen: u64, f: impl FnOnce(&mut Live)) {
        if !self.current(gen) {
            return;
        }
        let (before, after) = {
            let mut l = self.live.lock();
            let before = (l.phase, l.connections(), l.last_error.clone());
            f(&mut l);
            let connected = l.connections() > 0 && matches!(l.phase, Some(Phase::Connecting | Phase::Connected));
            if connected {
                l.phase = Some(Phase::Connected);
                l.down_since = None;
                l.connected_since.get_or_insert_with(Utc::now);
            } else if matches!(l.phase, Some(Phase::Stopped) | None) {
                l.connected_since = None;
                l.down_since = None;
            } else {
                if l.phase == Some(Phase::Connected) {
                    l.phase = Some(Phase::Connecting);
                }
                l.connected_since = None;
                l.down_since.get_or_insert_with(Utc::now);
            }
            (before, (l.phase, l.connections(), l.last_error.clone()))
        };
        if before != after {
            if before.0 != after.0 {
                tracing::info!("cloudflare tunnel: {} ({} connections)", after.0.map(Phase::as_str).unwrap_or("-"), after.1);
            }
            self.publish();
        }
    }

    fn publish(&self) {
        let s = self.stored();
        if !s.enabled {
            if self.hub.states.get(ENTITY).is_some() {
                self.hub.states.remove(ENTITY, Context::new());
            }
            return;
        }
        let (phase, conns, down, err) = {
            let l = self.live.lock();
            (l.phase.unwrap_or(Phase::Connecting), l.connections(), l.down_since, l.last_error.clone())
        };
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!("Cloudflare tunnel"));
        a.insert("device_class".into(), json!("connectivity"));
        a.insert("icon".into(), json!("mdi:cloud-lock-outline"));
        a.insert("enabled".into(), json!(true));
        a.insert("status".into(), json!(phase.as_str()));
        a.insert("connections".into(), json!(conns));
        a.insert("down_since".into(), json!(down));
        a.insert("last_error".into(), json!(err));
        self.hub.set_state(ENTITY, if phase == Phase::Connected { "on" } else { "off" }, a, Context::new());
    }

    async fn run(self: Arc<Self>, gen: u64) {
        let s = self.stored();
        if !s.enabled {
            let bin = self.find_binary();
            self.update(gen, |l| {
                l.phase = Some(if bin.is_some() { Phase::Stopped } else { Phase::NotInstalled });
                l.down_since = None;
            });
            self.publish();
            return;
        }
        let Some(token) = s.token.clone() else {
            self.update(gen, |l| {
                l.phase = Some(Phase::Error);
                l.last_error = Some("no tunnel token configured".into());
            });
            return;
        };
        let mut backoff = self.tuning.backoff_min;
        loop {
            let Some(bin) = self.find_binary() else {
                self.update(gen, |l| {
                    l.phase = Some(Phase::NotInstalled);
                    l.binary = None;
                });
                self.publish();
                tokio::time::sleep(self.tuning.recheck_missing).await;
                continue;
            };
            let started = Instant::now();
            let result = self.run_once(gen, &bin, &token).await;
            if !self.current(gen) {
                return;
            }
            let msg = match result {
                Ok(code) => format!("cloudflared exited ({code})"),
                Err(e) => format!("cloudflared could not start: {}", scrub(&format!("{e:#}"), Some(&token))),
            };
            tracing::warn!("cloudflare tunnel: {msg}");
            self.update(gen, |l| {
                l.phase = Some(Phase::Error);
                l.ready_connections = None;
                l.log_conns.clear();
                l.restarts += 1;
                // Keep a more specific error from the log, else the exit reason.
                if l.last_error.is_none() {
                    l.last_error = Some(msg);
                }
            });
            if started.elapsed() >= self.tuning.stable_after {
                backoff = self.tuning.backoff_min;
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(self.tuning.backoff_max);
        }
    }

    /// One cloudflared process: start, follow logs + metrics until it exits.
    async fn run_once(&self, gen: u64, bin: &Path, token: &str) -> Result<String> {
        let port = match self.tuning.metrics_port {
            Some(p) => p,
            None => free_port()?,
        };
        let mut cmd = tokio::process::Command::new(bin);
        crate::plugins::contain_child(&mut cmd, &std::env::temp_dir());
        // Token through the environment only: argv is world-readable (`ps`, /proc/*/cmdline).
        cmd.args(["tunnel", "--no-autoupdate", "--metrics", &format!("127.0.0.1:{port}"), "run"])
            .env("TUNNEL_TOKEN", token)
            .env("NO_COLOR", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn()?;
        self.update(gen, |l| {
            l.phase = Some(Phase::Connecting);
            l.binary = Some(bin.display().to_string());
            l.ready_connections = None;
            l.log_conns.clear();
            l.last_error = None;
        });
        self.publish();
        // Both streams into one channel; the readers end at EOF (the child exited).
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(64);
        if let Some(o) = child.stdout.take() {
            tokio::spawn(read_lines(BufReader::new(o), tx.clone()));
        }
        if let Some(e) = child.stderr.take() {
            tokio::spawn(read_lines(BufReader::new(e), tx.clone()));
        }
        drop(tx);
        let mut tick = tokio::time::interval(self.tuning.poll);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                st = child.wait() => {
                    // What is left of the output, for the log.
                    while let Ok(Some(line)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
                        self.on_line(gen, &line, token);
                    }
                    let st = st?;
                    return Ok(match st.code() { Some(c) => format!("code {c}"), None => "killed by a signal".into() });
                }
                Some(line) = rx.recv() => self.on_line(gen, &line, token),
                _ = tick.tick() => {
                    let n = self.ready(port).await;
                    self.update(gen, |l| l.ready_connections = n);
                }
            }
        }
    }

    /// Registered connections according to the metrics server (`/ready`, else `/metrics`).
    async fn ready(&self, port: u16) -> Option<u32> {
        let base = format!("http://127.0.0.1:{port}");
        if let Ok(r) = self.http.get(format!("{base}/ready")).send().await {
            if let Ok(v) = r.json::<Value>().await {
                if let Some(n) = v.get("readyConnections").and_then(Value::as_u64) {
                    return Some(n as u32);
                }
            }
        }
        let text = self.http.get(format!("{base}/metrics")).send().await.ok()?.text().await.ok()?;
        parse_metrics(&text)
    }

    fn on_line(&self, gen: u64, raw: &str, token: &str) {
        let line = scrub(raw, Some(token));
        if line.trim().is_empty() {
            return;
        }
        tracing::debug!("cloudflared: {line}");
        let ev = parse_line(&line);
        self.update(gen, |l| {
            if l.logs.len() >= LOG_LINES {
                l.logs.pop_front();
            }
            l.logs.push_back(line.clone());
            match ev {
                LineEvent::Registered(i) => {
                    l.log_conns.insert(i);
                    l.last_error = None;
                }
                LineEvent::Unregistered(i) => {
                    l.log_conns.remove(&i);
                }
                LineEvent::Error(m) => l.last_error = Some(m),
                LineEvent::Version(v) => l.version = Some(v),
                LineEvent::Other => {}
            }
        });
    }

    // ------------------------------------------------------------ test from outside

    /// Request `<public_url>/api/health?tunnel_nonce=…` and check the hub answered with
    /// the same nonce (i.e. the public hostname really reaches this hub).
    pub async fn test_public(&self) -> Result<Value> {
        let Some(base) = self.stored().public_url else {
            return Err(i18n::error(Msg::new("remote.cloudflare.error.no_public_url")));
        };
        // SSRF guard (#49): the tunnel's hostname is public; only a loopback URL (allowed by
        // `normalize_public_url` for testing) may reach this machine.
        let loopback = url::Url::parse(&base).is_ok_and(|u| matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")));
        crate::net_guard::check_str(&base, loopback)?;
        let nonce = hex::encode(rand::random::<[u8; 16]>());
        self.live.lock().nonce = Some((nonce.clone(), Instant::now()));
        let client = crate::net_guard::builder(loopback)
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("alfred-hub-tunnel-check")
            .build()?;
        let started = Instant::now();
        let res = client.get(format!("{base}/api/health?tunnel_nonce={nonce}")).send().await;
        self.live.lock().nonce = None;
        let ms = started.elapsed().as_millis() as u64;
        Ok(match res {
            Err(e) => json!({ "ok": false, "reason": "unreachable", "error": scrub(&e.to_string(), None), "ms": ms }),
            Ok(r) => {
                let status = r.status().as_u16();
                let v: Value = r.json().await.unwrap_or(Value::Null);
                let ok = v.get("tunnel_nonce").and_then(Value::as_str) == Some(nonce.as_str());
                let reason = if ok {
                    "ok"
                } else if status >= 400 {
                    "http_error"
                } else {
                    "other_server"
                };
                json!({ "ok": ok, "reason": reason, "status": status, "via_cloudflare": v.get("via_cloudflare"), "ms": ms })
            }
        })
    }

    /// `/api/health` asks whether `n` is the nonce of a running self-test.
    pub fn answer_nonce(&self, n: &str) -> bool {
        let l = self.live.lock();
        l.nonce.as_ref().is_some_and(|(x, at)| x == n && at.elapsed() < NONCE_TTL)
    }
}

async fn read_lines<R: tokio::io::AsyncBufRead + Unpin>(r: R, tx: tokio::sync::mpsc::Sender<String>) {
    let mut lines = r.lines();
    while let Ok(Some(l)) = lines.next_line().await {
        if tx.send(l).await.is_err() {
            break;
        }
    }
}

fn free_port() -> Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    p.is_file()
}

/// A pasted token: either the bare token or the whole install command
/// (`cloudflared service install <token>` / `… run --token <token>`). `""` clears.
pub fn normalize_token(t: &str) -> Result<Option<String>> {
    let t = t.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let t = t.split_whitespace().last().unwrap_or(t);
    let ok = (32..=4096).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-'));
    if !ok {
        return Err(i18n::error(Msg::new("remote.cloudflare.error.token_invalid")));
    }
    Ok(Some(t.to_owned()))
}

/// `https://host[:port]` (path dropped); `http://` only for localhost. `""` clears.
pub fn normalize_public_url(u: &str) -> Result<Option<String>> {
    let u = u.trim();
    if u.is_empty() {
        return Ok(None);
    }
    let with_scheme = if u.contains("://") { u.to_owned() } else { format!("https://{u}") };
    let bad = || i18n::error(Msg::new("remote.cloudflare.error.url_invalid"));
    let p = url::Url::parse(&with_scheme).map_err(|_| bad())?;
    let host = p.host_str().ok_or_else(bad)?.to_owned();
    let loopback = matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]");
    let ok = match p.scheme() {
        "https" => true,
        "http" => loopback,
        _ => false,
    };
    if !ok || !p.username().is_empty() || p.password().is_some() {
        return Err(bad());
    }
    Ok(Some(match p.port() {
        Some(port) => format!("{}://{host}:{port}", p.scheme()),
        None => format!("{}://{host}", p.scheme()),
    }))
}

/// Absolute path to the executable; `""` = search `PATH`.
pub fn normalize_binary_path(p: &str) -> Result<Option<String>> {
    let p = p.trim();
    if p.is_empty() {
        return Ok(None);
    }
    if !Path::new(p).is_absolute() || p.contains('\0') || p.len() > 512 {
        return Err(i18n::error(Msg::new("remote.cloudflare.error.path_invalid")));
    }
    Ok(Some(p.to_owned()))
}

/// Mask the token and anything token-like in a log line, cap its length.
pub fn scrub(line: &str, token: Option<&str>) -> String {
    static LONG: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| regex::Regex::new(r"[A-Za-z0-9+/_-]{40,}={0,2}").expect("regex"));
    let mut s = line.trim_end().to_owned();
    if let Some(t) = token.filter(|t| t.len() >= 8) {
        s = s.replace(t, REDACTED);
    }
    let s = LONG.replace_all(&s, REDACTED);
    let mut s = crate::diagnostics::redact_text(&s);
    if s.len() > LINE_MAX {
        let mut end = LINE_MAX;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push('…');
    }
    s
}

#[derive(Debug, PartialEq)]
pub enum LineEvent {
    Registered(u32),
    Unregistered(u32),
    Error(String),
    Version(String),
    Other,
}

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_whitespace().find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
}

/// cloudflared log line (`<time> <LVL> <message> key=value …`) → event.
pub fn parse_line(line: &str) -> LineEvent {
    let conn = || field(line, "connIndex").and_then(|v| v.parse().ok());
    if line.contains("Registered tunnel connection") {
        if let Some(i) = conn() {
            return LineEvent::Registered(i);
        }
    }
    if line.contains("Unregistered tunnel connection") || line.contains("Connection terminated") {
        if let Some(i) = conn() {
            return LineEvent::Unregistered(i);
        }
    }
    let mut words = line.split_whitespace();
    let (_, lvl) = (words.next(), words.next());
    if matches!(lvl, Some("ERR" | "FTL")) {
        let msg: String = line.splitn(3, char::is_whitespace).nth(2).unwrap_or(line).trim().to_owned();
        return LineEvent::Error(msg);
    }
    if let Some(i) = line.find(" Version ") {
        if let Some(v) = line[i + 9..].split_whitespace().next() {
            return LineEvent::Version(v.to_owned());
        }
    }
    LineEvent::Other
}

/// `cloudflared_tunnel_ha_connections <n>` from the Prometheus text.
pub fn parse_metrics(text: &str) -> Option<u32> {
    text.lines().filter(|l| !l.starts_with('#')).find_map(|l| {
        let mut p = l.split_whitespace();
        (p.next()? == "cloudflared_tunnel_ha_connections").then(|| p.next()?.parse::<f64>().ok().map(|v| v as u32)).flatten()
    })
}

/// Trust `CF-Connecting-IP` only on the tunnel origin listener (`on_origin`: the loopback port
/// cloudflared is pointed at, #54), from a loopback peer (cloudflared runs on this machine),
/// only while the tunnel is enabled, and never for requests the Alfred relay forwarded
/// (they also arrive on loopback, with client-controlled headers). On the main port a local
/// reverse proxy or plugin could set the header.
pub fn connecting_ip(headers: &axum::http::HeaderMap, peer: Option<std::net::IpAddr>, enabled: bool, on_origin: bool) -> Option<std::net::IpAddr> {
    if !on_origin || !enabled || !peer.is_some_and(|p| p.to_canonical().is_loopback()) || headers.contains_key(alfred_tunnel::proto::VIA_HEADER) {
        return None;
    }
    headers.get("cf-connecting-ip")?.to_str().ok()?.trim().parse::<std::net::IpAddr>().ok().map(|ip| ip.to_canonical())
}

/// Repairs: enabled but not connected for longer than [`REPAIR_AFTER_MIN`].
pub fn down_for_long(hub: &Hub, now: DateTime<Utc>) -> Option<(String, Option<String>, DateTime<Utc>)> {
    let s = hub.states.get(ENTITY)?;
    if s.state == "on" || s.attributes.get("enabled") != Some(&json!(true)) {
        return None;
    }
    let since: DateTime<Utc> = s.attributes.get("down_since").and_then(Value::as_str).and_then(|t| t.parse().ok())?;
    if now - since < chrono::Duration::minutes(REPAIR_AFTER_MIN) {
        return None;
    }
    let status = s.attributes.get("status").and_then(Value::as_str).unwrap_or("error").to_owned();
    let err = s.attributes.get("last_error").and_then(Value::as_str).map(str::to_owned);
    Some((status, err, since))
}

#[cfg(test)]
mod tests;
