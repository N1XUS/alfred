use super::*;

pub(super) struct AutoOwner(pub(super) Weak<Engine>);

#[async_trait]
impl EntityOwner for AutoOwner {
    fn owner_name(&self) -> String {
        "automation".into()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let eng = self.0.upgrade().ok_or_else(|| anyhow!("engine gone"))?;
        for eid in &call.entity_ids {
            let id = eng.autos.lock().values().find(|r| format!("automation.{}", slugify(&r.def.id)) == *eid).map(|r| r.def.id.clone());
            let Some(id) = id else { continue };
            match call.service.as_str() {
                "turn_on" => {
                    eng.set_enabled(&id, true)?;
                }
                "turn_off" => {
                    eng.set_enabled(&id, false)?;
                }
                "trigger" => {
                    let skip = !call.data.get("skip_condition").and_then(Value::as_bool).unwrap_or(true);
                    eng.trigger_by(&id, json!({ "platform": null, "description": "manual" }), call.context.clone(), !skip, call.actor.clone())?;
                }
                other => bail!("automation.{other} not supported"),
            }
        }
        Ok(Value::Null)
    }
}

pub(super) struct ScriptOwner(pub(super) Weak<Engine>);

#[async_trait]
impl EntityOwner for ScriptOwner {
    fn owner_name(&self) -> String {
        "script".into()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let eng = self.0.upgrade().ok_or_else(|| anyhow!("engine gone"))?;
        for eid in &call.entity_ids {
            let id = eid.trim_start_matches("script.");
            match call.service.as_str() {
                "turn_on" => {
                    let vars = call.data.get("variables").and_then(Value::as_object).cloned().unwrap_or_default();
                    eng.run_script_by(id, vars, call.context.clone(), false, call.actor.clone()).await?;
                }
                "turn_off" => {
                    if let Some(rt) = eng.scripts.lock().get_mut(id) {
                        rt.stop();
                    }
                    if let Some(st) = eng.hub.states.get(eid) {
                        eng.hub.set_state(eid, "off", st.attributes, call.context.clone());
                    }
                }
                other => bail!("script.{other} not supported"),
            }
        }
        Ok(Value::Null)
    }
}

pub(super) struct SceneOwner(pub(super) Weak<Engine>);

#[async_trait]
impl EntityOwner for SceneOwner {
    fn owner_name(&self) -> String {
        "scene".into()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let eng = self.0.upgrade().ok_or_else(|| anyhow!("engine gone"))?;
        if call.service != "turn_on" {
            bail!("scene.{} not supported", call.service);
        }
        for eid in &call.entity_ids {
            eng.activate_scene_by(eid.trim_start_matches("scene."), call.context.clone(), call.actor.clone()).await?;
        }
        Ok(Value::Null)
    }
}
