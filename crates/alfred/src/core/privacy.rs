//! Location privacy: who may see a person's coordinates (docs/mobile-api.md › Location privacy).
//!
//! Each person linked to a user (and that person's device trackers) carries the user's
//! choice: `everyone` in the home, `admins` only, or `only_me`. Viewers outside it still see
//! the state (home / away / zone name); latitude, longitude and the other fix attributes are
//! stripped from every read path (REST, WebSocket, history, map, assistant / MCP tools).

use super::State;
use crate::auth::Principal;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// Attributes that reveal where someone is.
pub const LOCATION_ATTRS: &[&str] = &["latitude", "longitude", "gps_accuracy", "altitude", "speed", "course", "vertical_accuracy", "gps"];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    #[default]
    Everyone,
    Admins,
    OnlyMe,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub owner: String,
    pub visibility: Visibility,
}

#[derive(Default)]
pub struct LocationPrivacy {
    rules: RwLock<HashMap<String, Rule>>,
}

impl LocationPrivacy {
    /// Replace every rule (entity id → owner + visibility).
    pub fn set_rules(&self, rules: HashMap<String, Rule>) {
        *self.rules.write() = rules;
    }

    pub fn rule(&self, entity_id: &str) -> Option<Rule> {
        self.rules.read().get(entity_id).cloned()
    }

    /// May `who` see the coordinates of `entity_id`? `None` = the hub itself (automations).
    pub fn allowed(&self, who: Option<&Principal>, entity_id: &str) -> bool {
        let Some(p) = who else { return true };
        let Some(r) = self.rules.read().get(entity_id).cloned() else { return true };
        if p.user_id.is_none() && p.name.starts_with("system:") && p.is_owner() {
            return true;
        }
        if p.user_id.as_deref() == Some(r.owner.as_str()) {
            return true;
        }
        match r.visibility {
            Visibility::Everyone => true,
            Visibility::Admins => p.is_admin(),
            Visibility::OnlyMe => false,
        }
    }

    /// Strip coordinates the viewer may not see. Returns whether anything was removed.
    pub fn redact(&self, who: &Principal, s: &mut State) -> bool {
        if self.allowed(Some(who), &s.entity_id) {
            return false;
        }
        strip(&mut s.attributes)
    }

    pub fn redact_all(&self, who: &Principal, mut states: Vec<State>) -> Vec<State> {
        if self.rules.read().is_empty() {
            return states;
        }
        for s in &mut states {
            self.redact(who, s);
        }
        states
    }

    /// Redact a serialized state (`{entity_id, attributes, …}`) in place.
    pub fn redact_value(&self, who: &Principal, v: &mut Value) {
        let Some(id) = v.get("entity_id").and_then(Value::as_str).map(str::to_owned) else { return };
        if self.allowed(Some(who), &id) {
            return;
        }
        if let Some(a) = v.get_mut("attributes").and_then(Value::as_object_mut) {
            strip(a);
        }
    }

    /// Redact `new_state` / `old_state` of a `state_changed` event's data.
    pub fn redact_event_data(&self, who: &Principal, data: &mut Value) {
        for k in ["new_state", "old_state"] {
            if let Some(s) = data.get_mut(k) {
                self.redact_value(who, s);
            }
        }
    }
}

pub fn strip(a: &mut serde_json::Map<String, Value>) -> bool {
    let mut any = false;
    for k in LOCATION_ATTRS {
        any |= a.remove(*k).is_some();
    }
    any
}
