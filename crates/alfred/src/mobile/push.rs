//! Push notifications to the phone app: payload building (plain or end-to-end encrypted),
//! APNs direct (token auth, HTTP/2) and the FCM interface (Android, not implemented yet).

use super::crypto;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub const APNS_PRODUCTION: &str = "https://api.push.apple.com";
pub const APNS_SANDBOX: &str = "https://api.sandbox.push.apple.com";
/// Provider tokens are valid for an hour; renew well before.
const JWT_MAX_AGE_S: i64 = 50 * 60;
/// iOS category for notifications with actions (the app registers it at runtime from `actions`).
pub const ACTION_CATEGORY: &str = "ALFRED_ACTIONS";

/// One notification action button.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Action {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub destructive: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auth_required: bool,
}

/// A notification as written by the user / automation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Note {
    pub title: Option<String>,
    pub message: String,
    /// Deep link inside the app (`#/…`).
    pub url: Option<String>,
    pub actions: Vec<Action>,
    pub sound: Option<String>,
    pub critical: bool,
    pub thread_id: Option<String>,
    /// Replaces an earlier notification with the same tag (`apns-collapse-id`); echoed in action events.
    pub tag: Option<String>,
    /// Hub-relative image path (`/api/…`), fetched by the app with its token.
    pub image: Option<String>,
    /// Extra data echoed back in `mobile_notification_action`.
    pub data: Map<String, Value>,
}

impl Note {
    /// From `notify.mobile_*` service data: `message`, `title`, `data: {url, actions, sound, critical, thread_id, tag, image, …}`.
    pub fn from_call(data: &Map<String, Value>) -> Result<Note> {
        let message = match data.get("message") {
            Some(Value::String(s)) if !s.trim().is_empty() => s.clone(),
            Some(v) if v.is_number() || v.is_boolean() => v.to_string(),
            _ => bail!("message required"),
        };
        let extra = data.get("data").and_then(Value::as_object).cloned().unwrap_or_default();
        let s = |k: &str| extra.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
        let url = s("url");
        if let Some(u) = &url {
            if !(u.starts_with("#/") || u.starts_with('/')) {
                bail!("data.url must be an app link (#/…)");
            }
        }
        let image = s("image");
        if let Some(i) = &image {
            // The app fetches it with its own token: a plain path under /api/ on this hub only.
            let plain = i.chars().all(|c| c.is_ascii_graphic() && c != '\\')
                && !i.contains("..")
                && !i.to_ascii_lowercase().contains("%2e")
                && !i.to_ascii_lowercase().contains("%2f")
                && !i.to_ascii_lowercase().contains("%5c");
            if !i.starts_with("/api/") || i.contains("://") || i.starts_with("//") || !plain {
                bail!("data.image must be a hub path (/api/…); external images are not allowed");
            }
        }
        let actions: Vec<Action> = match extra.get("actions") {
            None | Some(Value::Null) => vec![],
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| anyhow!("data.actions: {e}"))?,
        };
        if actions.len() > 4 {
            bail!("at most 4 actions");
        }
        if actions.iter().any(|a| a.id.trim().is_empty() || a.title.trim().is_empty() || a.id.len() > 64) {
            bail!("every action needs an id (≤ 64 chars) and a title");
        }
        let mut rest = extra.clone();
        for k in ["url", "actions", "sound", "critical", "thread_id", "tag", "image"] {
            rest.remove(k);
        }
        let tag = s("tag");
        if tag.as_ref().is_some_and(|t| t.len() > 64) {
            bail!("data.tag must be at most 64 bytes");
        }
        Ok(Note {
            title: data.get("title").and_then(Value::as_str).map(str::to_owned).filter(|t| !t.is_empty()),
            message,
            url,
            actions,
            sound: s("sound"),
            critical: extra.get("critical").and_then(Value::as_bool).unwrap_or(false),
            thread_id: s("thread_id"),
            tag,
            image,
            data: rest,
        })
    }

    /// The `alfred` block: what the app needs beyond the alert.
    fn alfred_block(&self) -> Value {
        let mut a = Map::new();
        if let Some(u) = &self.url {
            a.insert("url".into(), json!(u));
        }
        if !self.actions.is_empty() {
            a.insert("actions".into(), json!(self.actions));
        }
        if let Some(t) = &self.tag {
            a.insert("tag".into(), json!(t));
        }
        if let Some(i) = &self.image {
            a.insert("image".into(), json!(i));
        }
        if !self.data.is_empty() {
            a.insert("data".into(), Value::Object(self.data.clone()));
        }
        Value::Object(a)
    }

    fn aps_common(&self) -> Map<String, Value> {
        let mut aps = Map::new();
        if self.critical {
            // Needs Apple's critical-alerts entitlement in the app.
            aps.insert("interruption-level".into(), json!("critical"));
            aps.insert("sound".into(), json!({ "critical": 1, "name": self.sound.clone().unwrap_or_else(|| "default".into()), "volume": 1.0 }));
        } else if let Some(s) = &self.sound {
            aps.insert("sound".into(), json!(s));
        } else {
            aps.insert("sound".into(), json!("default"));
        }
        if let Some(t) = &self.thread_id {
            aps.insert("thread-id".into(), json!(t));
        }
        if !self.actions.is_empty() {
            aps.insert("category".into(), json!(ACTION_CATEGORY));
        }
        aps
    }

    /// Plain APNs payload: alert title/body + `alfred` block.
    pub fn apns_plain(&self) -> Value {
        let mut aps = self.aps_common();
        let mut alert = Map::new();
        if let Some(t) = &self.title {
            alert.insert("title".into(), json!(t));
        }
        alert.insert("body".into(), json!(self.message));
        aps.insert("alert".into(), Value::Object(alert));
        if self.image.is_some() {
            aps.insert("mutable-content".into(), json!(1));
        }
        json!({ "aps": aps, "alfred": self.alfred_block() })
    }

    /// Encrypted payload: a generic alert (`fallback_title` / `fallback_body`) the Notification Service
    /// Extension replaces with the decrypted `{title, body, data}` from `alfred_enc`.
    pub fn apns_encrypted(&self, push_key: &[u8; 32], device_id: &str, fallback_title: &str, fallback_body: &str) -> Value {
        let mut aps = self.aps_common();
        aps.insert("alert".into(), json!({ "title": fallback_title, "body": fallback_body }));
        aps.insert("mutable-content".into(), json!(1));
        let inner = json!({ "title": self.title, "body": self.message, "data": self.alfred_block() });
        let enc = crypto::seal_b64(push_key, &crypto::push_aad(device_id), inner.to_string().as_bytes());
        json!({ "aps": aps, "alfred_enc": enc })
    }
}

/// Admin-entered APNs credentials (Settings › Phones). The `.p8` key is write-only.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ApnsConfig {
    #[serde(default)]
    pub key_id: String,
    #[serde(default)]
    pub team_id: String,
    #[serde(default)]
    pub bundle_id: String,
    /// `production` | `sandbox`.
    #[serde(default = "default_env")]
    pub environment: String,
    /// PEM (PKCS#8) contents of the `.p8` key. Never returned by the API.
    #[serde(default)]
    pub key_p8: String,
}

fn default_env() -> String {
    "production".into()
}

impl ApnsConfig {
    pub fn configured(&self) -> bool {
        !self.key_id.is_empty() && !self.team_id.is_empty() && !self.bundle_id.is_empty() && !self.key_p8.is_empty()
    }
    pub fn base_url(&self) -> &'static str {
        if self.environment == "sandbox" {
            APNS_SANDBOX
        } else {
            APNS_PRODUCTION
        }
    }
}

/// DER of a PEM `PRIVATE KEY` (the `.p8` file); bare base64 also accepted.
pub fn pem_to_der(pem: &str) -> Result<Vec<u8>> {
    let body: String = pem.lines().map(str::trim).filter(|l| !l.starts_with("-----") && !l.is_empty()).collect();
    base64::engine::general_purpose::STANDARD.decode(body).map_err(|_| anyhow!("the .p8 key is not valid PEM"))
}

/// Check that a `.p8` key loads as a P-256 signing key.
pub fn check_key(pem: &str) -> Result<()> {
    signing_key(pem).map(|_| ())
}

fn signing_key(pem: &str) -> Result<ring::signature::EcdsaKeyPair> {
    let der = pem_to_der(pem)?;
    ring::signature::EcdsaKeyPair::from_pkcs8(&ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING, &der, &ring::rand::SystemRandom::new())
        .map_err(|_| anyhow!("the .p8 key is not an ES256 (P-256) private key"))
}

/// ES256 provider token: header `{alg: ES256, kid}`, claims `{iss: team_id, iat}`.
pub fn provider_jwt(cfg: &ApnsConfig, iat: i64) -> Result<String> {
    let key = signing_key(&cfg.key_p8)?;
    let header = URL_SAFE_NO_PAD.encode(json!({ "alg": "ES256", "kid": cfg.key_id }).to_string());
    let claims = URL_SAFE_NO_PAD.encode(json!({ "iss": cfg.team_id, "iat": iat }).to_string());
    let input = format!("{header}.{claims}");
    let sig = key.sign(&ring::rand::SystemRandom::new(), input.as_bytes()).map_err(|_| anyhow!("signing failed"))?;
    Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref())))
}

/// Outcome of one push.
#[derive(Debug, Clone, PartialEq)]
pub enum Delivery {
    Sent,
    /// The token is gone (410 Unregistered, 400 BadDeviceToken): drop it.
    TokenInvalid(String),
    RateLimited,
    Failed(String),
}

/// A push service (APNs now, FCM later).
#[async_trait]
pub trait PushProvider: Send + Sync {
    async fn send(&self, token: &str, payload: &Value, opts: &SendOpts) -> Delivery;
}

#[derive(Debug, Clone, Default)]
pub struct SendOpts {
    pub collapse_id: Option<String>,
    pub critical: bool,
}

/// APNs direct, token-based auth over HTTP/2.
pub struct Apns {
    cfg: ApnsConfig,
    base: String,
    client: reqwest::Client,
    jwt: Mutex<Option<(i64, String)>>,
}

impl Apns {
    /// `base_override`: hidden test hook (a fake APNs server on 127.0.0.1).
    pub fn new(cfg: ApnsConfig, base_override: Option<String>) -> Self {
        let base = base_override.unwrap_or_else(|| cfg.base_url().to_owned());
        let client = reqwest::Client::builder().http2_prior_knowledge().timeout(std::time::Duration::from_secs(15)).build().unwrap_or_default();
        Apns { cfg, base, client, jwt: Mutex::new(None) }
    }

    pub fn config(&self) -> &ApnsConfig {
        &self.cfg
    }

    /// Cached provider token (renewed after 50 min).
    pub fn token(&self) -> Result<String> {
        let now = chrono::Utc::now().timestamp();
        let mut g = self.jwt.lock();
        if let Some((iat, t)) = g.as_ref() {
            if now - iat < JWT_MAX_AGE_S {
                return Ok(t.clone());
            }
        }
        let t = provider_jwt(&self.cfg, now)?;
        *g = Some((now, t.clone()));
        Ok(t)
    }

    fn drop_token(&self) {
        *self.jwt.lock() = None;
    }
}

#[async_trait]
impl PushProvider for Apns {
    async fn send(&self, token: &str, payload: &Value, opts: &SendOpts) -> Delivery {
        if !token.chars().all(|c| c.is_ascii_hexdigit()) || token.is_empty() || token.len() > 200 {
            return Delivery::TokenInvalid("BadDeviceToken".into());
        }
        let jwt = match self.token() {
            Ok(t) => t,
            Err(e) => return Delivery::Failed(format!("{e:#}")),
        };
        let mut req = self
            .client
            .post(format!("{}/3/device/{token}", self.base.trim_end_matches('/')))
            .header("authorization", format!("bearer {jwt}"))
            .header("apns-topic", &self.cfg.bundle_id)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .header("content-type", "application/json")
            .body(payload.to_string());
        if let Some(c) = &opts.collapse_id {
            req = req.header("apns-collapse-id", c);
        }
        let res = match req.send().await {
            Ok(r) => r,
            Err(e) => return Delivery::Failed(format!("APNs unreachable: {e}")),
        };
        let status = res.status().as_u16();
        let body: Value = res.json().await.unwrap_or(Value::Null);
        let reason = body.get("reason").and_then(Value::as_str).unwrap_or("").to_owned();
        match status {
            200 => Delivery::Sent,
            410 => Delivery::TokenInvalid(if reason.is_empty() { "Unregistered".into() } else { reason }),
            400 if reason == "BadDeviceToken" || reason == "DeviceTokenNotForTopic" => Delivery::TokenInvalid(reason),
            429 => Delivery::RateLimited,
            403 if reason.contains("ProviderToken") => {
                self.drop_token();
                Delivery::Failed(format!("APNs rejected the provider token ({reason}): check Key ID / Team ID / key"))
            }
            s => Delivery::Failed(format!("APNs HTTP {s} {reason}")),
        }
    }
}

/// Firebase Cloud Messaging (Android): interface only until the Android app exists.
pub struct Fcm;

#[async_trait]
impl PushProvider for Fcm {
    async fn send(&self, _token: &str, _payload: &Value, _opts: &SendOpts) -> Delivery {
        Delivery::Failed("FCM push is not implemented yet (Android app pending)".into())
    }
}
