//! `rainbird`: Rain Bird irrigation controllers with the LNK / LNK2 WiFi module (ESP-ME3, ESP-TM2,
//! ST8x-WiFi, …) over the local API: `POST http://<host>/stick`, JSON-RPC `tunnelSip` carrying Rain
//! Bird's SIP command bytes as hex, encrypted with the controller password (protocol as documented by
//! the open-source pyrainbird library).
//!
//! Encryption: key = SHA-256(password), AES-256-CBC with a random IV, plaintext zero-padded to 16 bytes;
//! body = SHA-256(plaintext) ‖ IV ‖ ciphertext. Replies use the same framing.
//!
//! Entities: a switch per available zone (on = run for `duration` minutes from the service data, else
//! the entry's default; off = stop watering), the rain sensor (`binary_sensor`), the rain delay in days
//! (`number`, 0–14). `rainbird.start_irrigation {entity_id, duration}` and `rainbird.set_rain_delay
//! {entity_id, duration}` forward to those entities. The controller handles one request at a time:
//! requests are serialised.
//!
//! Rain skip (smart move): once a day at `skip_check_at` (default 05:00, before the usual morning run),
//! when the weather forecast (`weather.get_forecasts`, hourly) expects at least `skip_rain_mm` of rain in
//! the next 24 h and no rain delay is set, Alfred sets a one-day rain delay and logs the move (domain
//! "irrigation") with the water saved (`litres_per_day`) and its cost (`water_price` per m³), when set.

use super::{Integration, Meta, SetupCtx};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall, Target};
use crate::moves::{Amount, Move};
use anyhow::{anyhow, bail, Context as _, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration as CDuration, NaiveDate, NaiveTime, Utc};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;

pub const DOMAIN: &str = "rainbird";
const MAX_DELAY_DAYS: f64 = 14.0;

// ---------------------------------------------------------------- framing

fn aes256_cbc(key: &[u8; 32], iv: &[u8; 16], data: &mut [u8], encrypt: bool) {
    use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
    let cipher = aes::Aes256::new(key.into());
    let mut prev = *iv;
    for chunk in data.chunks_mut(16) {
        if encrypt {
            for (b, p) in chunk.iter_mut().zip(prev.iter()) {
                *b ^= p;
            }
            cipher.encrypt_block(chunk.try_into().expect("16-byte chunk"));
            prev.copy_from_slice(chunk);
        } else {
            let mut cur = [0u8; 16];
            cur.copy_from_slice(chunk);
            cipher.decrypt_block(chunk.try_into().expect("16-byte chunk"));
            for (b, p) in chunk.iter_mut().zip(prev.iter()) {
                *b ^= p;
            }
            prev = cur;
        }
    }
}

fn key(password: &str) -> [u8; 32] {
    Sha256::digest(password.as_bytes()).into()
}

/// SHA-256(plain) ‖ IV ‖ AES-256-CBC(plain zero-padded).
pub fn encrypt(password: &str, plain: &[u8], iv: [u8; 16]) -> Vec<u8> {
    let mut buf = plain.to_vec();
    buf.resize(plain.len().div_ceil(16) * 16, 0);
    aes256_cbc(&key(password), &iv, &mut buf, true);
    let mut out = Sha256::digest(plain).to_vec();
    out.extend_from_slice(&iv);
    out.extend(buf);
    out
}

/// Inverse of [`encrypt`]: checks the digest (with or without the padding) and strips the padding.
pub fn decrypt(password: &str, body: &[u8]) -> Result<Vec<u8>> {
    if body.len() < 64 || (body.len() - 48) % 16 != 0 {
        bail!("bad encrypted reply length {}", body.len());
    }
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&body[32..48]);
    let mut buf = body[48..].to_vec();
    aes256_cbc(&key(password), &iv, &mut buf, false);
    let trimmed = |b: &[u8], set: &[u8]| -> usize { b.len() - b.iter().rev().take_while(|x| set.contains(x)).count() };
    let candidates = [buf.len(), trimmed(&buf, &[0]), trimmed(&buf, &[0, 0x10])];
    if !candidates.iter().any(|n| Sha256::digest(&buf[..*n]).as_slice() == &body[..32]) {
        bail!("reply does not decrypt (wrong password?)");
    }
    let n = trimmed(&buf, &[0, 0x10, b'\n', b' ', b'\r', b'\t']);
    buf.truncate(n);
    Ok(buf)
}

/// Zone numbers (1-based) set in a station bit mask: bytes left to right, low bit first.
pub fn zones_in(mask: &str) -> Vec<u32> {
    let mut out = vec![];
    for (i, b) in mask.as_bytes().chunks(2).enumerate() {
        let byte = std::str::from_utf8(b).ok().and_then(|s| u8::from_str_radix(s, 16).ok()).unwrap_or(0);
        for bit in 0..8 {
            if byte & (1 << bit) != 0 {
                out.push(i as u32 * 8 + bit + 1);
            }
        }
    }
    out
}

fn field(resp: &str, pos: usize, len: usize) -> Result<u32> {
    let s = resp.get(pos..pos + len).ok_or_else(|| anyhow!("short reply {resp}"))?;
    u32::from_str_radix(s, 16).map_err(|_| anyhow!("bad reply {resp}"))
}

// ---------------------------------------------------------------- client

pub struct Client {
    http: reqwest::Client,
    url: String,
    password: String,
    /// The controller answers one request at a time.
    busy: tokio::sync::Mutex<()>,
}

impl Client {
    pub fn new(url: String, password: String) -> Result<Self> {
        Ok(Self { http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?, url, password, busy: tokio::sync::Mutex::new(()) })
    }

    /// One SIP command; returns the reply hex (upper case) after checking its code.
    async fn sip(&self, data: &str, expect: &str) -> Result<String> {
        let _g = self.busy.lock().await;
        let id = Utc::now().timestamp_millis() as f64 / 1000.0;
        let req = json!({ "id": id, "jsonrpc": "2.0", "method": "tunnelSip", "params": { "data": data, "length": data.len() / 2 } });
        let body = encrypt(&self.password, req.to_string().as_bytes(), rand::random());
        let r = self.http.post(&self.url).header("Content-Type", "application/octet-stream").body(body).send().await?;
        match r.status().as_u16() {
            200 => {}
            403 => bail!("the controller refused the password"),
            430 => bail!("the controller is locked after wrong passwords; try again later"),
            503 => bail!("the controller is busy"),
            s => bail!("the controller answered HTTP {s}"),
        }
        let plain = decrypt(&self.password, &r.bytes().await?)?;
        let v: Value = serde_json::from_slice(&plain).context("reply is not JSON")?;
        if let Some(e) = v.get("error") {
            bail!("controller error: {}", e.get("message").and_then(Value::as_str).unwrap_or("unknown"));
        }
        let hex = v.pointer("/result/data").and_then(Value::as_str).ok_or_else(|| anyhow!("reply without data"))?.to_uppercase();
        match hex.get(..2) {
            Some(c) if c == expect => Ok(hex),
            Some("00") => bail!("the controller did not accept command {}", &data[..2]),
            _ => bail!("unexpected reply {hex} to {}", &data[..2]),
        }
    }

    pub async fn model(&self) -> Result<u32> {
        field(&self.sip("02", "82").await?, 2, 4)
    }
    pub async fn serial(&self) -> Result<String> {
        Ok(self.sip("05", "85").await?.get(2..18).unwrap_or_default().to_owned())
    }
    pub async fn available_zones(&self) -> Result<Vec<u32>> {
        let r = self.sip("0300", "83").await?;
        Ok(zones_in(r.get(4..12).unwrap_or_default()))
    }
    pub async fn active_zones(&self) -> Result<Vec<u32>> {
        let r = self.sip("3F00", "BF").await?;
        Ok(zones_in(r.get(4..12).unwrap_or_default()))
    }
    pub async fn rain_sensor(&self) -> Result<bool> {
        Ok(field(&self.sip("3E", "BE").await?, 2, 2)? != 0)
    }
    pub async fn rain_delay(&self) -> Result<u32> {
        field(&self.sip("36", "B6").await?, 2, 4)
    }
    pub async fn set_rain_delay(&self, days: u32) -> Result<()> {
        self.sip(&format!("37{days:04X}"), "01").await.map(drop)
    }
    pub async fn run_zone(&self, zone: u32, minutes: u32) -> Result<()> {
        self.sip(&format!("39{zone:04X}{minutes:02X}"), "01").await.map(drop)
    }
    pub async fn stop(&self) -> Result<()> {
        self.sip("40", "01").await.map(drop)
    }
}

// ---------------------------------------------------------------- integration

pub struct RainBird;

const META: Meta = Meta::new(
    DOMAIN,
    "Rain Bird",
    "Rain Bird irrigation controllers with the LNK WiFi module (local network): zones, rain sensor, rain delay, and skipping watering when rain is forecast",
);

#[async_trait]
impl Integration for RainBird {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host", "password"],
            "properties": {
                "host": { "type": "string", "title": "Controller address", "description": "IP address or host name of the controller" },
                "password": { "type": "string", "title": "Password", "format": "password", "description": "The controller password set in the Rain Bird app" },
                "name": { "type": "string", "title": "Name", "default": "Rain Bird" },
                "default_minutes": { "type": "integer", "title": "Run a zone for (minutes)", "default": 6, "minimum": 1, "maximum": 100 },
                "skip_rain_mm": { "type": "number", "title": "Skip watering when this much rain is forecast (mm, 0 = off)", "default": 5, "minimum": 0, "maximum": 100 },
                "skip_check_at": { "type": "string", "title": "Check the forecast at", "default": "05:00" },
                "litres_per_day": { "type": "number", "title": "Water used on a watering day (litres, for the saving)", "default": 0, "minimum": 0 },
                "water_price": { "type": "number", "title": "Water price per m³ (for the saving)", "default": 0, "minimum": 0 },
                "weather_entity": { "type": "string", "title": "Weather forecast (default: the first weather entity)" },
                "scan_seconds": { "type": "integer", "title": "Refresh every (seconds)", "default": 30, "minimum": 10, "maximum": 600 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?;
        let host = host.trim().trim_start_matches("http://").trim_end_matches('/').to_owned();
        if host.is_empty() || host.contains(['/', '?', '#', '@', ' ']) {
            bail!("host must be an IP address or host name");
        }
        let password = ctx.opt_str("password").filter(|p| !p.is_empty()).ok_or_else(|| anyhow!("password is required"))?;
        let url = ctx.opt_str("x_base_url").map(|b| format!("{b}/stick")).unwrap_or_else(|| format!("http://{host}/stick"));
        let client = Client::new(url, password)?;
        let model = client.model().await.map_err(|e| e.context(format!("no Rain Bird controller answered at {host}")))?;
        let serial = client.serial().await.unwrap_or_else(|_| host.clone());
        let zones = client.available_zones().await?;
        if zones.is_empty() {
            bail!("the controller reports no zones");
        }
        let name = ctx.opt_str("name").filter(|n| !n.is_empty()).unwrap_or_else(|| "Rain Bird".into());
        let device = super::webostv::device_for(DOMAIN, &name, "Rain Bird", Some(format!("model {model:04X}")), &format!("rainbird_{serial}"));
        let check_at = ctx.opt_str("skip_check_at").unwrap_or_else(|| "05:00".into());
        let check_at = NaiveTime::parse_from_str(&check_at, "%H:%M").map_err(|_| anyhow!("skip_check_at must be HH:MM"))?;
        let opts = Opts {
            default_minutes: ctx.opt_f64("default_minutes").unwrap_or(6.0).clamp(1.0, 100.0) as u32,
            skip_rain_mm: ctx.opt_f64("skip_rain_mm").unwrap_or(5.0).max(0.0),
            check_at,
            litres_per_day: ctx.opt_f64("litres_per_day").unwrap_or(0.0).max(0.0),
            water_price: ctx.opt_f64("water_price").unwrap_or(0.0).max(0.0),
            weather: ctx.opt_str("weather_entity").filter(|w| !w.is_empty()),
        };
        let ctl = Arc::new(Controller {
            hub: ctx.hub.clone(),
            client,
            name: name.clone(),
            key: format!("rainbird/{}/skip", ctx.entry.entry_id),
            opts,
            ids: Mutex::new(Ids::default()),
            last: Mutex::new(None),
        });
        let owner: Arc<dyn EntityOwner> = Arc::new(Owner(ctl.clone()));
        let mut ids = Ids {
            zones: zones
                .iter()
                .map(|z| (*z, ctx.add_entity(&format!("zone_{z}"), "switch", &format!("{name} Zone {z}"), Some(device.clone()), None, Some(owner.clone()))))
                .collect(),
            rain: ctx.add_entity("rain_sensor", "binary_sensor", &format!("{name} Rain sensor"), Some(device.clone()), None, None),
            delay: String::new(),
        };
        ids.delay = ctx.add_entity("rain_delay", "number", &format!("{name} Rain delay"), Some(device), None, Some(owner));
        *ctl.ids.lock() = ids;
        ctl.refresh().await;

        register_services(&ctx.hub);

        let every = Duration::from_secs(ctx.opt_f64("scan_seconds").unwrap_or(30.0).clamp(10.0, 600.0) as u64);
        ctx.spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                ctl.refresh().await;
                ctl.rain_skip(Utc::now()).await;
            }
        });
        Ok(())
    }
}

/// `rainbird.start_irrigation` / `rainbird.set_rain_delay`: the HA service names, forwarded to the
/// zone switch / rain-delay number of whichever controller owns the entity.
pub(crate) fn register_services(hub: &Arc<Hub>) {
    if hub.services.handler(DOMAIN, "start_irrigation").is_some() {
        return;
    }
    let fwd = |domain: &'static str, service: &'static str, key: &'static str| -> crate::core::services::ServiceFn {
        Arc::new(move |hub: Arc<Hub>, call: ServiceCall| {
            Box::pin(async move {
                if call.entity_ids.is_empty() {
                    bail!("entity_id required");
                }
                let mut data = Map::new();
                if let Some(v) = call.data.get("duration") {
                    data.insert(key.into(), v.clone());
                }
                hub.call_service(domain, service, Target::entities(call.entity_ids.clone()), data, call.context.child()).await?;
                Ok(Value::Null)
            })
        })
    };
    hub.register_service_access(
        crate::core::Access::Control,
        DOMAIN,
        "start_irrigation",
        "Start irrigation",
        "Water one Rain Bird zone for a number of minutes",
        json!({ "entity_id": { "description": "Zone switch", "required": true }, "duration": { "description": "Minutes (1–100)", "example": 10 } }),
        fwd("switch", "turn_on", "duration"),
    );
    hub.register_service_access(
        crate::core::Access::Control,
        DOMAIN,
        "set_rain_delay",
        "Set rain delay",
        "Pause a Rain Bird controller's watering programs for a number of days (0 = resume)",
        json!({ "entity_id": { "description": "The controller's rain delay number", "required": true }, "duration": { "description": "Days (0–14)", "example": 2, "required": true } }),
        fwd("number", "set_value", "value"),
    );
}

struct Opts {
    default_minutes: u32,
    skip_rain_mm: f64,
    check_at: NaiveTime,
    litres_per_day: f64,
    water_price: f64,
    weather: Option<String>,
}

#[derive(Default)]
struct Ids {
    zones: Vec<(u32, String)>,
    rain: String,
    delay: String,
}

#[derive(Clone)]
struct Status {
    active: Vec<u32>,
    rain: bool,
    delay: u32,
}

pub struct Controller {
    hub: Arc<Hub>,
    client: Client,
    name: String,
    /// Storage key: the last day the forecast was checked.
    key: String,
    opts: Opts,
    ids: Mutex<Ids>,
    last: Mutex<Option<Status>>,
}

impl Controller {
    async fn fetch(&self) -> Result<Status> {
        Ok(Status { active: self.client.active_zones().await?, rain: self.client.rain_sensor().await?, delay: self.client.rain_delay().await? })
    }

    async fn refresh(&self) {
        let s = match self.fetch().await {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::info!("rainbird {}: {e:#}", self.name);
                None
            }
        };
        self.apply(s);
    }

    /// Publish a status; `None` marks everything unavailable.
    fn apply(&self, s: Option<Status>) {
        let ids = self.ids.lock();
        let put = |id: &str, st: Option<String>, attrs: Value| {
            let mut a = Attributes::new();
            if let Value::Object(m) = attrs {
                a.extend(m);
            }
            self.hub.set_state(id, &st.unwrap_or_else(|| crate::core::STATE_UNAVAILABLE.into()), a, Context::new());
        };
        let on = |b: bool| if b { "on" } else { "off" }.to_owned();
        for (z, id) in &ids.zones {
            put(
                id,
                s.as_ref().map(|s| on(s.active.contains(z))),
                json!({"friendly_name": format!("{} Zone {z}", self.name), "zone": z, "duration": self.opts.default_minutes, "icon": "mdi:sprinkler-variant"}),
            );
        }
        put(&ids.rain, s.as_ref().map(|s| on(s.rain)), json!({"friendly_name": format!("{} Rain sensor", self.name), "device_class": "moisture"}));
        put(
            &ids.delay,
            s.as_ref().map(|s| s.delay.to_string()),
            json!({"friendly_name": format!("{} Rain delay", self.name), "min": 0, "max": MAX_DELAY_DAYS, "step": 1, "mode": "box", "unit_of_measurement": "d", "icon": "mdi:weather-rainy"}),
        );
        drop(ids);
        *self.last.lock() = s;
    }

    /// Rain expected in the next 24 h (mm) from the weather entity's hourly forecast.
    async fn rain_ahead(&self, now: DateTime<Utc>) -> Option<f64> {
        let entity = self.opts.weather.clone().or_else(|| self.hub.states.domain("weather").into_iter().map(|s| s.entity_id).min())?;
        let mut data = Map::new();
        data.insert("type".into(), json!("hourly"));
        let r = self.hub.call_service("weather", "get_forecasts", Target::entities(vec![entity.clone()]), data, Context::new()).await.ok()?;
        let list = r.response.get(&entity)?.get("forecast")?.as_array()?.clone();
        let mm = list
            .iter()
            .filter(|f| {
                f.get("datetime")
                    .and_then(Value::as_str)
                    .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                    .is_some_and(|t| t >= now - CDuration::minutes(30) && t < now + CDuration::hours(24))
            })
            .filter_map(|f| f.get("precipitation").and_then(Value::as_f64))
            .sum();
        Some(mm)
    }

    /// Once a day at `check_at`: skip the day's watering when enough rain is forecast.
    pub async fn rain_skip(&self, now: DateTime<Utc>) {
        if self.opts.skip_rain_mm <= 0.0 {
            return;
        }
        let tz = self.hub.core_config().tz();
        let local = now.with_timezone(&tz);
        if local.time() < self.opts.check_at {
            return;
        }
        let today = local.date_naive();
        if self.hub.storage.get::<NaiveDate>(&self.key).ok().flatten() == Some(today) {
            return;
        }
        let Some(status) = self.last.lock().clone() else { return };
        let Some(mm) = self.rain_ahead(now).await else { return };
        let _ = self.hub.storage.set(&self.key, &today);
        // A delay already set (by hand, the app or a rain sensor routine) is left alone.
        if mm < self.opts.skip_rain_mm || status.delay > 0 {
            return;
        }
        if let Err(e) = self.client.set_rain_delay(1).await {
            tracing::warn!("rainbird {}: rain delay: {e:#}", self.name);
            return;
        }
        tracing::info!("rainbird {}: {mm:.1} mm forecast, watering skipped today", self.name);
        let mut saved = vec![];
        if self.opts.litres_per_day > 0.0 {
            saved.push(Amount::new(self.opts.litres_per_day, "L"));
            if self.opts.water_price > 0.0 {
                let money = match self.hub.core_config().currency.as_deref() {
                    None | Some("EUR") | Some("") => "€".to_owned(),
                    Some(c) => c.to_owned(),
                };
                saved.push(Amount::money(self.opts.litres_per_day / 1000.0 * self.opts.water_price, money));
            }
        }
        let text = crate::brief::text::Text::new("moves.irrigation.skipped").fixed("mm", mm, 0);
        let m = Move {
            domain: "irrigation".into(),
            subject: self.name.clone(),
            from: now,
            to: now + CDuration::hours(24),
            text: text.en(),
            saved,
            i18n: Some(text.json()),
        };
        if let Err(e) = crate::moves::record_all(&self.hub, &[m], now) {
            tracing::warn!("rainbird: logging move: {e:#}");
        }
        self.refresh().await;
    }

    async fn command(&self, entity_id: &str, domain: &str, service: &str, data: &Map<String, Value>) -> Result<()> {
        let (zone, is_delay) = {
            let ids = self.ids.lock();
            (ids.zones.iter().find(|(_, id)| id == entity_id).map(|(z, _)| *z), ids.delay == entity_id)
        };
        let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        match (zone, is_delay, domain, service) {
            (Some(z), _, "switch", "turn_on") => {
                let minutes = num("duration").map_or(self.opts.default_minutes as f64, f64::round);
                if !(1.0..=100.0).contains(&minutes) {
                    bail!("duration must be 1–100 minutes");
                }
                self.client.run_zone(z, minutes as u32).await
            }
            (Some(_), _, "switch", "turn_off") => self.client.stop().await,
            (_, true, "number", "set_value") => {
                let days = num("value").ok_or_else(|| anyhow!("value (days) required"))?.round();
                if !(0.0..=MAX_DELAY_DAYS).contains(&days) {
                    bail!("rain delay must be 0–14 days");
                }
                self.client.set_rain_delay(days as u32).await
            }
            _ => bail!("{domain}.{service} is not supported on {entity_id}"),
        }
    }
}

struct Owner(Arc<Controller>);

#[async_trait]
impl EntityOwner for Owner {
    fn owner_name(&self) -> String {
        format!("rainbird:{}", self.0.client.url)
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        for id in &call.entity_ids {
            self.0.command(id, &call.domain, &call.service, &call.data).await?;
        }
        self.0.refresh().await;
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests;
