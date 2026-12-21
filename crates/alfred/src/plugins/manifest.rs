//! `plugin.toml`: v1 (single options form) and v2 (`api = "2"`: config
//! entries, setup flows, entity v2 fields, diagnostics). See docs/plugins.md.

use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

/// Newest plugin protocol major this hub speaks.
pub const PLUGIN_API: u32 = 2;
/// Oldest plugin protocol major still accepted (v1 manifests load forever).
pub const PLUGIN_API_MIN: u32 = 1;

/// `iot_class` values (shown in the UI as a privacy hint).
pub const IOT_CLASSES: &[&str] = &["local_push", "local_polling", "cloud_push", "cloud_polling", "calculated"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub homepage: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub command_by_arch: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub config_schema: Option<Value>,
    /// `[discovery]`: zeroconf / SSDP matchers for the shared watchers
    /// (`mdns = [{ type = "_foo._tcp" }]`, `ssdp = [{ st = "urn:..." }]`).
    #[serde(default)]
    pub discovery: crate::discovery::Matchers,
    /// Protocol major (`api = "2"` or `api = 2`); absent = 1.
    #[serde(default = "api_v1", deserialize_with = "de_api")]
    pub api: u32,
    /// Minimum hub version (`"0.40"`, `"1.2.3"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_hub: Option<String>,
    /// Integration domain its config entries live under (default: `id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// v2: config entries (many instances) instead of one options form.
    #[serde(default)]
    pub multi_entry: bool,
    /// v2: the plugin answers `flow_start` / `flow_step` (else the hub shows
    /// one form from `config_schema`).
    #[serde(default)]
    pub config_flow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iot_class: Option<String>,
    /// v2: `[oauth2]` — the hub signs the user in (setup flow step), stores
    /// and refreshes the tokens, and hands the plugin fresh access tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth2: Option<OAuth2Manifest>,
    /// v2: `config_schema` keys changeable later without reconnecting (the
    /// hub's default Options flow edits these).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub option_keys: Vec<String>,
    /// v2: entry flows the plugin answers itself (`reauth`, `reconfigure`,
    /// `options`; needs `config_flow`). Others use the hub's defaults.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entry_flows: Vec<String>,
    /// Dashboard card modules (`cards = ["cards/my-card.js"]`, under the plugin's `cards/` folder). Listed in
    /// Settings › Dashboard resources, loaded only after an admin enables them (docs/custom-cards.md).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<String>,
    /// Hub services the plugin calls (`"light.turn_on"`, `"switch.*"`). A wildcard covers only
    /// `control` services; admin / configure / sensitive ones must be named. Own services need no entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_services: Vec<String>,
    /// Event types the plugin fires (never hub-internal ones, see [`RESERVED_EVENTS`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fire_events: Vec<String>,
    /// Event types the plugin subscribes to (`"*"` = all). `state_changed` is filtered by `read_states`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subscribe_events: Vec<String>,
    /// Entity domains whose states the plugin reads (`"*"` = all). Its own entities are always readable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_states: Vec<String>,
}

/// Event types only the hub fires: plugins can never declare them in `fire_events`.
pub const RESERVED_EVENTS: &[&str] = &[
    "state_changed",
    "call_service",
    "service_registered",
    "homeassistant_start",
    "homeassistant_started",
    "homeassistant_stop",
    "homeassistant_close",
    "homeassistant_final_write",
    "automation_triggered",
    "script_started",
    "agent_action",
    "ai_confirmations",
    "mcp_confirmation_created",
    "mcp_confirmation_resolved",
    "persistent_notification",
    "persistent_notifications_updated",
    "mobile_notification_action",
    "webhook",
    "core_config_updated",
    "entity_registry_updated",
    "device_registry_updated",
    "area_registry_updated",
    "user_added",
    "user_removed",
    "themes_updated",
    "component_loaded",
    "discovery_updated",
    "house_updated",
    "heating_updated",
    "tag_scanned",
    "mqtt_message_received",
    "mqtt_device_trigger",
    "bluetooth_device_event",
    "wifi_sensing_calibrated",
    "frigate_event",
    "matter_event",
    "zwave_js_notification",
    "zwave_js_value_notification",
    "zwave_js_inclusion",
    "nanoleaf_event",
    "zigbee2mqtt_event",
    "zigbee2mqtt_updated",
];

fn access_name(a: crate::core::Access) -> &'static str {
    match a {
        crate::core::Access::Control => "a control",
        crate::core::Access::Home => "a whole-home",
        crate::core::Access::Configure => "a configure",
        crate::core::Access::Admin => "an admin",
        crate::core::Access::Sensitive => "a sensitive",
    }
}

/// `domain.service` or `domain.*`.
fn valid_service_pattern(s: &str) -> bool {
    s.split_once('.').is_some_and(|(d, sv)| valid_slug(d) && (sv == "*" || valid_slug(sv)))
}

/// A plugin card module path: `cards/<file>.js` (or `.mjs`), relative, no `..`.
pub fn valid_card_path(p: &str) -> bool {
    p.len() <= 200
        && p.starts_with("cards/")
        && (p.ends_with(".js") || p.ends_with(".mjs"))
        && p.split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != ".." && seg.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
}

/// Entry flow sources (flows bound to an existing entry).
pub const ENTRY_FLOWS: &[&str] = &["reauth", "reconfigure", "options"];

/// `[oauth2]` of a plugin manifest (the hub's generic OAuth2 machinery).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OAuth2Manifest {
    pub authorize_url: String,
    pub token_url: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    /// PKCE (S256); on unless the provider rejects it.
    #[serde(default = "yes")]
    pub pkce: bool,
    /// Extra authorize parameters (`access_type = "offline"`).
    #[serde(default)]
    pub extra: std::collections::BTreeMap<String, String>,
    /// Where users create their OAuth client (shown in the credentials step).
    #[serde(default)]
    pub console_url: String,
}

fn yes() -> bool {
    true
}

/// https, or http only to this machine (local test providers).
fn provider_url_ok(u: &str) -> bool {
    match url::Url::parse(u) {
        Ok(u) if u.scheme() == "https" => u.host_str().is_some(),
        Ok(u) if u.scheme() == "http" => matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
        _ => false,
    }
}

impl OAuth2Manifest {
    /// The generic machinery's spec.
    pub fn spec(&self) -> crate::integrations::oauth2::Spec {
        crate::integrations::oauth2::Spec {
            authorize_url: self.authorize_url.clone(),
            token_url: self.token_url.clone(),
            scopes: self.scopes.clone(),
            extra: self.extra.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            pkce: self.pkce,
            console_url: self.console_url.clone(),
            device_authorize_url: None,
            client_id: None,
        }
    }
}

fn api_v1() -> u32 {
    1
}

fn de_api<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let v = Value::deserialize(d)?;
    let major = match &v {
        Value::Number(n) => n.as_u64().map(|n| n as u32),
        // "2" or "2.1": only the major counts.
        Value::String(s) => s.trim().split('.').next().and_then(|m| m.parse().ok()),
        _ => None,
    };
    major.ok_or_else(|| serde::de::Error::custom(format!("api must be a version like \"2\", got {v}")))
}

fn valid_slug(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// `"0.40"` / `"1.2.3-beta"` → `[0, 40, 0]`; `None` when not a version.
pub fn parse_version(v: &str) -> Option<[u64; 3]> {
    let core = v.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut out = [0u64; 3];
    let mut n = 0;
    for (i, part) in core.split('.').enumerate() {
        if i >= 3 {
            return None;
        }
        out[i] = part.parse().ok()?;
        n += 1;
    }
    (n > 0).then_some(out)
}

impl Manifest {
    pub fn load(dir: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(dir.join("plugin.toml")).with_context(|| format!("reading {}/plugin.toml", dir.display()))?;
        let m: Manifest = toml::from_str(&raw).context("parsing plugin.toml")?;
        m.validate()?;
        Ok(m)
    }

    /// Shape checks (independent of the running hub).
    pub fn validate(&self) -> Result<()> {
        if !valid_slug(&self.id) {
            bail!("plugin id '{}' must match [a-z0-9_]+", self.id);
        }
        if let Some(c) = self.cards.iter().find(|c| !valid_card_path(c)) {
            bail!("plugin.toml: cards: '{c}' must be a .js / .mjs file under cards/ (e.g. \"cards/my-card.js\")");
        }
        if self.command.is_empty() {
            bail!("plugin.toml: 'command' is required");
        }
        if let Some(d) = &self.domain {
            if !valid_slug(d) {
                bail!("plugin.toml: domain '{d}' must match [a-z0-9_]+");
            }
        }
        if let Some(c) = &self.iot_class {
            if !IOT_CLASSES.contains(&c.as_str()) {
                bail!("plugin.toml: iot_class '{c}' must be one of {}", IOT_CLASSES.join(", "));
            }
        }
        if let Some(v) = &self.min_hub {
            if parse_version(v).is_none() {
                bail!("plugin.toml: min_hub '{v}' is not a version (e.g. \"0.40\")");
            }
        }
        if self.api < 2 && (self.multi_entry || self.config_flow || self.domain.is_some()) {
            bail!("plugin.toml: multi_entry / config_flow / domain need api = \"2\"");
        }
        if self.config_flow && !self.multi_entry {
            bail!("plugin.toml: config_flow needs multi_entry = true (flows create config entries)");
        }
        if let Some(o) = &self.oauth2 {
            if !self.multi_entry {
                bail!("plugin.toml: [oauth2] needs api = \"2\" and multi_entry = true (tokens belong to config entries)");
            }
            for (k, u) in [("authorize_url", &o.authorize_url), ("token_url", &o.token_url)] {
                if !provider_url_ok(u) {
                    bail!("plugin.toml: oauth2.{k} must be an https URL");
                }
            }
            if !o.console_url.is_empty() && !provider_url_ok(&o.console_url) {
                bail!("plugin.toml: oauth2.console_url must be an https URL");
            }
        }
        for f in &self.entry_flows {
            if !ENTRY_FLOWS.contains(&f.as_str()) {
                bail!("plugin.toml: entry_flows: '{f}' must be one of {}", ENTRY_FLOWS.join(", "));
            }
        }
        if !self.entry_flows.is_empty() && !self.config_flow {
            bail!("plugin.toml: entry_flows needs config_flow = true (the plugin answers those flows)");
        }
        if !self.option_keys.is_empty() {
            if !self.multi_entry {
                bail!("plugin.toml: option_keys needs multi_entry = true");
            }
            let props = self.config_schema.as_ref().and_then(|s| s.get("properties")).and_then(Value::as_object);
            for k in &self.option_keys {
                if !props.is_some_and(|p| p.contains_key(k)) {
                    bail!("plugin.toml: option_keys: '{k}' is not a config_schema property");
                }
            }
        }
        for c in &self.call_services {
            if !valid_service_pattern(c) {
                bail!("plugin.toml: call_services: '{c}' must be \"domain.service\" or \"domain.*\"");
            }
        }
        for e in &self.fire_events {
            if !valid_slug(e) {
                bail!("plugin.toml: fire_events: '{e}' must match [a-z0-9_]+ (no wildcards)");
            }
            if RESERVED_EVENTS.contains(&e.as_str()) {
                bail!("plugin.toml: fire_events: '{e}' is fired only by the hub; use your own event type (e.g. \"{}_{e}\")", self.id);
            }
        }
        for e in &self.subscribe_events {
            if e != "*" && !valid_slug(e) {
                bail!("plugin.toml: subscribe_events: '{e}' must match [a-z0-9_]+ or be \"*\"");
            }
        }
        for d in &self.read_states {
            if d != "*" && !valid_slug(d) {
                bail!("plugin.toml: read_states: '{d}' must be an entity domain like \"sensor\" or \"*\"");
            }
        }
        Ok(())
    }

    /// Can this hub run the plugin? The error says what to update.
    pub fn check_compat(&self, hub_version: &str) -> Result<()> {
        if self.api > PLUGIN_API || self.api < PLUGIN_API_MIN {
            bail!(
                "plugin '{}' speaks plugin API {}; this hub supports API {PLUGIN_API_MIN}–{PLUGIN_API}. {}",
                self.id,
                self.api,
                if self.api > PLUGIN_API { "Update Alfred to run it." } else { "Ask the author for an update." }
            );
        }
        if let Some(min) = &self.min_hub {
            let (need, have) = (parse_version(min).unwrap_or_default(), parse_version(hub_version).unwrap_or_default());
            if have < need {
                bail!("plugin '{}' needs Alfred {min} or newer (this hub is {hub_version}). Update Alfred to run it.", self.id);
            }
        }
        if self.multi_entry && crate::integrations::builtin_domains().contains(self.domain()) {
            bail!(
                "plugin '{}' uses domain '{}', which belongs to a built-in integration (native integrations win); pick another domain",
                self.id,
                self.domain()
            );
        }
        Ok(())
    }

    /// `call_service domain.service` allowed? A `domain.*` entry covers only `control`
    /// services; admin / configure / sensitive ones must be listed by name.
    pub fn may_call(&self, domain: &str, service: &str, access: crate::core::Access) -> Result<()> {
        let full = format!("{domain}.{service}");
        if self.call_services.contains(&full) {
            return Ok(());
        }
        let wildcard = self.call_services.iter().any(|c| c.strip_suffix(".*") == Some(domain));
        if wildcard && access == crate::core::Access::Control {
            return Ok(());
        }
        if wildcard {
            bail!(
                "call_service {full}: {} service; \"{domain}.*\" covers only control services — add \"{full}\" to call_services in plugin.toml",
                access_name(access)
            );
        }
        bail!("call_service {full}: not declared — add \"{full}\" (or \"{domain}.*\") to call_services in plugin.toml");
    }

    /// `fire_event` of this type allowed?
    pub fn may_fire(&self, event_type: &str) -> Result<()> {
        if RESERVED_EVENTS.contains(&event_type) {
            bail!("fire_event {event_type}: fired only by the hub (not allowed in fire_events)");
        }
        if !self.fire_events.iter().any(|e| e == event_type) {
            bail!("fire_event {event_type}: not declared — add \"{event_type}\" to fire_events in plugin.toml");
        }
        Ok(())
    }

    /// `subscribe_events` to this type (`None` = all) allowed?
    pub fn may_subscribe(&self, event_type: Option<&str>) -> Result<()> {
        if self.subscribe_events.iter().any(|e| e == "*" || Some(e.as_str()) == event_type) {
            return Ok(());
        }
        match event_type {
            Some(t) => bail!("subscribe_events {t}: not declared — add \"{t}\" to subscribe_events in plugin.toml"),
            None => bail!("subscribe_events without event_type needs subscribe_events = [\"*\"] in plugin.toml"),
        }
    }

    /// May the plugin read states of this entity domain (`read_states`)?
    pub fn may_read_domain(&self, domain: &str) -> bool {
        self.read_states.iter().any(|d| d == "*" || d == domain)
    }

    /// Domain of the plugin's config entries.
    pub fn domain(&self) -> &str {
        self.domain.as_deref().unwrap_or(&self.id)
    }

    /// Per-arch prebuilt binary when present, else `command`.
    pub(super) fn resolve_command(&self, dir: &Path) -> Vec<String> {
        if let Some(c) = self.command_by_arch.get(std::env::consts::ARCH) {
            if let Some(first) = c.first() {
                let p = dir.join(first);
                if !first.starts_with("./") || p.exists() {
                    return c.clone();
                }
            }
        }
        self.command.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<Manifest> {
        let m: Manifest = toml::from_str(s)?;
        m.validate()?;
        Ok(m)
    }

    const V1: &str = "id = \"a\"\nname = \"A\"\ncommand = [\"x\"]\n";

    #[test]
    fn v1_manifest_still_loads() {
        let m = parse(V1).unwrap();
        assert_eq!((m.api, m.multi_entry, m.domain()), (1, false, "a"));
        assert!(m.check_compat("0.1.0").is_ok());
    }

    #[test]
    fn api_accepts_string_or_number() {
        assert_eq!(parse(&format!("{V1}api = \"2\"\n")).unwrap().api, 2);
        assert_eq!(parse(&format!("{V1}api = 2\n")).unwrap().api, 2);
        assert_eq!(parse(&format!("{V1}api = \"2.1\"\n")).unwrap().api, 2);
        assert!(parse(&format!("{V1}api = \"two\"\n")).is_err());
    }

    #[test]
    fn incompatible_api_and_hub_version_are_refused_clearly() {
        let m = parse(&format!("{V1}api = \"3\"\n")).unwrap();
        let e = m.check_compat("0.1.0").unwrap_err().to_string();
        assert!(e.contains("plugin API 3") && e.contains("Update Alfred"), "{e}");
        let m = parse(&format!("{V1}api = \"0\"\n")).unwrap();
        assert!(m.check_compat("0.1.0").unwrap_err().to_string().contains("Ask the author"));
        let m = parse(&format!("{V1}api = \"2\"\nmin_hub = \"0.40\"\n")).unwrap();
        let e = m.check_compat("0.1.0").unwrap_err().to_string();
        assert!(e.contains("needs Alfred 0.40") && e.contains("0.1.0"), "{e}");
        assert!(m.check_compat("0.40.0").is_ok());
        assert!(m.check_compat("1.0.0").is_ok());
        assert!(parse(&format!("{V1}min_hub = \"soon\"\n")).is_err());
    }

    #[test]
    fn v2_keys_need_api_2_and_valid_values() {
        assert!(parse(&format!("{V1}multi_entry = true\n")).unwrap_err().to_string().contains("api = \"2\""));
        assert!(parse(&format!("{V1}api = \"2\"\nconfig_flow = true\n")).unwrap_err().to_string().contains("multi_entry"));
        assert!(parse(&format!("{V1}api = \"2\"\niot_class = \"magic\"\n")).is_err());
        assert!(parse(&format!("{V1}api = \"2\"\ndomain = \"Bad-Domain\"\n")).is_err());
        let m = parse(&format!("{V1}api = \"2\"\nmulti_entry = true\nconfig_flow = true\ndomain = \"acme\"\niot_class = \"local_push\"\n")).unwrap();
        assert_eq!(m.domain(), "acme");
        assert!(m.check_compat("0.1.0").is_ok());
    }

    #[test]
    fn oauth2_options_and_entry_flows_are_checked() {
        let v2 = format!("{V1}api = \"2\"\nmulti_entry = true\n");
        let m = parse(&format!("{v2}[oauth2]\nauthorize_url = \"https://acme.example/auth\"\ntoken_url = \"https://acme.example/token\"\nscopes = [\"read\"]\nextra = {{ access_type = \"offline\" }}\n")).unwrap();
        let spec = m.oauth2.as_ref().unwrap().spec();
        assert!(spec.pkce, "PKCE on by default");
        assert_eq!((spec.scopes.len(), spec.extra[0].0.as_str()), (1, "access_type"));
        assert!(parse(&format!("{v2}[oauth2]\nauthorize_url = \"http://acme.example/auth\"\ntoken_url = \"https://acme.example/token\"\n"))
            .unwrap_err()
            .to_string()
            .contains("https"));
        assert!(
            parse(&format!("{v2}[oauth2]\nauthorize_url = \"http://127.0.0.1:9/auth\"\ntoken_url = \"http://127.0.0.1:9/token\"\n")).is_ok(),
            "local test providers"
        );
        assert!(parse(&format!("{V1}[oauth2]\nauthorize_url = \"https://a.example/a\"\ntoken_url = \"https://a.example/t\"\n"))
            .unwrap_err()
            .to_string()
            .contains("multi_entry"));
        assert!(parse(&format!("{v2}entry_flows = [\"reauth\"]\n")).unwrap_err().to_string().contains("config_flow"));
        assert!(parse(&format!("{v2}config_flow = true\nentry_flows = [\"rename\"]\n")).is_err());
        assert!(parse(&format!("{v2}config_flow = true\nentry_flows = [\"reauth\", \"options\"]\n")).is_ok());
        assert!(parse(&format!("{v2}option_keys = [\"interval\"]\n")).unwrap_err().to_string().contains("not a config_schema property"));
        assert!(parse(&format!("{v2}option_keys = [\"interval\"]\n[config_schema.properties.interval]\ntype = \"integer\"\n")).is_ok());
    }

    #[test]
    fn native_domains_win() {
        let m = parse(&format!("{V1}api = \"2\"\nmulti_entry = true\ndomain = \"hue\"\n")).unwrap();
        assert!(m.check_compat("0.1.0").unwrap_err().to_string().contains("native integrations win"));
    }

    #[test]
    fn card_modules_stay_under_cards() {
        assert!(super::valid_card_path("cards/my-card.js"));
        assert!(super::valid_card_path("cards/lib/x.mjs"));
        for bad in ["my-card.js", "cards/../main.py", "cards/x.py", "/cards/x.js", "cards//x.js", "cards/./x.js"] {
            assert!(!super::valid_card_path(bad), "{bad}");
        }
        assert!(parse("id = \"x\"\nname = \"X\"\ncommand = [\"true\"]\ncards = [\"../x.js\"]\n").is_err());
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("0.40"), Some([0, 40, 0]));
        assert_eq!(parse_version("v1.2.3-beta.1"), Some([1, 2, 3]));
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version(""), None);
    }
}
