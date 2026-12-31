//! Router presence, shared by every router integration (`xiaomi_miwifi`,
//! `unifi`, `fritz`, `openwrt`): a [`Source`] reads the router's
//! connected-client list; [`Router`] keeps one `device_tracker` per device the
//! user chose to track (home / not_home with a `consider_home` grace period),
//! the optional router sensors (connected clients, internet), and the
//! `<domain>.list_clients` / `track` / `untrack` / `status` services. Every
//! other client is only listed on demand, so the registry is not flooded with
//! every TV and plug on the network.
//!
//! Outages: trackers keep their state through a short outage, then turn
//! `unavailable` (heating treats that as "maybe home", not "everyone left").
//! Docs: docs/presence.md.

use super::tracker::{base_attrs, last_seen_attr, verdict, DEFAULT_CONSIDER_HOME_S};
use super::tvcommon::norm_mac;
use super::SetupCtx;
use crate::core::registry::Device;
use crate::core::{Attributes, Context, Hub, ServiceCall, STATE_UNAVAILABLE};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration as CDuration, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const DEFAULT_INTERVAL_S: f64 = 30.0;
pub const MIN_INTERVAL_S: f64 = 15.0;
/// Router unreachable this long → trackers turn `unavailable`.
const OUTAGE_S: i64 = 600;
const WAN_EVERY: Duration = Duration::from_secs(300);
/// Backoff after a rejected login (on top of each source's own login budget).
const AUTH_BACKOFF_S: [u64; 3] = [300, 900, 3600];

// ------------------------------------------------------------------ clients

/// How a client is attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conn {
    Wired,
    Wifi24,
    Wifi5,
    Wifi6,
    /// Wi-Fi, band not reported.
    Wifi,
    Guest,
    Wifi5Game,
    Unknown,
}

impl Conn {
    pub fn label(self) -> &'static str {
        match self {
            Conn::Wired => "wired",
            Conn::Wifi24 => "2.4 GHz",
            Conn::Wifi5 => "5 GHz",
            Conn::Wifi6 => "6 GHz",
            Conn::Wifi => "Wi-Fi",
            Conn::Guest => "guest Wi-Fi",
            Conn::Wifi5Game => "5 GHz (game)",
            Conn::Unknown => "unknown",
        }
    }
    pub fn is_wifi(self) -> bool {
        matches!(self, Conn::Wifi24 | Conn::Wifi5 | Conn::Wifi6 | Conn::Wifi | Conn::Guest | Conn::Wifi5Game)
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
    /// Signal as the router reports it (dBm, or a 0-100 quality on Xiaomi).
    pub signal: Option<i64>,
    /// Seconds connected, when reported.
    pub connected_s: Option<u64>,
    /// Mesh node / access point / repeater itself.
    pub is_ap: bool,
    /// When the router last heard from it, if it says (else: now, when online).
    pub seen_at: Option<DateTime<Utc>>,
}

impl Client {
    /// A client with just a MAC (other fields filled by the source).
    pub fn new(mac: String, name: Option<&str>) -> Self {
        let name = name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&mac).chars().take(64).collect();
        Self { mac, name, ip: None, online: true, conn: Conn::Unknown, signal: None, connected_s: None, is_ap: false, seen_at: None }
    }
}

/// Locally administered (randomized "private Wi-Fi address") MAC.
pub fn is_private_mac(mac: &str) -> bool {
    u8::from_str_radix(mac.get(0..2).unwrap_or("00"), 16).is_ok_and(|b| b & 0x02 != 0)
}

/// Is this client probably a phone? (score, reason) — score 0 = no.
pub fn phone_hint(c: &Client) -> (u8, Option<String>) {
    if c.is_ap || c.conn == Conn::Wired {
        return (0, None);
    }
    let n = c.name.to_ascii_lowercase();
    const PHONES: &[(&str, &str)] = &[
        ("iphone", "iPhone"),
        ("android", "Android"),
        ("galaxy", "Samsung Galaxy"),
        ("sm-", "Samsung"),
        ("pixel", "Google Pixel"),
        ("oneplus", "OnePlus"),
        ("redmi", "Redmi"),
        ("poco", "POCO"),
        ("xiaomi", "Xiaomi"),
        ("huawei", "Huawei"),
        ("honor", "Honor"),
        ("oppo", "OPPO"),
        ("vivo", "vivo"),
        ("realme", "realme"),
        ("nokia", "Nokia"),
        ("moto", "Motorola"),
        ("phone", "phone"),
        ("telefon", "phone"),
    ];
    let kw = PHONES.iter().find(|(k, _)| n.contains(k)).map(|(_, l)| *l);
    // Not phones even if the name matches loosely.
    let not_phone = ["tv", "watch", "ipad", "macbook", "laptop", "printer", "vacuum", "plug", "esp", "shelly"]
        .iter()
        .any(|k| n.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == *k) || n.starts_with(k));
    // Unknown attachment counts as possibly Wi-Fi (some routers do not say).
    let private = is_private_mac(&c.mac) && (c.conn.is_wifi() || c.conn == Conn::Unknown);
    let an = |l: &str| if l.starts_with(['a', 'e', 'i', 'o', 'u', 'A', 'E', 'I', 'O', 'U']) { "an" } else { "a" };
    match (kw, private, not_phone) {
        (_, _, true) => (0, None),
        (Some(l), true, _) => (3, Some(format!("name looks like {} {l} and it uses a private Wi-Fi address", an(l)))),
        (Some(l), false, _) => (2, Some(format!("name looks like {} {l}", an(l)))),
        (None, true, _) => (1, Some("uses a private (randomized) Wi-Fi address, typical of phones".into())),
        _ => (0, None),
    }
}

// ------------------------------------------------------------- login limiter

/// Failed-login budget per router, shared by every client in the process
/// (entry reloads cannot reset it): at most `max` failed attempts per `window`.
pub struct LoginGate {
    fails: std::collections::VecDeque<Instant>,
    max: usize,
    window: Duration,
}

impl LoginGate {
    pub fn new(max: usize, window: Duration) -> Self {
        Self { fails: Default::default(), max, window }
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

static GATES: once_cell::sync::Lazy<Mutex<std::collections::HashMap<String, LoginGate>>> = once_cell::sync::Lazy::new(Default::default);

/// Run `f` on the login budget of router `key` (e.g. its base URL).
pub fn login_gate<R>(key: &str, f: impl FnOnce(&mut LoginGate) -> R) -> R {
    let mut g = GATES.lock();
    f(g.entry(key.to_owned()).or_insert_with(|| LoginGate::new(LOGIN_MAX_FAILS, LOGIN_WINDOW)))
}

/// Before a login attempt: refuse while the budget is spent.
pub fn may_login(key: &str) -> Result<(), FetchError> {
    login_gate(key, |g| g.try_attempt(Instant::now())).map_err(|w| FetchError::RateLimited(w.as_secs().max(1)))
}

/// After a login attempt: only rejected credentials count against the budget.
pub fn login_done(key: &str, rejected: bool) {
    login_gate(key, |g| if rejected { g.failed(Instant::now()) } else { g.succeeded() });
}

// ------------------------------------------------------------------ sources

/// Why a poll failed. Messages are shown to the user: never include secrets.
#[derive(Debug, Clone, thiserror::Error, PartialEq)]
pub enum FetchError {
    #[error("{0}")]
    Auth(String),
    #[error("login paused after failed attempts (retry in {0} s) to avoid locking the router admin")]
    RateLimited(u64),
    /// The router's HTTPS certificate was refused: nothing was sent to it.
    #[error("{0}")]
    Certificate(String),
    #[error("router unreachable: {0}")]
    Unreachable(String),
    #[error("{0}")]
    Other(String),
}

/// Outcome of the first login during setup: rejected credentials (or a login
/// pause) and a refused certificate fail setup; an unreachable router is retried in the background.
pub fn first_login(res: Result<(), FetchError>, domain: &str, host: &str) -> Result<()> {
    match res {
        Ok(()) => {}
        Err(e @ (FetchError::Auth(_) | FetchError::RateLimited(_) | FetchError::Certificate(_))) => bail!("{e}"),
        Err(e) => tracing::warn!("{domain} {host}: {e}; retrying in the background"),
    }
    Ok(())
}

/// A router's client list.
#[async_trait]
pub trait Source: Send + Sync + 'static {
    /// Connected (and, where the router keeps them, recently seen) clients.
    async fn clients(&self) -> Result<Vec<Client>, FetchError>;
    /// Internet link state; asked every few minutes when router sensors are on.
    async fn wan_up(&self) -> Option<bool> {
        None
    }
    /// Whether [`Source::wan_up`] can answer (creates the "Router internet" sensor).
    fn has_wan(&self) -> bool {
        false
    }
    /// Brand-specific status fields (login state, API flavour). No secrets.
    fn status(&self) -> Map<String, Value> {
        Map::new()
    }
}

/// Fixed facts about a router integration.
#[derive(Debug, Clone, Copy)]
pub struct Brand {
    pub domain: &'static str,
    /// "Xiaomi router" — used in service descriptions and the device name.
    pub label: &'static str,
    pub manufacturer: &'static str,
    /// Extra advice for `list_clients` (e.g. where names come from).
    pub note: &'static str,
}

/// Router model info for the device registry and status.
#[derive(Debug, Default, Clone)]
pub struct Info {
    pub model: Option<String>,
    pub hardware: Option<String>,
    pub firmware: Option<String>,
}

// ------------------------------------------------------------------ router

/// A device the user chose to track (persisted per entry).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrackCfg {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consider_home: Option<f64>,
}

pub fn k_tracked(domain: &str, entry_id: &str) -> String {
    format!("{domain}/{entry_id}/tracked")
}

struct Tracked {
    cfg: TrackCfg,
    entity_id: String,
    last_seen: Option<DateTime<Utc>>,
    last: Option<Client>,
}

pub struct Router<S: Source> {
    hub: Arc<Hub>,
    pub brand: Brand,
    entry_id: String,
    host: String,
    pub source: S,
    consider_home: CDuration,
    pub interval: Duration,
    sensors: bool,
    started: DateTime<Utc>,
    tracked: Mutex<BTreeMap<String, Tracked>>,
    clients: Mutex<Vec<Client>>,
    last_poll: Mutex<Option<DateTime<Utc>>>,
    last_ok: Mutex<Option<DateTime<Utc>>>,
    last_error: Mutex<Option<String>>,
    wan: Mutex<(Option<bool>, Option<Instant>)>,
    pub info: Mutex<Info>,
    count_entity: Mutex<Option<String>>,
    wan_entity: Mutex<Option<String>>,
    poll_lock: tokio::sync::Mutex<()>,
}

impl<S: Source> Router<S> {
    fn ch(&self, t: &Tracked) -> CDuration {
        t.cfg.consider_home.map(super::tracker::consider_home).unwrap_or(self.consider_home)
    }

    fn render(&self, now: DateTime<Utc>) {
        let items: Vec<(String, &'static str, Attributes)> = self
            .tracked
            .lock()
            .iter()
            .map(|(mac, t)| {
                let ch = self.ch(t);
                let v = verdict(t.last_seen, now, ch);
                let mut a = base_attrs(&t.cfg.name, "router", &v, t.last_seen, ch);
                a.insert("mac".into(), json!(mac));
                if let Some(c) = &t.last {
                    a.insert("ip".into(), json!(c.ip));
                    a.insert("host_name".into(), json!(c.name));
                    a.insert("connection".into(), json!(c.conn.label()));
                    if let Some(s) = c.signal {
                        a.insert("signal".into(), json!(s));
                    }
                }
                a.insert("router".into(), json!(self.host));
                (t.entity_id.clone(), v.state, a)
            })
            .collect();
        for (id, st, a) in items {
            self.hub.set_state(&id, st, a, Context::new());
        }
    }

    /// Apply one successful poll.
    fn apply(&self, clients: Vec<Client>, wan: Option<bool>, now: DateTime<Utc>) {
        {
            let mut tr = self.tracked.lock();
            for (mac, t) in tr.iter_mut() {
                if let Some(c) = clients.iter().find(|c| &c.mac == mac) {
                    if c.online {
                        // The router's own "last heard" time when it has one; never in the future or backwards.
                        let seen = c.seen_at.map_or(now, |s| s.min(now));
                        t.last_seen = Some(t.last_seen.map_or(seen, |p| p.max(seen)));
                    }
                    t.last = Some(c.clone());
                }
            }
        }
        if let Some(w) = wan {
            let mut g = self.wan.lock();
            g.0 = Some(w);
            g.1 = Some(Instant::now());
        }
        *self.last_ok.lock() = Some(now);
        *self.last_error.lock() = None;
        let online = clients.iter().filter(|c| c.online && !c.is_ap).count();
        *self.clients.lock() = clients;
        self.render(now);
        if let Some(id) = self.count_entity.lock().clone() {
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!("Router connected clients"));
            a.insert("icon".into(), json!("devices"));
            a.insert("state_class".into(), json!("measurement"));
            a.insert("unit_of_measurement".into(), json!("clients"));
            self.hub.set_state(&id, &online.to_string(), a, Context::new());
        }
        if let (Some(id), Some(up)) = (self.wan_entity.lock().clone(), self.wan.lock().0) {
            let mut a = Attributes::new();
            a.insert("friendly_name".into(), json!("Router internet"));
            a.insert("device_class".into(), json!("connectivity"));
            self.hub.set_state(&id, if up { "on" } else { "off" }, a, Context::new());
        }
    }

    /// A failed poll: trackers keep their state through short outages, then turn unavailable.
    fn fail(&self, err: &FetchError, now: DateTime<Utc>) {
        let first = self.last_error.lock().replace(err.to_string()).is_none();
        if first {
            tracing::warn!("{} {}: {err}", self.brand.domain, self.host);
        }
        let since = self.last_ok.lock().unwrap_or(self.started);
        let ids: Vec<String> =
            self.tracked.lock().values().map(|t| t.entity_id.clone()).chain(self.count_entity.lock().clone()).chain(self.wan_entity.lock().clone()).collect();
        if (now - since).num_seconds() >= OUTAGE_S || matches!(err, FetchError::Auth(_)) {
            for id in &ids {
                if let Some(s) = self.hub.states.get(id).filter(|s| s.state != STATE_UNAVAILABLE) {
                    let mut a = s.attributes;
                    a.insert("reason".into(), json!(format!("router not answering: {err}")));
                    self.hub.set_state(id, STATE_UNAVAILABLE, a, Context::new());
                }
            }
        }
    }

    /// One poll cycle (serialised with on-demand refreshes).
    pub async fn poll(&self) -> Result<(), FetchError> {
        let _g = self.poll_lock.lock().await;
        *self.last_poll.lock() = Some(Utc::now());
        match self.source.clients().await {
            Ok(clients) => {
                let wan_due = self.sensors && self.wan.lock().1.is_none_or(|t| t.elapsed() >= WAN_EVERY);
                let wan = if wan_due { self.source.wan_up().await } else { None };
                if self.last_error.lock().is_some() {
                    tracing::info!("{} {}: router reachable again", self.brand.domain, self.host);
                }
                self.apply(clients, wan, Utc::now());
                Ok(())
            }
            Err(e) => {
                self.fail(&e, Utc::now());
                Err(e)
            }
        }
    }

    fn save_tracked(&self) -> Result<()> {
        let m: BTreeMap<String, TrackCfg> = self.tracked.lock().iter().map(|(k, t)| (k.clone(), t.cfg.clone())).collect();
        self.hub.storage.set(&k_tracked(self.brand.domain, &self.entry_id), &m)
    }

    fn entity_for(&self, mac: &str, name: &str) -> String {
        self.hub.register_entity(self.brand.domain, Some(&format!("{}:{mac}", self.entry_id)), "device_tracker", name, None, None, None)
    }

    /// Resolve `mac` | client name | entity id to a MAC.
    fn resolve_mac(&self, call: &ServiceCall) -> Result<String> {
        if let Some(e) = call.get_str("entity_id").or_else(|| call.entity_ids.first().map(String::as_str)) {
            if let Some((m, _)) = self.tracked.lock().iter().find(|(_, t)| t.entity_id == e) {
                return Ok(m.clone());
            }
        }
        let q = call.get_str("mac").or_else(|| call.get_str("device")).ok_or_else(|| anyhow!("mac required (see list_clients)"))?;
        if let Some(m) = norm_mac(q) {
            return Ok(m);
        }
        let ql = q.trim().to_lowercase();
        let hits: Vec<String> = self.clients.lock().iter().filter(|c| c.name.to_lowercase() == ql).map(|c| c.mac.clone()).collect();
        match hits.as_slice() {
            [m] => Ok(m.clone()),
            [] => bail!("no client named \"{q}\"; pass its MAC from list_clients"),
            _ => bail!("several clients are named \"{q}\"; pass the MAC"),
        }
    }

    pub fn track(&self, mac: &str, name: Option<&str>, consider_home: Option<f64>) -> Result<Value> {
        let known = self.clients.lock().iter().find(|c| c.mac == mac).cloned();
        let name = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .or_else(|| known.as_ref().map(|c| c.name.clone()))
            .unwrap_or_else(|| format!("Device {mac}"));
        let entity_id = {
            let tr = self.tracked.lock();
            tr.get(mac).map(|t| t.entity_id.clone())
        };
        let entity_id = entity_id.unwrap_or_else(|| self.entity_for(mac, &name));
        {
            let mut tr = self.tracked.lock();
            let prev_seen = tr.get(mac).and_then(|t| t.last_seen);
            let last_seen = prev_seen
                .or_else(|| known.as_ref().filter(|c| c.online && self.last_ok.lock().is_some()).map(|_| self.last_ok.lock().unwrap_or_else(Utc::now)));
            tr.insert(
                mac.to_owned(),
                Tracked {
                    cfg: TrackCfg { name: name.clone(), consider_home: consider_home.map(super::tracker::clamp_consider_home_s) },
                    entity_id: entity_id.clone(),
                    last_seen,
                    last: known,
                },
            );
        }
        self.save_tracked()?;
        self.render(Utc::now());
        let state = self.hub.states.get(&entity_id).map(|s| s.state).unwrap_or_default();
        let mut out = json!({ "entity_id": entity_id, "name": name, "mac": mac, "state": state, "next": "Link it to a person with the assign_tracker tool (or the person integration), then heating auto-away can use it." });
        if self.tracked.lock().get(mac).is_some_and(|t| t.last.is_none()) {
            out["warning"] = json!("this MAC is not in the router's current client list: check it (phones may use a private Wi-Fi address)");
        }
        Ok(out)
    }

    pub fn untrack(&self, mac: &str) -> Result<Value> {
        let t = self.tracked.lock().remove(mac).ok_or_else(|| anyhow!("{mac} is not tracked"))?;
        self.save_tracked()?;
        // Also drop it from the entry's `track` option so a reload does not bring it back.
        let key = format!("config_entries/{}", self.entry_id);
        if let Ok(Some(mut e)) = self.hub.storage.get::<super::ConfigEntry>(&key) {
            if let Some(v) = e.options.get("track").cloned() {
                let left: Vec<String> =
                    crate::core::value_to_list(&v).into_iter().filter(|m| norm_mac(m.split('=').next().unwrap_or_default()).as_deref() != Some(mac)).collect();
                e.options.insert("track".into(), json!(left.join(", ")));
                let _ = self.hub.storage.set(&key, &e);
            }
        }
        self.hub.states.remove(&t.entity_id, Context::new());
        self.hub.registry.remove_entity(&t.entity_id);
        Ok(json!({ "removed": t.entity_id, "mac": mac }))
    }

    pub fn status(&self) -> Value {
        let info = self.info.lock().clone();
        let mut v = json!({
            "host": self.host,
            "model": info.model, "hardware": info.hardware, "firmware": info.firmware,
            "last_ok": self.last_ok.lock().map(|t| t.to_rfc3339()),
            "last_error": self.last_error.lock().clone(),
            "poll_interval_s": self.interval.as_secs(),
            "consider_home_s": self.consider_home.num_seconds(),
            "wan_up": self.wan.lock().0,
        });
        if let Some(o) = v.as_object_mut() {
            o.extend(self.source.status());
        }
        v
    }

    /// Client list for `list_clients` (polls first when the cache is stale).
    pub async fn list_clients(&self, filter: &str) -> Result<Value> {
        let stale = self.last_poll.lock().is_none_or(|t| (Utc::now() - t).num_seconds() > (self.interval.as_secs() as i64 * 2).max(30));
        if stale {
            if let Err(e) = self.poll().await {
                if self.clients.lock().is_empty() {
                    bail!("cannot read the router's client list: {e}");
                }
            }
        }
        let tracked: BTreeMap<String, String> = self.tracked.lock().iter().map(|(m, t)| (m.clone(), t.entity_id.clone())).collect();
        let mut rows: Vec<(u8, Value)> = vec![];
        for c in self.clients.lock().iter() {
            let (score, why) = phone_hint(c);
            let ent = tracked.get(&c.mac);
            let keep = match filter {
                "online" => c.online,
                "untracked" => ent.is_none(),
                "phones" => score > 0,
                _ => true,
            };
            if !keep {
                continue;
            }
            rows.push((
                score,
                json!({
                    "mac": c.mac, "name": c.name, "ip": c.ip, "online": c.online, "connection": c.conn.label(),
                    "signal": c.signal, "mesh_node": c.is_ap, "private_mac": is_private_mac(&c.mac),
                    "tracked": ent.is_some(), "entity_id": ent, "likely_phone": score > 0, "why": why,
                }),
            ));
        }
        rows.sort_by_key(|a| std::cmp::Reverse(a.0));
        let suggestions: Vec<Value> =
            rows.iter().filter(|(s, v)| *s > 0 && v["tracked"] == false).map(|(_, v)| json!({ "mac": v["mac"], "name": v["name"], "why": v["why"] })).collect();
        let total = rows.len();
        let mut note = format!("Propose the likely phones to the user and track only the ones they confirm ({}.track). iPhones: keep 'Private Wi-Fi Address' fixed for the home network.", self.brand.domain);
        if !self.brand.note.is_empty() {
            note.push(' ');
            note.push_str(self.brand.note);
        }
        Ok(json!({
            "router": self.status(),
            "clients": rows.into_iter().take(200).map(|(_, v)| v).collect::<Vec<_>>(),
            "total": total,
            "suggested_to_track": suggestions,
            "note": note,
        }))
    }
}

/// `track` option: comma separated MACs (optionally `mac=Name`).
pub fn parse_track_option(v: Option<&Value>) -> Vec<(String, Option<String>)> {
    v.map(crate::core::value_to_list)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| {
            let (m, n) = match item.split_once('=') {
                Some((m, n)) => (m.trim().to_owned(), Some(n.trim().to_owned()).filter(|s| !s.is_empty())),
                None => (item.trim().to_owned(), None),
            };
            Some((norm_mac(&m)?, n))
        })
        .collect()
}

/// Shared option fields of every router integration's form.
pub fn common_schema(props: &mut Map<String, Value>) {
    props.insert("track".into(), json!({ "type": "string", "title": "Devices to track (MAC addresses, comma separated; the assistant can pick them for you)", "examples": ["aa:bb:cc:dd:ee:ff"] }));
    props.insert(
        "consider_home".into(),
        json!({ "type": "number", "title": "Keep a device home this long after it disappears (seconds)", "default": DEFAULT_CONSIDER_HOME_S, "minimum": 0 }),
    );
    props.insert(
        "scan_interval".into(),
        json!({ "type": "number", "title": "Poll interval (seconds)", "default": DEFAULT_INTERVAL_S, "minimum": MIN_INTERVAL_S }),
    );
    props.insert("router_sensors".into(), json!({ "type": "boolean", "title": "Router sensors (connected clients, internet)", "default": true }));
}

/// Build the router from the entry options: trackers, sensors and services.
/// The caller has already made first contact (a wrong password fails setup there).
pub fn build<S: Source>(ctx: &mut SetupCtx, brand: Brand, host: String, source: S, info: Info) -> Arc<Router<S>> {
    let hub = ctx.hub.clone();
    let entry_id = ctx.entry.entry_id.clone();
    let interval = ctx.opt_secs("scan_interval", DEFAULT_INTERVAL_S, MIN_INTERVAL_S, 86_400.0);
    let consider_home = super::tracker::consider_home(ctx.opt_f64("consider_home").unwrap_or(DEFAULT_CONSIDER_HOME_S));
    let sensors = ctx.opt_bool("router_sensors").unwrap_or(true);
    let rt = Arc::new(Router {
        hub: hub.clone(),
        brand,
        entry_id: entry_id.clone(),
        host: host.clone(),
        source,
        consider_home,
        interval,
        sensors,
        started: Utc::now(),
        tracked: Mutex::new(BTreeMap::new()),
        clients: Mutex::new(vec![]),
        last_poll: Mutex::new(None),
        last_ok: Mutex::new(None),
        last_error: Mutex::new(None),
        wan: Mutex::new((None, None)),
        info: Mutex::new(info.clone()),
        count_entity: Mutex::new(None),
        wan_entity: Mutex::new(None),
        poll_lock: tokio::sync::Mutex::new(()),
    });

    // Tracked devices: stored list + the `track` option.
    let mut cfgs: BTreeMap<String, TrackCfg> = hub.storage.get(&k_tracked(brand.domain, &entry_id)).ok().flatten().unwrap_or_default();
    for (mac, name) in parse_track_option(ctx.entry.options.get("track")) {
        let e = cfgs.entry(mac.clone()).or_insert_with(|| TrackCfg { name: format!("Device {mac}"), consider_home: None });
        if let Some(n) = name {
            e.name = n;
        }
    }
    for (mac, mut cfg) in cfgs {
        // Values saved by older versions were unbounded.
        cfg.consider_home = cfg.consider_home.map(super::tracker::clamp_consider_home_s);
        let id = ctx.add_entity(&mac, "device_tracker", &cfg.name, None, None, None);
        // Restore last_seen across restarts so the grace period continues.
        let last_seen = hub.states.get(&id).and_then(|s| last_seen_attr(&s.attributes));
        rt.tracked.lock().insert(mac, Tracked { cfg, entity_id: id, last_seen, last: None });
    }
    let _ = rt.save_tracked();
    if sensors {
        let device = Device {
            id: format!("{}_{}", brand.domain, crate::core::slugify(&host)),
            name: ctx.entry.title.clone(),
            manufacturer: Some(brand.manufacturer.into()),
            model: info.hardware.clone().or(info.model.clone()),
            sw_version: info.firmware.clone(),
            identifiers: vec![format!("{}:{host}", brand.domain)],
            ..Default::default()
        };
        *rt.count_entity.lock() = Some(ctx.add_entity("clients", "sensor", "Router connected clients", Some(device.clone()), None, None));
        if rt.source.has_wan() {
            *rt.wan_entity.lock() = Some(ctx.add_entity("wan", "binary_sensor", "Router internet", Some(device), None, None));
        }
    }
    rt.render(Utc::now());
    register_services(ctx, &rt);
    rt
}

/// Poll forever with backoff (wrong login: minutes to an hour; unreachable: doubling to 5 min).
pub fn spawn_poll_loop<S: Source>(ctx: &mut SetupCtx, rt: Arc<Router<S>>) {
    ctx.spawn(async move {
        let (mut fails, mut auth_fails) = (0u32, 0usize);
        loop {
            let delay = match rt.poll().await {
                Ok(()) => {
                    fails = 0;
                    auth_fails = 0;
                    rt.interval
                }
                Err(FetchError::Auth(_)) => {
                    auth_fails += 1;
                    Duration::from_secs(AUTH_BACKOFF_S[(auth_fails - 1).min(AUTH_BACKOFF_S.len() - 1)])
                }
                Err(FetchError::RateLimited(s)) => Duration::from_secs(s).max(rt.interval),
                Err(_) => {
                    fails = fails.saturating_add(1);
                    (rt.interval * 2u32.saturating_pow(fails.min(4))).min(Duration::from_secs(300))
                }
            };
            tokio::time::sleep(delay).await;
        }
    });
}

/// Every router service reveals or changes LAN client data: admins only.
const ADMIN: crate::core::Access = crate::core::Access::Admin;

fn register_services<S: Source>(ctx: &mut SetupCtx, rt: &Arc<Router<S>>) {
    let domain = rt.brand.domain;
    let label = rt.brand.label;
    let r = rt.clone();
    ctx.add_service_access(
        ADMIN,
        domain,
        "list_clients",
        "List router clients",
        &format!("Devices connected to the {label} (name, MAC, IP, band, signal, tracked or not) with likely phones first and suggested_to_track. filter: all | online | untracked | phones. Admin only. Response: {{router, clients, suggested_to_track}}."),
        json!({ "filter": { "description": "all | online | untracked | phones", "example": "phones" } }),
        Arc::new(move |_hub: Arc<Hub>, call: ServiceCall| {
            let r = r.clone();
            Box::pin(async move { r.list_clients(call.get_str("filter").unwrap_or("all")).await })
        }),
    );
    let r = rt.clone();
    ctx.add_service_access(
        ADMIN,
        domain,
        "track",
        "Track device",
        "Create a device_tracker (home / not_home) for one router client. Confirm the device with the user first. Admin only.",
        json!({
            "mac": { "description": "MAC address (or exact client name) from list_clients", "example": "aa:bb:cc:dd:ee:ff", "required": true },
            "name": { "description": "Tracker name", "example": "Anna's phone" },
            "consider_home": { "description": "Grace period in seconds (default from the entry, 180)", "example": 300 }
        }),
        Arc::new(move |_hub: Arc<Hub>, call: ServiceCall| {
            let r = r.clone();
            Box::pin(async move {
                let mac = r.resolve_mac(&call)?;
                r.track(&mac, call.get_str("name"), call.get_f64("consider_home"))
            })
        }),
    );
    let r = rt.clone();
    ctx.add_service_access(
        ADMIN,
        domain,
        "untrack",
        "Stop tracking device",
        "Remove a router device tracker (by mac or entity_id). Admin only.",
        json!({
            "mac": { "description": "MAC address", "example": "aa:bb:cc:dd:ee:ff" },
            "entity_id": { "description": "device_tracker entity", "example": "device_tracker.anna_s_phone" }
        }),
        Arc::new(move |_hub: Arc<Hub>, call: ServiceCall| {
            let r = r.clone();
            Box::pin(async move {
                let mac = r.resolve_mac(&call)?;
                r.untrack(&mac)
            })
        }),
    );
    let r = rt.clone();
    ctx.add_service_access(
        ADMIN,
        domain,
        "status",
        "Router status",
        "Router connection state: model, firmware, login, last successful poll, last error, internet. Admin only.",
        json!({}),
        Arc::new(move |_hub: Arc<Hub>, _call: ServiceCall| {
            let r = r.clone();
            Box::pin(async move { Ok(r.status()) })
        }),
    );
}

#[cfg(test)]
pub(crate) mod testkit {
    //! Shared helpers for router integration tests (mock routers on 127.0.0.1 only).
    use super::*;
    use crate::integrations::ConfigEntry;

    pub use crate::testkit::hub;

    pub fn ctx(h: &Arc<Hub>, domain: &str, opts: Value) -> SetupCtx {
        let entry =
            ConfigEntry { entry_id: "r1".into(), domain: domain.into(), title: "Router".into(), options: opts.as_object().cloned().unwrap(), enabled: true };
        let _ = h.storage.set("config_entries/r1", &entry);
        SetupCtx::new(h.clone(), entry)
    }

    /// Serve `app` on an ephemeral loopback port; returns `127.0.0.1:port`.
    pub async fn serve(app: axum::Router) -> String {
        crate::testkit::serve(app).await.to_string()
    }
}
