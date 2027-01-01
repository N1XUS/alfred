//! Alfred's own phone app, hub side (docs/mobile-api.md): pairing by QR, the device registry,
//! the end-to-end encrypted webhook (location, sensors, zones, push registration, notification
//! actions), push notifications (APNs direct; FCM interface only), location privacy and the
//! location history retention of phone trackers.

pub mod crypto;
pub mod push;
pub mod short_code;
#[cfg(test)]
pub mod tests;
mod webhook;

pub use webhook::{handle as handle_webhook, handle_checked as handle_checked_webhook, precheck as precheck_webhook, Reply};

use crate::auth::{Auth, TokenKind, User};
use crate::core::privacy::{Rule, Visibility};
use crate::core::{slugify, value_to_list, Attributes, Context, Hub};
use crate::integrations::IntegrationManager;
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, Utc};
use once_cell::sync::{Lazy, OnceCell};
use parking_lot::Mutex;
use push::{Apns, ApnsConfig, Delivery, Note, PushProvider, SendOpts};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Weak};

const K_DEVICE: &str = "mobile/devices/";
const K_SETTINGS: &str = "mobile/settings";
const K_HUB_KEY: &str = "mobile/hub_key";
const K_HUB_ID: &str = "mobile/hub_id";
const K_PRIVACY: &str = "mobile/privacy/";
/// Pair codes are single-use and expire after 10 minutes.
pub const PAIR_TTL_S: i64 = 600;
/// The event a notification action button fires (automation `event` trigger).
pub const EVENT_ACTION: &str = "mobile_notification_action";
/// Platform name of phone entities / devices in the registries.
pub const PLATFORM: &str = "mobile_app";
/// Webhook calls per minute per phone.
pub const WEBHOOK_PER_MIN: u32 = 120;
/// Registration attempts per minute per client IP.
pub const REGISTER_PER_MIN: u32 = 10;
/// Most keys a rate-limit table holds (keys are client-chosen: ids, addresses).
pub const LIMITER_KEYS: usize = 4096;
/// Notifications with action buttons remembered per phone (a tap must answer one of them) …
const PENDING_ACTIONS: usize = 20;
/// … for this long.
const PENDING_ACTIONS_DAYS: i64 = 7;

/// A paired phone.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Device {
    pub id: String,
    /// The account the phone acts as.
    pub user_id: String,
    pub name: String,
    /// Fixed at pairing: `notify.mobile_<slug>`, `device_tracker.<slug>`.
    pub slug: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub os_version: String,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub app_id: String,
    /// `apns` | `fcm` | `none`.
    #[serde(default)]
    pub push_platform: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_token: Option<String>,
    /// Push payloads carry ciphertext (`alfred_enc`) instead of the text.
    #[serde(default = "yes")]
    pub push_e2e: bool,
    /// Phone's X25519 public key (base64url).
    pub phone_pub: String,
    pub webhook_id: String,
    pub token_id: String,
    pub tracker: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub last_seen: Option<DateTime<Utc>>,
    /// Highest webhook counter seen (replay protection).
    #[serde(default)]
    pub counter: u64,
    /// Time of the newest location fix applied (ms), for out-of-order drops.
    #[serde(default)]
    pub last_fix_ms: Option<i64>,
    #[serde(default)]
    pub last_lat: Option<f64>,
    #[serde(default)]
    pub last_lon: Option<f64>,
    #[serde(default)]
    pub last_accuracy: Option<f64>,
    #[serde(default)]
    pub battery: Option<f64>,
    /// Connected to one of the home Wi-Fi networks (presence hint).
    #[serde(default)]
    pub home_wifi: bool,
    /// Zone id → times entered (zone priority for region monitoring).
    #[serde(default)]
    pub zone_hits: BTreeMap<String, u32>,
    /// Action buttons of recent notifications pushed to this phone: a `notification_action`
    /// must answer one of them (members cannot fire arbitrary events).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_actions: Vec<PendingActions>,
}

/// The action ids of one notification sent to a phone.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingActions {
    pub ids: Vec<String>,
    pub at: DateTime<Utc>,
}

fn yes() -> bool {
    true
}

impl Device {
    pub fn device_registry_id(&self) -> String {
        format!("{PLATFORM}_{}", self.id)
    }
    pub fn notify_service(&self) -> String {
        format!("mobile_{}", self.slug)
    }
    /// What Settings › Phones and the assistant see (no keys, tokens or webhook id).
    pub fn public(&self, owner_name: Option<String>) -> Value {
        json!({
            "id": self.id, "name": self.name, "user_id": self.user_id, "user_name": owner_name,
            "model": self.model, "os": self.os, "os_version": self.os_version, "app_version": self.app_version,
            "push": self.push_token.is_some(), "push_platform": self.push_platform, "push_e2e": self.push_e2e,
            "created_at": self.created_at, "last_seen": self.last_seen, "battery": self.battery,
            "device_tracker": self.tracker, "notify_service": format!("notify.{}", self.notify_service()),
        })
    }
}

/// Settings › Phones (admin).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    /// Wi-Fi network names (SSID) that mean "at home".
    #[serde(default)]
    pub home_ssids: Vec<String>,
    /// Location fixes less accurate than this are ignored (unless they carry a zone event).
    #[serde(default = "default_accuracy")]
    pub min_accuracy_m: f64,
    /// Coordinates of phone trackers (and their persons) are kept this long in history.
    #[serde(default = "default_retention")]
    pub location_retention_days: u32,
    #[serde(default)]
    pub apns: ApnsConfig,
}

fn default_accuracy() -> f64 {
    200.0
}
fn default_retention() -> u32 {
    30
}

impl Default for Settings {
    fn default() -> Self {
        Settings { home_ssids: vec![], min_accuracy_m: default_accuracy(), location_retention_days: default_retention(), apns: ApnsConfig::default() }
    }
}

impl Settings {
    /// Shown to admins: the `.p8` key is replaced by `key_set`.
    pub fn public(&self) -> Value {
        json!({
            "home_ssids": self.home_ssids, "min_accuracy_m": self.min_accuracy_m, "location_retention_days": self.location_retention_days,
            "apns": { "key_id": self.apns.key_id, "team_id": self.apns.team_id, "bundle_id": self.apns.bundle_id, "environment": self.apns.environment, "key_set": !self.apns.key_p8.is_empty(), "configured": self.apns.configured() },
        })
    }
}

/// Registration request from the app (`POST /api/mobile/register`).
#[derive(Debug, Clone, Deserialize, Default)]
pub struct RegisterReq {
    pub pair_code: String,
    pub device_name: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub os_version: String,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub push_platform: Option<String>,
    #[serde(default)]
    pub push_token: Option<String>,
    pub phone_pub: String,
    /// The app's Notification Service Extension decrypts `alfred_enc` (default true).
    #[serde(default)]
    pub push_e2e: Option<bool>,
}

struct Pair {
    user_id: String,
    /// Who made the code (open codes per user are capped).
    by: String,
    expires_at: DateTime<Utc>,
    /// `short_code::lookup_id` of the session's short code; `None` once looked up or invalidated.
    short: Option<[u8; 32]>,
    /// The QR payload (what a short-code lookup returns).
    payload: Value,
}

/// Failed short-code lookups per client IP allowed per window …
pub const SHORT_IP_FAILS: u32 = 5;
/// … and hub-wide (any IP): reaching it invalidates every open short code and locks lookups.
pub const SHORT_GLOBAL_FAILS: usize = 20;
/// Window for both failure budgets (seconds).
pub const SHORT_WINDOW_S: i64 = 600;
/// Short-code lookups (and new short codes) stay off this long after the hub-wide budget is used up.
pub const SHORT_LOCK_S: i64 = 900;
/// Lookup requests per minute per client IP (any outcome).
pub const LOOKUP_PER_MIN: u32 = 10;

/// Failed short-code lookups (docs/mobile-api.md › Short code › Limits).
#[derive(Default)]
struct ShortGuard {
    /// Client IP → (window start, failures).
    by_ip: HashMap<String, (DateTime<Utc>, u32)>,
    /// Times of failures hub-wide within the window.
    recent: VecDeque<DateTime<Utc>>,
    locked_until: Option<DateTime<Utc>>,
}

/// Why a short-code lookup was refused. The text never says whether a code existed.
#[derive(Debug, PartialEq)]
pub enum LookupError {
    /// Unknown, used, expired or malformed (one answer for all).
    Invalid,
    /// This address failed too often: retry after this many seconds.
    Wait(i64),
    /// Too many failures hub-wide: short codes are off for this many seconds.
    Locked(i64),
}

/// Open pair codes per user (one member cannot use up the hub-wide cap).
const PAIRS_PER_USER: usize = 5;

/// Who may push what (#53), checked at the service-call gate (REST, WS, assistant, MCP,
/// voice; `Principal::check_call`) for users who are not admins. Automations and scripts
/// run as the hub and are not gated. Refused: `data.critical` (bypasses Silent / Do Not
/// Disturb) on any `notify.mobile_*`, and `notify.mobile_<slug>` of someone else's phone.
/// `notify.mobile_all` without `critical` or buttons (`data.actions`) stays open to members.
pub fn sender_check(hub: &Hub, user_id: Option<&str>, domain: &str, service: &str, data: &Map<String, Value>) -> std::result::Result<(), crate::i18n::Msg> {
    if domain != "notify" || !service.starts_with("mobile_") {
        return Ok(());
    }
    let critical = data.get("data").and_then(|d| d.get("critical")).and_then(Value::as_bool).unwrap_or(false);
    if critical {
        return Err(crate::i18n::Msg::new("mobile.notify.critical_admin_only"));
    }
    if service == "mobile_all" {
        // A tapped button acts with the rights of whoever taps it: a member must not
        // word the question on an admin's phone.
        let buttons = data.get("data").and_then(|d| d.get("actions")).is_some_and(|a| !a.is_null() && a.as_array().is_none_or(|l| !l.is_empty()));
        return if buttons { Err(crate::i18n::Msg::new("mobile.notify.actions_admin_only")) } else { Ok(()) };
    }
    let owner = hub.storage.scan::<Device>(K_DEVICE).unwrap_or_default().into_iter().map(|(_, d)| d).find(|d| d.notify_service() == service).map(|d| d.user_id);
    match (owner, user_id) {
        (Some(o), Some(u)) if o == u => Ok(()),
        // Unknown slug: the call fails as "no such service" anyway.
        (None, _) => Ok(()),
        _ => Err(crate::i18n::Msg::new("mobile.notify.not_your_phone")),
    }
}

/// Rate-limit key for a client address: IPv4 as is, IPv6 by its /64 network (one home
/// or one host's whole range), so rotating addresses inside it buys no fresh budget.
pub fn rate_key(ip: &str) -> String {
    match ip.trim().parse::<std::net::IpAddr>().map(|i| i.to_canonical()) {
        Ok(std::net::IpAddr::V6(v)) => {
            let s = v.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
        Ok(std::net::IpAddr::V4(v)) => v.to_string(),
        Err(_) => ip.to_owned(),
    }
}

/// Fixed-window per-key rate limiter. The table is bounded ([`LIMITER_KEYS`]): when it is
/// full of keys used this minute, the least recently used ones are dropped, so a flood of
/// new keys never locks out a legitimate caller.
pub struct Limiter {
    per_min: u32,
    w: Mutex<(u64, LimiterTable)>,
}

/// Key → (minute, calls this minute, last use); with a use counter for recency order.
type LimiterTable = HashMap<String, (i64, u32, u64)>;

impl Limiter {
    pub fn new(per_min: u32) -> Self {
        Limiter { per_min, w: Mutex::new((0, HashMap::new())) }
    }
    pub fn allow(&self, key: &str) -> bool {
        let minute = Utc::now().timestamp() / 60;
        let mut g = self.w.lock();
        let (tick, w) = &mut *g;
        *tick += 1;
        if w.len() >= LIMITER_KEYS && !w.contains_key(key) {
            w.retain(|_, (m, _, _)| *m == minute);
            if w.len() >= LIMITER_KEYS {
                // Still full within this minute (a flood of new keys): drop the least
                // recently used eighth instead of refusing new keys.
                let mut by_use: Vec<(u64, String)> = w.iter().map(|(k, (_, _, used))| (*used, k.clone())).collect();
                by_use.sort_unstable();
                for (_, k) in by_use.into_iter().take(LIMITER_KEYS / 8) {
                    w.remove(&k);
                }
            }
        }
        let e = w.entry(key.to_owned()).or_insert((minute, 0, 0));
        if e.0 != minute {
            *e = (minute, 0, 0);
        }
        e.1 += 1;
        e.2 = *tick;
        e.1 <= self.per_min
    }

    /// Keys held now (tests).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.w.lock().1.len()
    }
}

pub struct Mobile {
    pub hub: Arc<Hub>,
    integrations: OnceCell<Arc<IntegrationManager>>,
    auth: OnceCell<Arc<Auth>>,
    key: crypto::HubKey,
    pub hub_id: String,
    pairs: Mutex<HashMap<String, Pair>>,
    short_guard: Mutex<ShortGuard>,
    apns: Mutex<Option<Arc<Apns>>>,
    /// Hidden test hook: APNs base URL (a fake server on 127.0.0.1).
    apns_base: Mutex<Option<String>>,
    pub webhook_limit: Limiter,
    pub unknown_limit: Limiter,
    pub register_limit: Limiter,
    pub lookup_limit: Limiter,
    /// Serializes changes to stored phones (webhook counter / out-of-order checks, revoke,
    /// rename, push bookkeeping): a stale copy must never be written back.
    pub(crate) lock: tokio::sync::Mutex<()>,
    started: std::sync::atomic::AtomicBool,
}

type Instances = Mutex<Vec<(Weak<Hub>, Arc<Mobile>)>>;
static INSTANCES: Lazy<Instances> = Lazy::new(Default::default);

impl Mobile {
    /// The phone-app service of this hub (created on first use).
    pub fn of(hub: &Arc<Hub>) -> Arc<Mobile> {
        let mut all = INSTANCES.lock();
        all.retain(|(w, _)| w.strong_count() > 0);
        if let Some((_, m)) = all.iter().find(|(w, _)| std::ptr::eq(w.as_ptr(), Arc::as_ptr(hub))) {
            return m.clone();
        }
        let m = Arc::new(Mobile::new(hub.clone()));
        all.push((Arc::downgrade(hub), m.clone()));
        m
    }

    fn new(hub: Arc<Hub>) -> Self {
        let key = match hub.storage.get::<String>(K_HUB_KEY).ok().flatten().and_then(|h| hex::decode(h).ok()).and_then(|b| <[u8; 32]>::try_from(b).ok()) {
            Some(b) => crypto::HubKey::from_bytes(b),
            None => {
                let k = crypto::HubKey::generate();
                let _ = hub.storage.set(K_HUB_KEY, &hex::encode(k.secret_bytes()));
                k
            }
        };
        let hub_id = match hub.storage.get::<String>(K_HUB_ID).ok().flatten() {
            Some(id) => id,
            None => {
                let id = crypto::random_id(12);
                let _ = hub.storage.set(K_HUB_ID, &id);
                id
            }
        };
        Mobile {
            hub,
            integrations: OnceCell::new(),
            auth: OnceCell::new(),
            key,
            hub_id,
            pairs: Mutex::new(HashMap::new()),
            short_guard: Mutex::new(ShortGuard::default()),
            apns: Mutex::new(None),
            apns_base: Mutex::new(None),
            webhook_limit: Limiter::new(WEBHOOK_PER_MIN),
            unknown_limit: Limiter::new(30),
            register_limit: Limiter::new(REGISTER_PER_MIN),
            lookup_limit: Limiter::new(LOOKUP_PER_MIN),
            lock: tokio::sync::Mutex::new(()),
            started: Default::default(),
        }
    }

    /// Attach the services it needs and start: notify services for paired phones, location
    /// privacy rules, the retention purge (idempotent; called when the API router is built).
    pub fn init(hub: &Arc<Hub>, integrations: Arc<IntegrationManager>, auth: Arc<Auth>) -> Arc<Mobile> {
        let m = Mobile::of(hub);
        let _ = m.integrations.set(integrations);
        let _ = m.auth.set(auth);
        if m.started.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return m;
        }
        m.register_all_service(&m);
        for d in m.devices() {
            m.register_notify(&d);
        }
        m.rebuild_privacy();
        if tokio::runtime::Handle::try_current().is_ok() {
            let w = Arc::downgrade(&m);
            let mut sd = hub.shutdown_signal();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(6 * 3600));
                loop {
                    tokio::select! {
                        _ = tick.tick() => {}
                        _ = sd.changed() => break,
                    }
                    let Some(m) = w.upgrade() else { break };
                    // Person entries load after the router is built: refresh the rules too.
                    m.rebuild_privacy();
                    let m2 = m.clone();
                    match tokio::task::spawn_blocking(move || m2.purge_locations(Utc::now())).await {
                        Ok(Ok(n)) if n > 0 => tracing::info!("phone location history: pruned {n} points"),
                        Ok(Err(e)) => tracing::warn!("phone location history purge: {e:#}"),
                        _ => {}
                    }
                }
            });
        }
        m
    }

    fn auth(&self) -> Result<&Arc<Auth>> {
        self.auth.get().ok_or_else(|| anyhow!("phone pairing is not available"))
    }

    pub fn hub_pub(&self) -> String {
        self.key.public_b64()
    }

    pub fn keys(&self, d: &Device) -> Result<crypto::Keys> {
        self.key.keys_for(&crypto::parse_pub(&d.phone_pub)?)
    }

    // ------------------------------------------------------------ settings

    pub fn settings(&self) -> Settings {
        self.hub.storage.get(K_SETTINGS).ok().flatten().unwrap_or_default()
    }

    /// Save settings. `apns.key_p8` empty keeps the stored key (write-only secret); `clear_key` removes it.
    pub fn save_settings(&self, mut s: Settings, clear_key: bool) -> Result<Settings> {
        let old = self.settings();
        s.home_ssids = s.home_ssids.into_iter().map(|x| x.trim().to_owned()).filter(|x| !x.is_empty() && x.len() <= 32).collect();
        s.home_ssids.dedup();
        if s.home_ssids.len() > 20 {
            bail!("at most 20 home Wi-Fi networks");
        }
        if !s.min_accuracy_m.is_finite() || !(10.0..=5000.0).contains(&s.min_accuracy_m) {
            bail!("accuracy threshold must be 10–5000 m");
        }
        if !(1..=3650).contains(&s.location_retention_days) {
            bail!("location history must be kept 1–3650 days");
        }
        if s.apns.environment.is_empty() {
            s.apns.environment = "production".into();
        }
        if !matches!(s.apns.environment.as_str(), "production" | "sandbox") {
            bail!("APNs environment must be production or sandbox");
        }
        for v in [&mut s.apns.key_id, &mut s.apns.team_id, &mut s.apns.bundle_id] {
            *v = v.trim().to_owned();
        }
        if s.apns.key_p8.trim().is_empty() {
            s.apns.key_p8 = if clear_key { String::new() } else { old.apns.key_p8 };
        } else {
            s.apns.key_p8 = s.apns.key_p8.trim().to_owned();
            push::check_key(&s.apns.key_p8)?;
        }
        self.hub.storage.set(K_SETTINGS, &s)?;
        *self.apns.lock() = None;
        Ok(s)
    }

    /// Test hook: send APNs requests to this base URL.
    pub fn set_apns_base_for_tests(&self, base: Option<String>) {
        *self.apns_base.lock() = base;
        *self.apns.lock() = None;
    }

    fn apns(&self) -> Option<Arc<Apns>> {
        let mut g = self.apns.lock();
        if g.is_none() {
            let cfg = self.settings().apns;
            if cfg.configured() {
                *g = Some(Arc::new(Apns::new(cfg, self.apns_base.lock().clone())));
            }
        }
        g.clone()
    }

    // ------------------------------------------------------------ registry

    pub fn devices(&self) -> Vec<Device> {
        let mut v: Vec<Device> = self.hub.storage.scan::<Device>(K_DEVICE).unwrap_or_default().into_iter().map(|(_, d)| d).collect();
        v.sort_by_key(|d| d.created_at);
        v
    }

    pub fn device(&self, id: &str) -> Option<Device> {
        self.hub.storage.get(&format!("{K_DEVICE}{id}")).ok().flatten()
    }

    pub fn by_webhook(&self, webhook_id: &str) -> Option<Device> {
        self.devices().into_iter().find(|d| d.webhook_id == webhook_id)
    }

    pub fn by_token_id(&self, token_id: &str) -> Option<Device> {
        self.devices().into_iter().find(|d| d.token_id == token_id)
    }

    pub fn save(&self, d: &Device) -> Result<()> {
        self.hub.storage.set(&format!("{K_DEVICE}{}", d.id), d)
    }

    /// Frequent updates (counter, last seen): spare the flash.
    pub fn save_lazy(&self, d: &Device) -> Result<()> {
        self.hub.storage.set_lazy(&format!("{K_DEVICE}{}", d.id), d)
    }

    /// The phones `user` may see and manage: their own; admins those of the users they manage
    /// (the owner: all; admins: not the owner's or other admins').
    pub fn visible_to(&self, user: &User) -> Vec<Device> {
        self.devices().into_iter().filter(|d| self.may_manage(user, d)).collect()
    }

    pub fn may_manage(&self, user: &User, d: &Device) -> bool {
        if d.user_id == user.id {
            return true;
        }
        if !user.role.is_admin() {
            return false;
        }
        match self.auth().ok().map(|a| a.user(&d.user_id)) {
            Some(Some(owner)) => crate::auth::may_manage(user, &owner),
            // The account is gone: any admin may clean up.
            _ => true,
        }
    }

    // ------------------------------------------------------------ pairing

    /// A one-time pair code for `for_user` (the actor's own phone; admins may add phones for others).
    /// Returns the QR payload.
    pub fn create_pair(&self, actor: &User, for_user: &User, local_url: &str, remote_url: Option<String>) -> Result<Value> {
        // A phone's token does not expire with the session or the guest link it came from:
        // children and guests get a phone from an admin.
        if actor.role <= crate::auth::Role::Restricted {
            return Err(
                crate::i18n::error(crate::i18n::Msg::new("mobile.pair.ask_admin")).context(crate::auth::Forbidden("this account cannot pair devices".into()))
            );
        }
        if actor.id != for_user.id && !actor.role.is_admin() {
            return Err(crate::i18n::error(crate::i18n::Msg::new("mobile.pair.others_admin_only"))
                .context(crate::auth::Forbidden("only admins can add a phone for someone else".into())));
        }
        // The phone's token acts as `for_user`: never for someone the actor cannot manage (an admin → the owner).
        if actor.id != for_user.id && !crate::auth::may_manage(actor, for_user) {
            return Err(crate::i18n::error(crate::i18n::Msg::new("mobile.pair.not_manageable"))
                .context(crate::auth::Forbidden("only the owner can add a phone for the owner or an admin".into())));
        }
        let code = crypto::random_id(16);
        let now = Utc::now();
        let expires_at = now + Duration::seconds(PAIR_TTL_S);
        let mut qr = json!({
            "v": 1,
            "hub_id": self.hub_id,
            "name": self.hub.core_config().location_name,
            "local_url": local_url.trim_end_matches('/'),
            "pair_code": code,
            "hub_pub": self.hub_pub(),
        });
        if let Some(r) = remote_url.filter(|r| !r.is_empty()) {
            qr["remote_url"] = json!(r.trim_end_matches('/'));
        }
        let locked = self.short_locked_until(now);
        let short = {
            let mut p = self.pairs.lock();
            p.retain(|_, x| x.expires_at > now);
            if p.len() > 100 || p.values().filter(|x| x.by == actor.id).count() >= PAIRS_PER_USER {
                bail!("too many open pairing codes; try again in a few minutes");
            }
            // Same session as the QR: single use, same expiry, same user. Off while locked.
            let short = locked.is_none().then(|| loop {
                let s = short_code::generate();
                let id = short_code::lookup_id(&s);
                if !p.values().any(|x| x.short == Some(id)) {
                    break (s, id);
                }
            });
            p.insert(
                code.clone(),
                Pair { user_id: for_user.id.clone(), by: actor.id.clone(), expires_at, short: short.as_ref().map(|s| s.1), payload: qr.clone() },
            );
            short.map(|s| s.0)
        };
        let mut out = json!({ "qr": qr.to_string(), "payload": qr, "expires_at": expires_at, "user_id": for_user.id, "short_code": null, "check_code": null, "short_locked_until": locked });
        if let Some(s) = short {
            out["short_code"] = json!(short_code::display(&s));
            out["check_code"] = json!(short_code::check_code(&self.key.public(), &s));
        }
        Ok(out)
    }

    /// Short codes are off (too many failed lookups hub-wide) until this time.
    pub fn short_locked_until(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.short_guard.lock().locked_until.filter(|t| *t > now)
    }

    /// Start pairing with a short code: `lookup` = hex of `short_code::lookup_id`. Returns the QR
    /// payload of that session and uses up the short code (the session's `pair_code` stays valid
    /// for `register`). Failures count against the client address and the hub-wide budget.
    pub fn lookup_short(&self, lookup: &str, ip: &str, now: DateTime<Utc>) -> std::result::Result<Value, LookupError> {
        let mut g = self.short_guard.lock();
        if let Some(t) = g.locked_until.filter(|t| *t > now) {
            return Err(LookupError::Locked((t - now).num_seconds().max(1)));
        }
        let window = Duration::seconds(SHORT_WINDOW_S);
        if g.by_ip.len() >= LIMITER_KEYS && !g.by_ip.contains_key(ip) {
            g.by_ip.retain(|_, (start, _)| *start + window > now);
            if g.by_ip.len() >= LIMITER_KEYS {
                return Err(LookupError::Wait(SHORT_WINDOW_S));
            }
        }
        let e = g.by_ip.entry(ip.to_owned()).or_insert((now, 0));
        if e.0 + window <= now {
            *e = (now, 0);
        }
        if e.1 >= SHORT_IP_FAILS {
            return Err(LookupError::Wait((e.0 + window - now).num_seconds().max(1)));
        }
        let wanted: Option<[u8; 32]> = hex::decode(lookup.trim()).ok().and_then(|b| b.try_into().ok());
        {
            let mut pairs = self.pairs.lock();
            pairs.retain(|_, x| x.expires_at > now);
            if let Some(w) = wanted {
                // Compare against every open code (no early exit), then take the match.
                let mut hit: Option<String> = None;
                for (k, p) in pairs.iter() {
                    let same = p.short.is_some_and(|s| short_code::ct_eq(&s, &w));
                    if same {
                        hit = Some(k.clone());
                    }
                }
                if let Some(p) = hit.and_then(|k| pairs.get_mut(&k)) {
                    p.short = None;
                    return Ok(p.payload.clone());
                }
            }
        }
        // A failure: this address and the hub-wide budget.
        if let Some(e) = g.by_ip.get_mut(ip) {
            e.1 += 1;
        }
        g.recent.retain(|t| *t + window > now);
        g.recent.push_back(now);
        if g.recent.len() >= SHORT_GLOBAL_FAILS {
            g.recent.clear();
            g.locked_until = Some(now + Duration::seconds(SHORT_LOCK_S));
            for p in self.pairs.lock().values_mut() {
                p.short = None;
            }
            tracing::warn!(
                "phone pairing: {SHORT_GLOBAL_FAILS} wrong short codes within {} min; open short codes invalidated, short codes off for {} min",
                SHORT_WINDOW_S / 60,
                SHORT_LOCK_S / 60
            );
            return Err(LookupError::Locked(SHORT_LOCK_S));
        }
        Err(LookupError::Invalid)
    }

    /// Test hook: make every open pair code expired.
    #[cfg(test)]
    pub fn expire_pairs(&self) {
        for p in self.pairs.lock().values_mut() {
            p.expires_at = Utc::now() - Duration::seconds(1);
        }
    }

    /// Test hook: open sessions that still have a short code.
    #[cfg(test)]
    pub fn open_short_codes(&self) -> usize {
        self.pairs.lock().values().filter(|p| p.short.is_some()).count()
    }

    /// Consume a pair code → the user it was made for.
    fn take_pair(&self, code: &str) -> Result<String> {
        let p = self.pairs.lock().remove(code.trim());
        match p {
            Some(p) if p.expires_at > Utc::now() => Ok(p.user_id),
            Some(_) => Err(crate::i18n::error(crate::i18n::Msg::new("mobile.pair.expired"))),
            None => Err(crate::i18n::error(crate::i18n::Msg::new("mobile.pair.invalid"))),
        }
    }

    /// Register a phone with a pair code: token, device registry entry, tracker linked to the
    /// user's person, `notify.mobile_<slug>`.
    pub async fn register(self: &Arc<Self>, r: RegisterReq) -> Result<Value> {
        let name = r.device_name.trim().to_owned();
        if name.is_empty() || name.chars().count() > 64 {
            bail!("device_name required (at most 64 characters)");
        }
        for (k, v) in [("model", &r.model), ("os", &r.os), ("os_version", &r.os_version), ("app_version", &r.app_version), ("app_id", &r.app_id)] {
            if v.len() > 128 {
                bail!("{k} too long");
            }
        }
        let phone_pub = crypto::parse_pub(&r.phone_pub)?;
        let platform = r.push_platform.clone().unwrap_or_else(|| "none".into());
        if !matches!(platform.as_str(), "apns" | "fcm" | "none") {
            bail!("push_platform must be apns, fcm or none");
        }
        let push_token = clean_push_token(r.push_token.as_deref())?;
        // Validate everything before using up the code.
        self.key.keys_for(&phone_pub)?;
        let user_id = self.take_pair(&r.pair_code)?;
        let auth = self.auth()?.clone();
        let user = auth.user(&user_id).ok_or_else(|| anyhow!("the account this code was made for no longer exists"))?;
        let id = ulid::Ulid::new().to_string().to_lowercase();
        let base = match slugify(&name) {
            s if s.is_empty() => "phone".to_owned(),
            s => s,
        };
        let taken: Vec<String> = self.devices().into_iter().map(|d| d.slug).collect();
        let mut slug = base.clone();
        let mut n = 2;
        while taken.contains(&slug) || self.hub.services.handler("notify", &format!("mobile_{slug}")).is_some() {
            slug = format!("{base}_{n}");
            n += 1;
        }
        let (token, info) = auth.issue_with(&user.id, &format!("Phone: {name}"), TokenKind::Mobile, None, None)?;
        let mut d = Device {
            id: id.clone(),
            user_id: user.id.clone(),
            name: name.clone(),
            slug,
            model: r.model.trim().into(),
            os: r.os.trim().into(),
            os_version: r.os_version.trim().into(),
            app_version: r.app_version.trim().into(),
            app_id: r.app_id.trim().into(),
            push_platform: platform,
            push_token,
            push_e2e: r.push_e2e.unwrap_or(true),
            phone_pub: base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, phone_pub),
            webhook_id: crypto::random_id(32),
            token_id: info.id,
            tracker: String::new(),
            created_at: Utc::now(),
            last_seen: Some(Utc::now()),
            ..Default::default()
        };
        self.upsert_registry_device(&d);
        d.tracker = self.hub.register_entity(PLATFORM, Some(&format!("{id}_tracker")), "device_tracker", &d.slug, Some(d.device_registry_id()), None, None);
        let mut a = tracker_attrs(&d);
        a.insert("source_type".into(), json!("gps"));
        self.hub.set_state(&d.tracker, crate::core::STATE_UNKNOWN, a, Context::user(user.id.clone()));
        self.save(&d)?;
        self.register_notify(&d);
        let person = match self.link_person(&user, &d.tracker).await {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!("phone {}: linking to a person failed: {e:#}", d.name);
                None
            }
        };
        self.rebuild_privacy();
        Ok(json!({
            "device_id": d.id,
            "token": token,
            "webhook_id": d.webhook_id,
            "hub_pub": self.hub_pub(),
            "user": { "id": user.id, "name": user.display_name() },
            "device_tracker": d.tracker,
            "person": person,
            "notify_service": format!("notify.{}", d.notify_service()),
            "push_e2e": d.push_e2e,
        }))
    }

    fn upsert_registry_device(&self, d: &Device) {
        let manufacturer = if d.os.to_lowercase().contains("ios") || d.model.to_lowercase().contains("iphone") || d.model.to_lowercase().contains("ipad") {
            Some("Apple".to_owned())
        } else {
            None
        };
        let existing = self.hub.registry.device(&d.device_registry_id());
        self.hub.registry.upsert_device(crate::core::registry::Device {
            id: d.device_registry_id(),
            name: d.name.clone(),
            manufacturer,
            model: (!d.model.is_empty()).then(|| d.model.clone()),
            sw_version: (!d.os_version.is_empty()).then(|| format!("{} {}", d.os, d.os_version).trim().to_owned()),
            hw_version: None,
            platform: PLATFORM.into(),
            identifiers: vec![format!("{PLATFORM}:{}", d.id)],
            area_id: existing.and_then(|e| e.area_id),
            ..Default::default()
        });
    }

    /// Attach the tracker to the user's person (an entry with this `user_id`, else one with the
    /// user's name and no user, else a new one). Returns the person entity id.
    async fn link_person(&self, user: &User, tracker: &str) -> Result<Option<String>> {
        let Some(im) = self.integrations.get() else { return Ok(None) };
        if im.get("person").is_none() {
            return Ok(None);
        }
        let persons: Vec<_> = im.entries().into_iter().filter(|e| e.domain == "person").collect();
        let uid = |e: &crate::integrations::ConfigEntry| e.options.get("user_id").and_then(Value::as_str).map(str::to_owned);
        let name = user.display_name();
        let found = persons.iter().find(|e| uid(e).as_deref() == Some(user.id.as_str())).or_else(|| {
            persons.iter().find(|e| {
                uid(e).is_none()
                    && (e.title.eq_ignore_ascii_case(&name) || e.options.get("name").and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(&name)))
            })
        });
        let entry = match found {
            Some(e) => {
                let mut o = e.options.clone();
                let mut list = o.get("device_trackers").map(value_to_list).unwrap_or_default();
                if !list.iter().any(|t| t == tracker) {
                    list.push(tracker.to_owned());
                }
                o.insert("device_trackers".into(), json!(list.join(", ")));
                o.insert("user_id".into(), json!(user.id));
                im.update_entry(&e.entry_id, None, Some(o), None).await?
            }
            None => {
                let mut o = Map::new();
                o.insert("name".into(), json!(name));
                o.insert("user_id".into(), json!(user.id));
                o.insert("device_trackers".into(), json!(tracker));
                im.create_entry("person", &name, o).await?
            }
        };
        Ok(im.entry_entities(&entry).into_iter().find(|e| e.starts_with("person.")))
    }

    /// Read-modify-write a stored phone under the phone lock. `None`: no such phone.
    pub async fn update_device<R>(&self, id: &str, f: impl FnOnce(&mut Device) -> Result<R>) -> Result<Option<(Device, R)>> {
        let _g = self.lock.lock().await;
        let Some(mut d) = self.device(id) else { return Ok(None) };
        let r = f(&mut d)?;
        self.save(&d)?;
        Ok(Some((d, r)))
    }

    /// Revoke a phone: token, push token, notify service, webhook; the tracker becomes unavailable.
    pub async fn revoke(&self, id: &str) -> Result<bool> {
        // Under the phone lock: a webhook call in flight must not write the phone back.
        let _g = self.lock.lock().await;
        let Some(d) = self.device(id) else { return Ok(false) };
        if let Ok(a) = self.auth() {
            a.revoke_id(&d.token_id)?;
        }
        self.hub.services.unregister("notify", &d.notify_service());
        if let Some(s) = self.hub.states.get(&d.tracker) {
            let mut a = s.attributes.clone();
            crate::core::privacy::strip(&mut a);
            self.hub.set_state(&d.tracker, crate::core::STATE_UNAVAILABLE, a, Context::new());
        }
        self.hub.storage.delete(&format!("{K_DEVICE}{id}"))?;
        self.rebuild_privacy();
        Ok(true)
    }

    pub async fn rename(&self, id: &str, name: &str) -> Result<Device> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            bail!("name required (at most 64 characters)");
        }
        let rename = |d: &mut Device| {
            d.name = name.to_owned();
            Ok(())
        };
        let (d, _) = self.update_device(id, rename).await?.ok_or_else(|| anyhow!("phone not found"))?;
        self.hub.registry.update_device(&d.device_registry_id(), |x| x.rename(d.name.clone()));
        if let Some(s) = self.hub.states.get(&d.tracker) {
            let mut a = s.attributes.clone();
            a.insert("friendly_name".into(), json!(d.name));
            self.hub.set_state(&d.tracker, &s.state, a, Context::new());
        }
        Ok(d)
    }

    pub async fn set_push_e2e(&self, id: &str, on: bool) -> Result<Device> {
        let set = |d: &mut Device| {
            d.push_e2e = on;
            Ok(())
        };
        Ok(self.update_device(id, set).await?.ok_or_else(|| anyhow!("phone not found"))?.0)
    }

    // ------------------------------------------------------------ privacy + retention

    pub fn visibility(&self, user_id: &str) -> Visibility {
        self.hub.storage.get(&format!("{K_PRIVACY}{user_id}")).ok().flatten().unwrap_or_default()
    }

    pub fn set_visibility(&self, user_id: &str, v: Visibility) -> Result<()> {
        self.hub.storage.set(&format!("{K_PRIVACY}{user_id}"), &v)?;
        self.rebuild_privacy();
        Ok(())
    }

    /// Entities whose coordinates belong to someone: persons linked to a user, their trackers and
    /// every phone tracker.
    pub fn owned_location_entities(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        if let Some(im) = self.integrations.get() {
            for e in im.entries().into_iter().filter(|e| e.domain == "person") {
                let Some(uid) = e.options.get("user_id").and_then(Value::as_str).map(str::to_owned) else { continue };
                for id in im.entry_entities(&e) {
                    out.insert(id, uid.clone());
                }
                for t in e.options.get("device_trackers").map(value_to_list).unwrap_or_default() {
                    out.insert(t, uid.clone());
                }
            }
        }
        for d in self.devices() {
            out.insert(d.tracker.clone(), d.user_id.clone());
        }
        out
    }

    pub fn rebuild_privacy(&self) {
        let mut cache: HashMap<String, Visibility> = HashMap::new();
        let rules = self
            .owned_location_entities()
            .into_iter()
            .map(|(e, owner)| {
                let visibility = *cache.entry(owner.clone()).or_insert_with(|| self.visibility(&owner));
                (e, Rule { owner, visibility })
            })
            .collect();
        self.hub.location_privacy.set_rules(rules);
    }

    /// Drop phone tracker points older than the retention and strip coordinates from older
    /// points of the persons they belong to. Returns rows touched.
    pub fn purge_locations(&self, now: DateTime<Utc>) -> Result<usize> {
        let before = now - Duration::days(self.settings().location_retention_days as i64);
        let trackers: Vec<String> = self.devices().into_iter().map(|d| d.tracker).collect();
        let mut n = 0;
        for (entity, _) in self.owned_location_entities() {
            n += if trackers.contains(&entity) {
                self.hub.storage.history_prune_entity(&entity, before, None)?
            } else {
                self.hub.storage.history_prune_entity(&entity, before, Some(crate::core::privacy::LOCATION_ATTRS))?
            };
        }
        Ok(n)
    }

    // ------------------------------------------------------------ push

    fn register_notify(&self, d: &Device) {
        let id = d.id.clone();
        let w = Arc::downgrade(&Mobile::of(&self.hub));
        // Members may notify their own phones; other people's phones and critical alerts need
        // an admin (or an automation / script, which run as the hub) — see `sender_check`.
        self.hub.register_service_access(
            crate::core::Access::Control,
            "notify",
            &d.notify_service(),
            &format!("Notify {}", d.name),
            &format!("Push a notification to the Alfred app on {}", d.name),
            notify_fields(),
            Arc::new(move |_hub, call: crate::core::ServiceCall| {
                let (w, id) = (w.clone(), id.clone());
                Box::pin(async move {
                    let m = w.upgrade().ok_or_else(|| anyhow!("phone service stopped"))?;
                    let note = Note::from_call(&call.data)?;
                    m.push(&id, &note).await
                }) as futures::future::BoxFuture<'static, Result<Value>>
            }),
        );
    }

    fn register_all_service(&self, me: &Arc<Mobile>) {
        let w = Arc::downgrade(me);
        // Members may notify every phone, but not with a critical alert (`sender_check`).
        self.hub.register_service_access(
            crate::core::Access::Control,
            "notify",
            "mobile_all",
            "Notify all phones",
            "Push a notification to every phone with the Alfred app",
            notify_fields(),
            Arc::new(move |_hub, call: crate::core::ServiceCall| {
                let w = w.clone();
                Box::pin(async move {
                    let m = w.upgrade().ok_or_else(|| anyhow!("phone service stopped"))?;
                    let note = Note::from_call(&call.data)?;
                    let ids: Vec<String> = m.devices().into_iter().filter(|d| d.push_token.is_some()).map(|d| d.id).collect();
                    let mut sent = 0;
                    let mut errors = vec![];
                    for id in ids {
                        match m.push(&id, &note).await {
                            Ok(_) => sent += 1,
                            Err(e) => errors.push(format!("{id}: {e:#}")),
                        }
                    }
                    Ok(json!({ "sent": sent, "errors": errors }))
                }) as futures::future::BoxFuture<'static, Result<Value>>
            }),
        );
    }

    /// Push one notification to a phone. A token APNs reports gone is dropped.
    pub async fn push(&self, device_id: &str, note: &Note) -> Result<Value> {
        let d = self.device(device_id).ok_or_else(|| anyhow!("phone not found"))?;
        let token = d.push_token.clone().ok_or_else(|| anyhow!("{} has no push token yet (open the Alfred app on it)", d.name))?;
        let provider: Arc<dyn PushProvider> = match d.push_platform.as_str() {
            "apns" => self.apns().ok_or_else(|| anyhow!("Apple push is not set up (Settings › Phones)"))?,
            "fcm" => Arc::new(push::Fcm),
            _ => bail!("{} does not receive push notifications", d.name),
        };
        let payload = if d.push_e2e {
            let keys = self.keys(&d)?;
            let (t, b) = (crate::i18n::Msg::new("mobile.push.fallback_title").en(), crate::i18n::Msg::new("mobile.push.fallback_body").en());
            let mut p = note.apns_encrypted(&keys.push, &d.id, &t, &b);
            p["aps"]["alert"]["title-loc-key"] = json!("ALFRED_FALLBACK_TITLE");
            p["aps"]["alert"]["loc-key"] = json!("ALFRED_FALLBACK_BODY");
            p
        } else {
            note.apns_plain()
        };
        let opts = SendOpts { collapse_id: note.tag.clone(), critical: note.critical };
        if !note.actions.is_empty() {
            // Remember the buttons: a tap on this phone may answer them (once).
            let ids: Vec<String> = note.actions.iter().map(|a| a.id.clone()).collect();
            self.update_device(&d.id, |cur| {
                let cutoff = Utc::now() - Duration::days(PENDING_ACTIONS_DAYS);
                cur.pending_actions.retain(|p| p.at > cutoff);
                cur.pending_actions.push(PendingActions { ids, at: Utc::now() });
                let extra = cur.pending_actions.len().saturating_sub(PENDING_ACTIONS);
                cur.pending_actions.drain(..extra);
                Ok(())
            })
            .await?;
        }
        match provider.send(&token, &payload, &opts).await {
            Delivery::Sent => Ok(json!({ "sent": true, "device_id": d.id })),
            Delivery::TokenInvalid(reason) => {
                self.update_device(&d.id, |cur| {
                    cur.push_token = None;
                    Ok(())
                })
                .await?;
                bail!("{}: push token rejected ({reason}); it was removed until the app registers again", d.name)
            }
            Delivery::RateLimited => bail!("Apple push rate limit reached; try again later"),
            Delivery::Failed(e) => bail!("{e}"),
        }
    }
}

fn notify_fields() -> Value {
    json!({
        "message": { "description": "Message text", "example": "The front door is open", "required": true },
        "title": { "description": "Title", "example": "Front door" },
        "data": { "description": "url (app link #/…), actions [{id, title, destructive?, auth_required?}], sound, critical, thread_id, tag, image (hub path /api/…)", "example": { "url": "#/entity/lock.front", "actions": [{ "id": "LOCK", "title": "Lock" }], "tag": "front_door" } }
    })
}

/// A push token as sent by the app (hex for APNs; FCM tokens are longer, URL-safe text).
pub fn clean_push_token(t: Option<&str>) -> Result<Option<String>> {
    let Some(t) = t.map(str::trim).filter(|t| !t.is_empty()) else { return Ok(None) };
    if t.len() > 4096 || !t.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')) {
        bail!("invalid push_token");
    }
    Ok(Some(t.to_owned()))
}

pub(crate) fn tracker_attrs(d: &Device) -> Attributes {
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(d.name));
    a.insert("icon".into(), json!("cellphone"));
    a.insert("device_id".into(), json!(d.id));
    a
}

/// Consume the newest remembered notification offering `action` (all of its buttons).
/// `false`: this phone was not offered that action (recently).
pub(crate) fn take_pending_action(d: &mut Device, action: &str, now: DateTime<Utc>) -> bool {
    let cutoff = now - Duration::days(PENDING_ACTIONS_DAYS);
    d.pending_actions.retain(|p| p.at > cutoff);
    match d.pending_actions.iter().rposition(|p| p.ids.iter().any(|i| i == action)) {
        Some(i) => {
            d.pending_actions.remove(i);
            true
        }
        None => false,
    }
}
