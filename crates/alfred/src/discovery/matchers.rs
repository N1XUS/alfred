//! Static discovery matchers. Each integration (and plugin manifest) declares
//! what it recognises; the shared watchers turn raw mDNS / SSDP records into
//! [`Found`] items through these.

use super::{Found, Source};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::time::Duration;

/// Everything one integration or plugin recognises on the LAN.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Matchers {
    pub mdns: Vec<MdnsMatcher>,
    pub ssdp: Vec<SsdpMatcher>,
    /// Built-in only: passive Tuya UDP broadcast listener (never probes).
    #[serde(skip_deserializing)]
    pub tuya: bool,
    /// (Retained) messages on the configured MQTT broker.
    pub mqtt: Vec<MqttMatcher>,
    /// Bluetooth LE advertisements (local adapter / ESPHome proxies).
    pub bluetooth: Vec<crate::bluetooth::BluetoothMatcher>,
}

impl Matchers {
    pub fn is_empty(&self) -> bool {
        self.mdns.is_empty() && self.ssdp.is_empty() && !self.tuya && self.mqtt.is_empty() && self.bluetooth.is_empty()
    }
}

/// Matches a message on the MQTT broker (needs the MQTT integration; HA's
/// manifest `mqtt` matchers). Vars: `topic`, `topic:<n>` (0-based level),
/// `json:<dotted.path>` (payload JSON).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MqttMatcher {
    /// Topic filter (`+` / `#` allowed), e.g. `+/bridge/info`.
    pub topic: String,
    pub unique_id: Option<String>,
    pub title: Option<String>,
    pub prefill: BTreeMap<String, String>,
    /// Shown in the inbox: property → template.
    pub properties: BTreeMap<String, String>,
}

impl MqttMatcher {
    pub fn new(topic: &str) -> Self {
        Self { topic: topic.into(), ..Default::default() }
    }
    pub fn unique_id(mut self, t: &str) -> Self {
        self.unique_id = Some(t.into());
        self
    }
    pub fn title(mut self, t: &str) -> Self {
        self.title = Some(t.into());
        self
    }
    pub fn prefill(mut self, k: &str, t: &str) -> Self {
        self.prefill.insert(k.into(), t.into());
        self
    }
    pub fn property(mut self, k: &str, t: &str) -> Self {
        self.properties.insert(k.into(), t.into());
        self
    }
}

/// Match one MQTT message. An empty payload (retained message cleared)
/// still matches, so the caller can drop the item.
pub fn match_mqtt(owners: &[(Owner, Matchers)], topic: &str, payload: &str) -> Vec<Found> {
    let json: Option<serde_json::Value> = serde_json::from_str(payload).ok();
    let levels: Vec<&str> = topic.split('/').collect();
    let var = |k: &str| -> Option<String> {
        if k == "topic" {
            return Some(topic.to_owned());
        }
        if let Some(n) = k.strip_prefix("topic:") {
            return levels.get(n.parse::<usize>().ok()?).map(|s| (*s).to_owned());
        }
        let path = k.strip_prefix("json:")?;
        let mut v = json.as_ref()?;
        for part in path.split('.') {
            v = v.get(part)?;
        }
        match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    };
    let mut out = vec![];
    for (owner, ms) in owners {
        let Some(m) = ms.mqtt.iter().find(|m| crate::integrations::mqtt::topic_matches(&m.topic, topic)) else { continue };
        let uid = m.unique_id.as_deref().map(|t| render(t, &var)).filter(|s| !s.is_empty()).unwrap_or_else(|| topic.to_owned());
        let title = m.title.as_deref().map(|t| render(t, &var)).filter(|s| !s.trim().is_empty()).unwrap_or_else(|| owner.name.clone());
        let mut properties: BTreeMap<String, String> =
            m.properties.iter().map(|(k, t)| (k.clone(), render(t, &var))).filter(|(_, v)| !v.is_empty() && v.len() <= 128).collect();
        properties.insert("topic".into(), topic.to_owned());
        out.push(Found {
            domain: owner.domain.clone(),
            unique_id: clean_uid(&uid),
            name: title.trim().to_owned(),
            // No address: the topic stands in for it (the inbox shows it).
            host: topic.to_owned(),
            port: None,
            source: Source::Mqtt,
            properties,
            options: prefill(&m.prefill, &var),
            aliases: vec![uid.to_ascii_lowercase()],
            ttl: None,
        });
    }
    out
}

/// Matches one zeroconf service type. Templates (`unique_id`, `title`,
/// `prefill` values) use `{var}` with `|` fallbacks: `{txt:mac|name}`. Vars:
/// `name` (instance), `host` (IPv4), `hostname`, `port`, `txt:<key>`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MdnsMatcher {
    /// e.g. `_esphomelib._tcp` (`.local.` optional).
    #[serde(rename = "type")]
    pub service_type: String,
    /// Case-insensitive prefix of the instance name.
    pub name_prefix: Option<String>,
    /// TXT key → required value (case-insensitive), `*` = key present.
    pub txt: BTreeMap<String, String>,
    pub unique_id: Option<String>,
    pub title: Option<String>,
    /// Option key → template; default `{ host = "{host}" }`. A value of
    /// exactly `{port}` becomes a number.
    pub prefill: BTreeMap<String, String>,
}

/// Matches SSDP NOTIFY / M-SEARCH responses. Every given criterion must hold
/// (and at least one must be given). Vars: `host`, `port`, `usn`, `uuid`,
/// `header:<name>`, and, when the device description was fetched (only for
/// matchers with `manufacturer` / `model`), `friendly_name`, `manufacturer`,
/// `model`, `serial`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SsdpMatcher {
    /// Equals ST (responses) or NT (notifies), case-insensitive.
    pub st: Option<String>,
    /// Substring of the SERVER header, case-insensitive.
    pub server: Option<String>,
    /// Header → required value (case-insensitive), `*` = present.
    pub headers: BTreeMap<String, String>,
    /// Substring of `<manufacturer>` in the description XML.
    pub manufacturer: Option<String>,
    /// Substring of `<modelName>` in the description XML.
    pub model: Option<String>,
    pub unique_id: Option<String>,
    pub title: Option<String>,
    pub prefill: BTreeMap<String, String>,
}

impl SsdpMatcher {
    pub fn needs_description(&self) -> bool {
        self.manufacturer.is_some() || self.model.is_some()
    }
    fn is_empty(&self) -> bool {
        self.st.is_none() && self.server.is_none() && self.headers.is_empty() && !self.needs_description()
    }
}

/// Who declared a matcher.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Owner {
    pub domain: String,
    pub name: String,
    /// "builtin" | "plugin"
    pub kind: &'static str,
}

/// Normalised `_type._proto` (lowercase, no `.local.`).
pub fn norm_type(t: &str) -> String {
    t.trim().trim_end_matches('.').trim_end_matches(".local").trim_end_matches('.').to_ascii_lowercase()
}

/// A resolved zeroconf service, independent of the mdns-sd types.
#[derive(Debug, Clone, Default)]
pub struct MdnsRecord {
    pub service_type: String,
    pub instance: String,
    pub hostname: String,
    pub host: String,
    pub port: u16,
    pub txt: BTreeMap<String, String>,
}

/// One SSDP message (NOTIFY or M-SEARCH response), headers lowercased.
#[derive(Debug, Clone, Default)]
pub struct SsdpRecord {
    pub host: String,
    pub headers: BTreeMap<String, String>,
    /// Parsed device description (only fetched when a matcher needs it).
    pub description: BTreeMap<String, String>,
}

impl SsdpRecord {
    pub fn header(&self, k: &str) -> Option<&str> {
        self.headers.get(&k.to_ascii_lowercase()).map(String::as_str)
    }
    pub fn usn(&self) -> &str {
        self.header("usn").unwrap_or_default()
    }
    /// `uuid:XXXX::urn:...` → `XXXX`.
    pub fn uuid(&self) -> String {
        let u = self.usn();
        u.strip_prefix("uuid:").unwrap_or(u).split("::").next().unwrap_or_default().to_owned()
    }
    pub fn port(&self) -> Option<u16> {
        let loc = url::Url::parse(self.header("location")?).ok()?;
        loc.port_or_known_default()
    }
    /// max-age from CACHE-CONTROL, at most a day: the number is the sender's, and a huge
    /// one would overflow the clock.
    pub fn max_age(&self) -> Option<u64> {
        let cc = self.header("cache-control")?.to_ascii_lowercase();
        let i = cc.find("max-age")?;
        cc[i + 7..].trim_start().trim_start_matches('=').trim().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok().map(|s: u64| s.min(MAX_AGE_S))
    }
}

/// Longest lifetime taken from an SSDP advertisement (seconds).
const MAX_AGE_S: u64 = 86_400;

/// Expand a template: literal text plus `{a|b|c}` groups (first non-empty var).
pub fn render(tpl: &str, var: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = tpl;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let group = &rest[start + 1..start + end];
        if let Some(v) = group.split('|').map(str::trim).find_map(|k| var(k).filter(|v| !v.is_empty())) {
            out.push_str(&v);
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

fn eq_ci(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

fn contains_ci(hay: &str, needle: &str) -> bool {
    hay.to_ascii_lowercase().contains(&needle.to_ascii_lowercase())
}

fn kv_ok(want: &BTreeMap<String, String>, get: &dyn Fn(&str) -> Option<String>) -> bool {
    want.iter().all(|(k, v)| match get(k) {
        None => false,
        Some(have) => v == "*" || eq_ci(&have, v),
    })
}

fn prefill(tpl: &BTreeMap<String, String>, var: &dyn Fn(&str) -> Option<String>) -> Map<String, Value> {
    let mut m = Map::new();
    if tpl.is_empty() {
        if let Some(h) = var("host") {
            m.insert("host".into(), Value::String(h));
        }
        return m;
    }
    for (k, t) in tpl {
        let v = render(t, var);
        if v.is_empty() {
            continue;
        }
        let val = if t.trim() == "{port}" { v.parse::<u64>().map(Value::from).unwrap_or(Value::String(v)) } else { Value::String(v) };
        m.insert(k.clone(), val);
    }
    m
}

/// Unique ids are compared case-insensitively and used in URLs: keep them tame.
pub fn clean_uid(s: &str) -> String {
    s.trim().to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect()
}

pub fn match_mdns(owners: &[(Owner, Matchers)], rec: &MdnsRecord) -> Vec<Found> {
    let ty = norm_type(&rec.service_type);
    let var = |k: &str| -> Option<String> {
        match k {
            "name" => Some(rec.instance.clone()),
            "host" => Some(rec.host.clone()),
            "hostname" => Some(rec.hostname.trim_end_matches('.').to_owned()),
            "port" => Some(rec.port.to_string()),
            _ => k.strip_prefix("txt:").and_then(|t| rec.txt.get(&t.to_ascii_lowercase()).cloned()),
        }
    };
    let mut out = vec![];
    for (owner, ms) in owners {
        for m in &ms.mdns {
            if norm_type(&m.service_type) != ty {
                continue;
            }
            if let Some(p) = &m.name_prefix {
                if !rec.instance.to_ascii_lowercase().starts_with(&p.to_ascii_lowercase()) {
                    continue;
                }
            }
            if !kv_ok(&m.txt, &|k| rec.txt.get(&k.to_ascii_lowercase()).cloned()) {
                continue;
            }
            let uid = m.unique_id.as_deref().map(|t| render(t, &var)).filter(|s| !s.is_empty()).unwrap_or_else(|| rec.instance.clone());
            let title = m.title.as_deref().map(|t| render(t, &var)).filter(|s| !s.trim().is_empty()).unwrap_or_else(|| rec.instance.clone());
            let mut aliases = vec![rec.instance.to_ascii_lowercase(), format!("{}.local", rec.instance.to_ascii_lowercase())];
            let hn = rec.hostname.trim_end_matches('.').to_ascii_lowercase();
            if !hn.is_empty() {
                aliases.push(hn);
            }
            let mut props: BTreeMap<String, String> = BTreeMap::new();
            props.insert("service_type".into(), ty.clone());
            for k in ["version", "model", "app", "gen", "board", "platform", "modelid", "project_name", "ver"] {
                if let Some(v) = rec.txt.get(k).filter(|v| !v.is_empty() && v.len() <= 64) {
                    props.insert(k.into(), v.clone());
                }
            }
            out.push(Found {
                domain: owner.domain.clone(),
                unique_id: clean_uid(&uid),
                name: title.trim().to_owned(),
                host: rec.host.clone(),
                port: Some(rec.port).filter(|p| *p > 0),
                source: Source::Mdns,
                properties: props,
                options: prefill(&m.prefill, &var),
                aliases,
                ttl: None,
            });
            break; // first matcher per owner wins
        }
    }
    out
}

/// Match an SSDP record. `with_desc`: whether `rec.description` was fetched;
/// matchers needing it are skipped otherwise.
pub fn match_ssdp(owners: &[(Owner, Matchers)], rec: &SsdpRecord, ttl: Duration) -> Vec<Found> {
    let st = rec.header("st").or_else(|| rec.header("nt")).unwrap_or_default().to_owned();
    let var = |k: &str| -> Option<String> {
        match k {
            "host" => Some(rec.host.clone()),
            "port" => rec.port().map(|p| p.to_string()),
            "usn" => Some(rec.usn().to_owned()),
            "uuid" => Some(rec.uuid()),
            "friendly_name" => rec.description.get("friendlyname").cloned(),
            "manufacturer" | "model" | "serial" => rec.description.get(k).cloned(),
            _ => k.strip_prefix("header:").and_then(|h| rec.header(h).map(str::to_owned)),
        }
    };
    let mut out = vec![];
    for (owner, ms) in owners {
        for m in &ms.ssdp {
            if m.is_empty() || !ssdp_pre_ok(m, rec, &st) {
                continue;
            }
            if m.needs_description() {
                let d = &rec.description;
                if d.is_empty() {
                    continue;
                }
                if m.manufacturer.as_deref().is_some_and(|w| !d.get("manufacturer").is_some_and(|h| contains_ci(h, w))) {
                    continue;
                }
                if m.model.as_deref().is_some_and(|w| !d.get("model").is_some_and(|h| contains_ci(h, w))) {
                    continue;
                }
            }
            let uid = m.unique_id.as_deref().map(|t| render(t, &var)).filter(|s| !s.is_empty()).unwrap_or_else(|| rec.uuid());
            if uid.is_empty() {
                continue;
            }
            let title = m
                .title
                .as_deref()
                .map(|t| render(t, &var))
                .filter(|s| !s.trim().is_empty())
                .or_else(|| rec.description.get("friendlyname").cloned())
                .unwrap_or_else(|| format!("{} ({})", owner.name, rec.host));
            let mut props = BTreeMap::new();
            for (k, v) in [("server", rec.header("server")), ("st", Some(st.as_str()))] {
                if let Some(v) = v.filter(|v| !v.is_empty() && v.len() <= 128) {
                    props.insert(k.to_owned(), v.to_owned());
                }
            }
            for k in ["manufacturer", "model"] {
                if let Some(v) = rec.description.get(k) {
                    props.insert(k.to_owned(), v.clone());
                }
            }
            out.push(Found {
                domain: owner.domain.clone(),
                unique_id: clean_uid(&uid),
                name: title.trim().to_owned(),
                host: rec.host.clone(),
                port: rec.port(),
                source: Source::Ssdp,
                properties: props,
                options: prefill(&m.prefill, &var),
                aliases: vec![],
                ttl: Some(ttl),
            });
            break;
        }
    }
    out
}

/// Criteria checkable without the description XML.
pub fn ssdp_pre_ok(m: &SsdpMatcher, rec: &SsdpRecord, st: &str) -> bool {
    if m.st.as_deref().is_some_and(|w| !eq_ci(st, w)) {
        return false;
    }
    if m.server.as_deref().is_some_and(|w| !rec.header("server").is_some_and(|h| contains_ci(h, w))) {
        return false;
    }
    kv_ok(&m.headers, &|k| rec.header(k).map(str::to_owned))
}

/// Builder helpers for built-in integrations.
pub fn mdns(service_type: &str) -> MdnsMatcher {
    MdnsMatcher { service_type: service_type.into(), ..Default::default() }
}

impl MdnsMatcher {
    pub fn name_prefix(mut self, p: &str) -> Self {
        self.name_prefix = Some(p.into());
        self
    }
    pub fn unique_id(mut self, t: &str) -> Self {
        self.unique_id = Some(t.into());
        self
    }
    pub fn title(mut self, t: &str) -> Self {
        self.title = Some(t.into());
        self
    }
    pub fn prefill(mut self, k: &str, t: &str) -> Self {
        self.prefill.insert(k.into(), t.into());
        self
    }
}
