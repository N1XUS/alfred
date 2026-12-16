//! Device firmware `update` entities (HA `update` domain, `device_class:
//! firmware`), shared by the integrations that can report or install device
//! firmware (Shelly, ESPHome, MQTT / Zigbee2MQTT). See docs/firmware-updates.md.
//!
//! - [`Firmware`] builds the HA attributes (`installed_version`,
//!   `latest_version`, `title`, `release_summary`, `release_url`,
//!   `in_progress`, `update_percentage`, `auto_update`, `skipped_version`,
//!   `supported_features`, `entity_category: config`) and the state (`on` =
//!   a newer, not skipped version is offered).
//! - `update.skip` / `update.clear_skipped` are persisted per entity in the
//!   hub storage ([`skip`], [`apply_skip`]), so a skipped version stays
//!   skipped across restarts and re-announcements.
//! - Nothing here installs on its own: integrations install only on an
//!   explicit `update.install` call ([`check_install`]).

use super::{Attributes, Context, Hub};
use anyhow::{bail, Result};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

pub use super::features::update as feat;

const K_SKIPPED: &str = "firmware/skipped";

/// Firmware facts of one device, as an integration knows them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Firmware {
    pub installed: Option<String>,
    pub latest: Option<String>,
    pub title: Option<String>,
    pub release_summary: Option<String>,
    pub release_url: Option<String>,
    pub in_progress: bool,
    /// 0–100 while installing, when the device reports it.
    pub percentage: Option<f64>,
    /// [`feat`] bits.
    pub features: u64,
}

/// `on` / `off` from the versions (`unknown` until both are known).
fn state_for(installed: Option<&str>, latest: Option<&str>, skipped: Option<&str>) -> &'static str {
    match (installed, latest) {
        (Some(i), Some(l)) if i != l && skipped != Some(l) => "on",
        (Some(_), Some(_)) => "off",
        _ => crate::core::STATE_UNKNOWN,
    }
}

impl Firmware {
    pub fn state(&self, skipped: Option<&str>) -> &'static str {
        state_for(self.installed.as_deref(), self.latest.as_deref(), skipped)
    }

    /// HA attributes (without `friendly_name`).
    pub fn attributes(&self, skipped: Option<&str>) -> Attributes {
        let mut a = Attributes::new();
        a.insert("device_class".into(), json!("firmware"));
        a.insert("entity_category".into(), json!("config"));
        a.insert("installed_version".into(), json!(self.installed));
        a.insert("latest_version".into(), json!(self.latest));
        a.insert("title".into(), json!(self.title));
        a.insert("release_summary".into(), json!(self.release_summary));
        a.insert("release_url".into(), json!(self.release_url));
        a.insert("in_progress".into(), json!(self.in_progress));
        a.insert("update_percentage".into(), if self.in_progress { json!(self.percentage) } else { Value::Null });
        a.insert("auto_update".into(), json!(false));
        a.insert("skipped_version".into(), json!(skipped));
        a.insert("supported_features".into(), json!(self.features));
        a.insert("entity_picture".into(), Value::Null);
        a
    }

    /// Set the entity's state, with the persisted skipped version applied.
    pub fn publish(&self, hub: &Hub, entity_id: &str, friendly: &str, ctx: Context) {
        let skipped = skipped(hub, entity_id);
        let mut a = self.attributes(skipped.as_deref());
        a.insert("friendly_name".into(), json!(friendly));
        hub.set_state(entity_id, self.state(skipped.as_deref()), a, ctx);
    }
}

fn load(hub: &Hub) -> HashMap<String, String> {
    hub.storage.get(K_SKIPPED).ok().flatten().unwrap_or_default()
}

/// The version the user skipped for this entity.
pub fn skipped(hub: &Hub, entity_id: &str) -> Option<String> {
    load(hub).remove(entity_id)
}

fn set_skipped(hub: &Hub, entity_id: &str, version: Option<String>) {
    let mut m = load(hub);
    let changed = match version {
        Some(v) => m.insert(entity_id.to_owned(), v.clone()) != Some(v),
        None => m.remove(entity_id).is_some(),
    };
    if changed {
        if let Err(e) = hub.storage.set(K_SKIPPED, &m) {
            tracing::warn!("saving skipped firmware versions: {e:#}");
        }
    }
}

fn attr_str(a: &Map<String, Value>, k: &str) -> Option<String> {
    match a.get(k)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Apply the persisted skip to a state an integration is about to publish:
/// `skipped_version` attribute, and `on`/`off` recomputed from the versions.
pub fn apply_skip(hub: &Hub, entity_id: &str, state: &mut String, attrs: &mut Attributes) {
    let skipped = skipped(hub, entity_id);
    attrs.insert("skipped_version".into(), json!(skipped));
    if state == "on" || state == "off" {
        let (i, l) = (attr_str(attrs, "installed_version"), attr_str(attrs, "latest_version"));
        if i.is_some() && l.is_some() {
            *state = state_for(i.as_deref(), l.as_deref(), skipped.as_deref()).to_owned();
        }
    }
}

/// `update.skip` (remember the offered version) or `update.clear_skipped`
/// for an entity, then re-publish its state. `Ok(false)`: not one of the two.
pub fn skip(hub: &Hub, entity_id: &str, service: &str, ctx: &Context) -> Result<bool> {
    let cur = hub.states.get(entity_id);
    match service {
        "skip" => {
            let Some(cur) = &cur else { bail!("{entity_id} has no state yet") };
            let latest = attr_str(&cur.attributes, "latest_version");
            if latest.is_none() || latest == attr_str(&cur.attributes, "installed_version") {
                bail!("no update to skip");
            }
            set_skipped(hub, entity_id, latest);
        }
        "clear_skipped" => set_skipped(hub, entity_id, None),
        _ => return Ok(false),
    }
    if let Some(cur) = cur {
        let (mut st, mut a) = (cur.state, cur.attributes);
        apply_skip(hub, entity_id, &mut st, &mut a);
        hub.set_state(entity_id, &st, a, ctx.clone());
    }
    Ok(true)
}

/// Refuse `update.install` that can't run: nothing offered, already
/// installing, or a specific version without `SPECIFIC_VERSION`. Returns the
/// requested version (if any).
pub fn check_install(hub: &Hub, entity_id: &str, data: &Map<String, Value>) -> Result<Option<String>> {
    let Some(cur) = hub.states.get(entity_id) else { bail!("{entity_id} has no state yet") };
    let a = &cur.attributes;
    let features = a.get("supported_features").and_then(Value::as_u64).unwrap_or(0);
    if features & feat::INSTALL == 0 {
        bail!("{entity_id} can't install updates");
    }
    if a.get("in_progress").is_some_and(|v| v.as_bool() == Some(true) || v.is_number()) {
        bail!("an update is already being installed");
    }
    let version = data.get("version").and_then(|v| match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    });
    if version.is_some() && features & feat::SPECIFIC_VERSION == 0 {
        bail!("{entity_id} can't install a specific version");
    }
    let (i, l) = (attr_str(a, "installed_version"), attr_str(a, "latest_version"));
    if version.is_none() && (l.is_none() || i == l) {
        bail!("no update available");
    }
    Ok(version)
}

/// Mark an entity as installing (until the integration reports otherwise).
pub fn mark_installing(hub: &Hub, entity_id: &str, ctx: &Context) {
    if let Some(cur) = hub.states.get(entity_id) {
        let mut a = cur.attributes;
        a.insert("in_progress".into(), json!(true));
        hub.set_state(entity_id, &cur.state, a, ctx.clone());
    }
}

/// Is this a device firmware `update` entity?
pub fn is_firmware(st: &crate::core::State) -> bool {
    st.entity_id.starts_with("update.") && st.attributes.get("device_class").and_then(Value::as_str) == Some("firmware")
}

/// Every firmware update entity (for the AI, repairs and the UI list):
/// entity, device, versions, whether an update is offered / installing.
pub fn list(hub: &Hub, visible: &dyn Fn(&str) -> bool) -> Vec<Value> {
    let mut out: Vec<Value> = hub
        .states
        .all()
        .into_iter()
        .filter(|s| is_firmware(s) && visible(&s.entity_id))
        .map(|s| {
            let a = &s.attributes;
            let device_id = hub.registry.entity(&s.entity_id).and_then(|e| e.device_id);
            let device = device_id.as_deref().and_then(|d| hub.registry.device(d)).map(|d| d.name);
            let features = a.get("supported_features").and_then(Value::as_u64).unwrap_or(0);
            json!({
                "entity_id": s.entity_id,
                "name": s.name(),
                "device_id": device_id,
                "device": device,
                "available": s.state == "on",
                "state": s.state,
                "installed_version": attr_str(a, "installed_version"),
                "latest_version": attr_str(a, "latest_version"),
                "skipped_version": attr_str(a, "skipped_version"),
                "in_progress": a.get("in_progress").cloned().unwrap_or(json!(false)),
                "update_percentage": a.get("update_percentage").cloned().unwrap_or(Value::Null),
                "release_url": a.get("release_url").cloned().unwrap_or(Value::Null),
                "can_install": features & feat::INSTALL != 0,
            })
        })
        .collect();
    out.sort_by(|a, b| (b["available"] == json!(true)).cmp(&(a["available"] == json!(true))).then(a["name"].as_str().cmp(&b["name"].as_str())));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::hub;

    fn fw(i: &str, l: &str) -> Firmware {
        Firmware {
            installed: Some(i.into()),
            latest: Some(l.into()),
            title: Some("Plug firmware".into()),
            features: feat::INSTALL | feat::PROGRESS,
            ..Default::default()
        }
    }

    #[test]
    fn attributes_and_state() {
        let f = fw("1.0", "1.1");
        assert_eq!(f.state(None), "on");
        assert_eq!(f.state(Some("1.1")), "off");
        assert_eq!(fw("1.1", "1.1").state(None), "off");
        assert_eq!(Firmware::default().state(None), "unknown");
        let a = f.attributes(None);
        assert_eq!(a["device_class"], "firmware");
        assert_eq!(a["entity_category"], "config");
        assert_eq!(a["installed_version"], "1.0");
        assert_eq!(a["latest_version"], "1.1");
        assert_eq!(a["in_progress"], false);
        assert_eq!(a["update_percentage"], Value::Null);
        assert_eq!(a["supported_features"], feat::INSTALL | feat::PROGRESS);
        assert_eq!(a["auto_update"], false);
        let busy = Firmware { in_progress: true, percentage: Some(42.0), ..f };
        assert_eq!(busy.attributes(None)["update_percentage"], 42.0);
    }

    #[test]
    fn skip_persists_and_clears() {
        let (h, _d) = hub();
        let id = "update.plug_firmware";
        fw("1.0", "1.1").publish(&h, id, "Plug firmware", Context::new());
        assert_eq!(h.states.get(id).unwrap().state, "on");
        assert!(check_install(&h, id, &Map::new()).is_ok());
        assert!(skip(&h, id, "skip", &Context::new()).unwrap());
        let s = h.states.get(id).unwrap();
        assert_eq!((s.state.as_str(), s.attributes["skipped_version"].clone()), ("off", json!("1.1")));
        // A re-publish by the integration (e.g. after a restart) keeps the skip.
        fw("1.0", "1.1").publish(&h, id, "Plug firmware", Context::new());
        assert_eq!(h.states.get(id).unwrap().state, "off");
        assert_eq!(skipped(&h, id).as_deref(), Some("1.1"));
        // A newer release than the skipped one is offered again.
        fw("1.0", "1.2").publish(&h, id, "Plug firmware", Context::new());
        assert_eq!(h.states.get(id).unwrap().state, "on");
        fw("1.0", "1.1").publish(&h, id, "Plug firmware", Context::new());
        assert!(skip(&h, id, "clear_skipped", &Context::new()).unwrap());
        let s = h.states.get(id).unwrap();
        assert_eq!((s.state.as_str(), s.attributes["skipped_version"].clone()), ("on", Value::Null));
        assert!(!skip(&h, id, "install", &Context::new()).unwrap());
        // Nothing to skip / install when up to date.
        fw("1.1", "1.1").publish(&h, id, "Plug firmware", Context::new());
        assert!(skip(&h, id, "skip", &Context::new()).is_err());
        assert!(check_install(&h, id, &Map::new()).is_err());
    }

    #[test]
    fn install_guards() {
        let (h, _d) = hub();
        let id = "update.x_firmware";
        Firmware { features: 0, ..fw("1", "2") }.publish(&h, id, "X", Context::new());
        assert!(check_install(&h, id, &Map::new()).is_err(), "no INSTALL feature");
        fw("1", "2").publish(&h, id, "X", Context::new());
        let mut d = Map::new();
        d.insert("version".into(), json!("1.5"));
        assert!(check_install(&h, id, &d).is_err(), "no SPECIFIC_VERSION");
        mark_installing(&h, id, &Context::new());
        assert!(check_install(&h, id, &Map::new()).is_err(), "already installing");
        let l = list(&h, &|_| true);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0]["available"], true);
        assert_eq!(l[0]["in_progress"], true);
        assert!(list(&h, &|_| false).is_empty());
    }
}
