//! Template sensors / binary sensors: state computed from a Jinja template,
//! re-rendered when referenced entities change and every minute.

use super::{Integration, SetupCtx};
use crate::core::{Attributes, Context, Hub, STATE_UNAVAILABLE};
use crate::template::{referenced_entities, render, truthy};
use anyhow::{bail, Result};
use async_trait::async_trait;
use serde_json::{json, Map};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

pub struct Template;

#[derive(Debug, Clone)]
pub struct TemplateDef {
    pub binary: bool,
    pub name: String,
    pub state_template: String,
    pub availability_template: Option<String>,
    pub unit: Option<String>,
    pub device_class: Option<String>,
    pub icon: Option<String>,
}

impl TemplateDef {
    /// Entities whose changes require a re-render.
    pub fn watched(&self) -> HashSet<String> {
        let mut w: HashSet<String> = referenced_entities(&self.state_template).into_iter().collect();
        if let Some(a) = &self.availability_template {
            w.extend(referenced_entities(a));
        }
        w
    }

    /// Compute (state, attributes).
    pub fn evaluate(&self, hub: &Arc<Hub>) -> (String, Attributes) {
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(self.name));
        if let Some(u) = &self.unit {
            a.insert("unit_of_measurement".into(), json!(u));
            if !self.binary {
                a.insert("state_class".into(), json!("measurement"));
            }
        }
        if let Some(d) = &self.device_class {
            a.insert("device_class".into(), json!(d));
        }
        if let Some(i) = &self.icon {
            a.insert("icon".into(), json!(i));
        }
        let vars = Map::new();
        if let Some(av) = &self.availability_template {
            match render(hub, av, &vars) {
                Ok(s) if truthy(&s) => {}
                Ok(_) => return (STATE_UNAVAILABLE.into(), a),
                Err(e) => {
                    tracing::debug!("template {}: availability: {e:#}", self.name);
                    return (STATE_UNAVAILABLE.into(), a);
                }
            }
        }
        match render(hub, &self.state_template, &vars) {
            Ok(s) => {
                let s = s.trim().to_owned();
                if self.binary {
                    (if truthy(&s) { "on" } else { "off" }.into(), a)
                } else {
                    (s, a)
                }
            }
            Err(e) => {
                tracing::warn!("template {}: {e:#}", self.name);
                (STATE_UNAVAILABLE.into(), a)
            }
        }
    }
}

#[async_trait]
impl Integration for Template {
    fn domain(&self) -> &'static str {
        "template"
    }
    fn name(&self) -> &'static str {
        "Template"
    }
    fn description(&self) -> &'static str {
        "Sensors and binary sensors whose state is computed from a template"
    }
    fn config_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "required": ["name", "state_template"],
            "properties": {
                "kind": { "type": "string", "title": "Kind", "enum": ["sensor", "binary_sensor"], "default": "sensor" },
                "name": { "type": "string", "title": "Name" },
                "state_template": { "type": "string", "title": "State template", "format": "template", "examples": ["{{ states('sensor.a') | float + states('sensor.b') | float }}"] },
                "unit": { "type": "string", "title": "Unit of measurement" },
                "device_class": { "type": "string", "title": "Device class" },
                "icon": { "type": "string", "title": "Icon" },
                "availability_template": { "type": "string", "title": "Availability template", "format": "template" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let binary = match ctx.opt_str("kind").as_deref() {
            None | Some("sensor") => false,
            Some("binary_sensor") => true,
            Some(k) => bail!("unknown kind '{k}'"),
        };
        let Some(state_template) = ctx.opt_str("state_template") else { bail!("state_template is required") };
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let def = TemplateDef {
            binary,
            name: name.clone(),
            state_template,
            availability_template: ctx.opt_str("availability_template"),
            unit: ctx.opt_str("unit"),
            device_class: ctx.opt_str("device_class"),
            icon: ctx.opt_str("icon"),
        };
        // Surface syntax errors at setup time.
        if let Err(e) = crate::template::render(&ctx.hub, &def.state_template, &Map::new()) {
            if e.to_string().contains("syntax") {
                bail!("{e}");
            }
        }
        let domain = if binary { "binary_sensor" } else { "sensor" };
        let id = ctx.add_entity("template", domain, &name, None, None, None);
        let hub = ctx.hub.clone();
        let mut watched = def.watched();
        watched.remove(&id);
        let mut rx = hub.bus.subscribe();
        let push = {
            let hub = hub.clone();
            move || {
                let (st, a) = def.evaluate(&hub);
                hub.set_state(&id, &st, a, Context::new());
            }
        };
        push();
        ctx.spawn(async move {
            let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + Duration::from_secs(60), Duration::from_secs(60));
            loop {
                tokio::select! {
                    _ = tick.tick() => push(),
                    ev = crate::core::bus::recv(&mut rx) => {
                        let Some(ev) = ev else { return };
                        if ev.event_type == crate::core::EVENT_STATE_CHANGED {
                            let hit = ev.data.get("entity_id").and_then(|v| v.as_str()).is_some_and(|e| watched.contains(e));
                            if hit {
                                push();
                            }
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::Storage;
    use crate::integrations::ConfigEntry;

    fn hub() -> (Arc<Hub>, tempfile::TempDir) {
        let (s, d) = Storage::temp();
        (Hub::new(s, d.path().to_owned()).unwrap(), d)
    }

    #[tokio::test]
    async fn evaluates_and_follows_changes() {
        let (h, _d) = hub();
        h.states.set("sensor.a", "2", Default::default(), false, Context::new());
        h.states.set("sensor.b", "3.5", Default::default(), false, Context::new());
        let opts = json!({"name": "Sum", "state_template": "{{ states('sensor.a') | float + states('sensor.b') | float }}", "unit": "W",
            "availability_template": "{{ has_value('sensor.a') }}"});
        let entry = ConfigEntry { entry_id: "e1".into(), domain: "template".into(), title: "Sum".into(), options: opts.as_object().cloned().unwrap(), enabled: true };
        let mut ctx = SetupCtx::new(h.clone(), entry);
        Template.setup(&mut ctx).await.unwrap();
        let st = h.states.get("sensor.sum").unwrap();
        assert_eq!(st.state, "5.5");
        assert_eq!(st.attributes["unit_of_measurement"], "W");
        h.states.set("sensor.b", "10", Default::default(), false, Context::new());
        let mut ok = false;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if h.states.get("sensor.sum").unwrap().state == "12.0" {
                ok = true;
                break;
            }
        }
        assert!(ok, "re-rendered on change: {}", h.states.get("sensor.sum").unwrap().state);
        h.states.set("sensor.a", "unavailable", Default::default(), false, Context::new());
        let mut unav = false;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if h.states.get("sensor.sum").unwrap().state == "unavailable" {
                unav = true;
                break;
            }
        }
        assert!(unav);
    }

    #[tokio::test]
    async fn binary_template() {
        let (h, _d) = hub();
        h.states.set("sensor.t", "25", Default::default(), false, Context::new());
        let def = TemplateDef { binary: true, name: "Hot".into(), state_template: "{{ states('sensor.t') | float > 24 }}".into(), availability_template: None, unit: None, device_class: Some("heat".into()), icon: None };
        assert_eq!(def.evaluate(&h).0, "on");
        h.states.set("sensor.t", "20", Default::default(), false, Context::new());
        assert_eq!(def.evaluate(&h).0, "off");
        assert!(def.watched().contains("sensor.t"));
    }
}
