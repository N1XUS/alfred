//! `switch_as_x` helper (HA-compatible): show a switch as a light, fan, cover,
//! lock, siren or valve. The new entity mirrors the switch and its services
//! switch it (`invert` swaps on/off, e.g. a normally-open valve).

use super::watch;
use crate::core::{split_entity_id, Attributes, Context, EntityOwner, Hub, ServiceCall, Target, STATE_UNAVAILABLE, STATE_UNKNOWN};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

pub const TARGETS: [&str; 6] = ["light", "fan", "cover", "lock", "siren", "valve"];

pub struct SwitchAsX;

const META: Meta = Meta::new("switch_as_x", "Change device type of a switch", "Show a switch as a light, fan, cover, lock, siren or valve");

#[async_trait]
impl Integration for SwitchAsX {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["entity_id", "target_domain"],
            "properties": {
                "entity_id": { "type": "string", "title": "Switch", "format": "entity", "x-domains": ["switch", "input_boolean"] },
                "target_domain": { "type": "string", "title": "Show as", "enum": TARGETS, "default": "light" },
                "name": { "type": "string", "title": "Name (default: the switch's)" },
                "invert": { "type": "boolean", "title": "Invert (switch off = open / locked / on)" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let source = ctx.opt_str("entity_id").ok_or_else(|| anyhow!("entity_id is required"))?;
        let Some((domain, object)) = split_entity_id(&source) else { bail!("invalid entity id '{source}'") };
        // A script shown as a light would run for whoever may only switch lights.
        if !matches!(domain, "switch" | "input_boolean") {
            bail!("{source} is not a switch");
        }
        let target = ctx.opt_str("target_domain").unwrap_or_else(|| "light".into());
        if !TARGETS.contains(&target.as_str()) {
            bail!("target_domain must be one of {}", TARGETS.join(", "));
        }
        let name = ctx.opt_str("name");
        // Same object id as the switch (switch.kitchen → light.kitchen), like HA.
        let id = ctx.add_entity("switch_as_x", &target, object, None, None, None);
        let rt = Arc::new(Rt {
            hub: ctx.hub.clone(),
            id: id.clone(),
            owner: format!("switch_as_x:{}", ctx.entry.entry_id),
            source: source.clone(),
            target,
            invert: ctx.opt_bool("invert").unwrap_or(false),
            name,
        });
        ctx.hub.services.set_owner(&id, rt.clone());
        rt.publish(&Context::new());
        let w = rt.clone();
        watch(ctx, HashSet::from([source]), move |_, _, c| w.publish(c));
        Ok(())
    }
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    owner: String,
    source: String,
    target: String,
    invert: bool,
    name: Option<String>,
}

/// Mirrored state of the switch (`on` = switch on, after `invert`).
pub fn mirrored(target: &str, on: bool) -> &'static str {
    match (target, on) {
        ("cover" | "valve", true) => "open",
        ("cover" | "valve", false) => "closed",
        ("lock", true) => "locked",
        ("lock", false) => "unlocked",
        (_, true) => "on",
        (_, false) => "off",
    }
}

impl Rt {
    fn publish(&self, ctx: &Context) {
        let src = self.hub.states.get(&self.source);
        let mut a = Attributes::new();
        let name = self.name.clone().or_else(|| src.as_ref().map(|s| s.name())).unwrap_or_else(|| self.id.clone());
        a.insert("friendly_name".into(), json!(name));
        if let Some(i) = src.as_ref().and_then(|s| s.attributes.get("icon")) {
            a.insert("icon".into(), i.clone());
        }
        if self.target == "light" {
            a.insert("supported_color_modes".into(), json!(["onoff"]));
            a.insert("color_mode".into(), json!("onoff"));
        }
        let st = match src.as_ref().map(|s| s.state.as_str()) {
            None | Some(STATE_UNAVAILABLE) => STATE_UNAVAILABLE,
            Some(STATE_UNKNOWN) => STATE_UNKNOWN,
            Some(s) => mirrored(&self.target, (s == "on") != self.invert),
        };
        self.hub.set_state(&self.id, st, a, ctx.child());
    }
}

#[async_trait]
impl EntityOwner for Rt {
    fn owner_name(&self) -> String {
        self.owner.clone()
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let on = match call.service.as_str() {
            "turn_on" | "open_cover" | "open_valve" | "lock" => true,
            "turn_off" | "close_cover" | "close_valve" | "unlock" => false,
            "stop_cover" | "stop_valve" => return Ok(Value::Null),
            "toggle" => !self.hub.states.get(&self.source).is_some_and(|s| (s.state == "on") != self.invert),
            other => bail!("{}.{other} is not supported for a switch shown as {}", call.domain, self.target),
        };
        let svc = if on != self.invert { "turn_on" } else { "turn_off" };
        let domain = split_entity_id(&self.source).map(|(d, _)| d).unwrap_or("switch");
        // As the caller: the switch behind it is checked on its own.
        hub.call_service_by(call.actor.as_ref(), domain, svc, Target::entities([self.source.clone()]), Default::default(), call.context.child()).await?;
        self.publish(&call.context);
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn switch_as_light_and_inverted_valve() {
        let (h, _d) = hub();
        virtual_entity(&h, "switch.kitchen", "off", json!({"friendly_name": "Kitchen"}));
        let _c = setup(&h, &SwitchAsX, "switch_as_x", "x1", json!({"entity_id": "switch.kitchen", "target_domain": "light"})).await.unwrap();
        assert_eq!(state(&h, "light.kitchen"), "off");
        assert_eq!(attr(&h, "light.kitchen", "friendly_name"), json!("Kitchen"));
        call(&h, "light", "turn_on", json!({"entity_id": "light.kitchen"})).await.unwrap();
        assert_eq!(state(&h, "switch.kitchen"), "on");
        assert_eq!(state(&h, "light.kitchen"), "on");
        call(&h, "light", "toggle", json!({"entity_id": "light.kitchen"})).await.unwrap();
        assert_eq!(state(&h, "switch.kitchen"), "off");

        virtual_entity(&h, "switch.water", "off", json!({}));
        let _v = setup(&h, &SwitchAsX, "switch_as_x", "x2", json!({"entity_id": "switch.water", "target_domain": "valve", "invert": true})).await.unwrap();
        assert_eq!(state(&h, "valve.water"), "open", "inverted: off = open");
        call(&h, "valve", "close_valve", json!({"entity_id": "valve.water"})).await.unwrap();
        assert_eq!(state(&h, "switch.water"), "on");
        assert_eq!(state(&h, "valve.water"), "closed");
        set(&h, "switch.water", "unavailable");
        wait_for(|| state(&h, "valve.water") == "unavailable", "mirrors unavailable").await;
        assert!(setup(&h, &SwitchAsX, "switch_as_x", "x3", json!({"entity_id": "switch.water", "target_domain": "climate"})).await.is_err());
        assert!(setup(&h, &SwitchAsX, "switch_as_x", "x4", json!({"entity_id": "script.unlock_door", "target_domain": "light"})).await.is_err());
    }

    #[test]
    fn mirrors() {
        assert_eq!(mirrored("lock", true), "locked");
        assert_eq!(mirrored("cover", false), "closed");
        assert_eq!(mirrored("siren", true), "on");
    }
}
