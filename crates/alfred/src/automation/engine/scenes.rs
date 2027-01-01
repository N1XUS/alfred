use super::*;

impl Engine {
    pub fn scenes(&self) -> Vec<Scene> {
        let mut v: Vec<Scene> = self.scenes.lock().values().cloned().collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    pub fn save_scene(&self, mut s: Scene) -> Result<Scene> {
        if s.id.is_empty() {
            s.id = slugify(&s.name);
        }
        s.id = slugify(&s.id);
        self.hub.storage.set(&format!("{K_SCENE}{}", s.id), &s)?;
        self.install_scene(s.clone());
        Ok(s)
    }

    pub fn delete_scene(&self, id: &str) -> Result<bool> {
        let existed = self.hub.storage.delete(&format!("{K_SCENE}{id}"))?;
        self.scenes.lock().remove(id);
        self.hub.states.remove(&format!("scene.{id}"), Context::new());
        Ok(existed)
    }

    pub(super) fn install_scene(&self, s: Scene) {
        let entity_id = format!("scene.{}", s.id);
        self.hub.services.set_owner(&entity_id, Arc::new(SceneOwner(self.me.clone())));
        self.hub.registry.get_or_create_entity("scene", Some(&s.id), &entity_id, None, None);
        let prev = self.hub.states.get(&entity_id).map(|st| st.state).unwrap_or_else(|| "unknown".into());
        let mut attrs = Map::new();
        attrs.insert("friendly_name".into(), json!(s.name));
        attrs.insert("entity_id".into(), json!(s.entities.keys().collect::<Vec<_>>()));
        if let Some(i) = &s.icon {
            attrs.insert("icon".into(), json!(i));
        }
        self.hub.set_state(&entity_id, &prev, attrs, Context::new());
        self.scenes.lock().insert(s.id.clone(), s);
    }

    pub async fn activate_scene(&self, id: &str, ctx: Context) -> Result<()> {
        self.activate_scene_by(id, ctx, None).await
    }

    /// [`Self::activate_scene`] for a caller: the whole scene is checked first (every
    /// entity's call, step-up from away), so a refused entity applies nothing.
    pub async fn activate_scene_by(&self, id: &str, ctx: Context, actor: Option<Arc<crate::auth::Actor>>) -> Result<()> {
        let s = self.scenes.lock().get(id).cloned().ok_or_else(|| anyhow!("scene {id} not found"))?;
        if let Some(a) = &actor {
            check_scene_calls(&self.hub, &s.entities, a)?;
        }
        apply_scene_states_by(&self.hub, &s.entities, ctx.clone(), actor).await;
        let eid = format!("scene.{id}");
        if let Some(st) = self.hub.states.get(&eid) {
            self.hub.set_state(&eid, &Utc::now().to_rfc3339(), st.attributes, ctx);
        }
        Ok(())
    }

    /// Snapshot current states of `entity_ids` into a new/updated scene.
    pub fn snapshot_scene(&self, id: &str, name: &str, entity_ids: &[String]) -> Result<Scene> {
        let entities = snapshot(&self.hub, entity_ids);
        self.save_scene(Scene { id: id.to_owned(), name: name.to_owned(), icon: None, entities })
    }

    pub(super) fn register_services(&self) {
        let me = self.me.clone();
        // Snapshots any entity's state into a scene anyone may later apply: sensitive.
        self.hub.register_service_access(
            crate::core::Access::Sensitive,
            "scene",
            "create",
            "Create scene",
            "Snapshot entities into a scene",
            json!({"scene_id": {"required": true}, "snapshot_entities": {"description": "entity ids"}}),
            Arc::new(move |_hub, call: ServiceCall| {
                let me = me.clone();
                Box::pin(async move {
                    let eng = me.upgrade().ok_or_else(|| anyhow!("engine gone"))?;
                    let id = call.get_str("scene_id").ok_or_else(|| anyhow!("scene_id required"))?.to_owned();
                    let ents = crate::core::value_to_list(call.data.get("snapshot_entities").unwrap_or(&Value::Null));
                    let s = eng.snapshot_scene(&id, &id.replace('_', " "), &ents)?;
                    Ok(json!({ "scene": s.id }))
                })
            }),
        );
        let me = self.me.clone();
        self.hub.register_service(
            "scene",
            "apply",
            "Apply states",
            "Apply entity states without saving a scene",
            json!({"entities": {"required": true}}),
            Arc::new(move |hub, call: ServiceCall| {
                let _ = &me;
                Box::pin(async move {
                    let ents = call.data.get("entities").and_then(Value::as_object).cloned().ok_or_else(|| anyhow!("entities required"))?;
                    if let Some(a) = &call.actor {
                        check_scene_calls(&hub, &ents, a)?;
                    }
                    apply_scene_states_by(&hub, &ents, call.context, call.actor).await;
                    Ok(Value::Null)
                })
            }),
        );
    }
}

/// The current states of `entity_ids` as scene entities.
pub fn snapshot(hub: &Hub, entity_ids: &[String]) -> Map<String, Value> {
    const KEPT: [&str; 10] = [
        "brightness",
        "color_temp_kelvin",
        "rgb_color",
        "percentage",
        "current_position",
        "temperature",
        "hvac_mode",
        "volume_level",
        "gradient",
        "gradient_mode",
    ];
    let mut entities = Map::new();
    for e in entity_ids {
        if let Some(s) = hub.states.get(e) {
            let mut v = Map::new();
            v.insert("state".into(), json!(s.state));
            for k in KEPT {
                if let Some(a) = s.attributes.get(k) {
                    v.insert(k.into(), a.clone());
                }
            }
            entities.insert(e.clone(), Value::Object(v));
        }
    }
    entities
}

/// One service call of a scene: `(domain, service, entity, data)`.
pub type SceneCall = (String, String, String, Map<String, Value>);

/// The service calls that bring `eid` to `desired` (a state string / bool, or
/// `{state, ...attributes}`), in order. Empty: nothing to do for it.
pub fn scene_entity_calls(hub: &Hub, eid: &str, desired: &Value) -> Vec<SceneCall> {
    let (state, mut data) = match desired {
        Value::Object(o) => {
            let mut d = o.clone();
            let st = d.remove("state").map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string()));
            (st, d)
        }
        Value::String(s) => (Some(s.clone()), Map::new()),
        Value::Bool(b) => (Some(if *b { "on" } else { "off" }.into()), Map::new()),
        other => (Some(other.to_string()), Map::new()),
    };
    let Some((domain, _)) = crate::core::split_entity_id(eid) else { return vec![] };
    let call = |service: &str, d: Map<String, Value>| (domain.to_owned(), service.to_owned(), eid.to_owned(), d);
    let st = state.unwrap_or_default();
    if domain == "media_player" && st == "playing" && data.get("media_content_id").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
        return media_scene_calls(eid, &data);
    }
    let svc: Option<(&str, Map<String, Value>)> = match (domain, st.as_str()) {
        ("cover", "open") if data.contains_key("current_position") => {
            let mut d = Map::new();
            d.insert("position".into(), data.remove("current_position").unwrap_or(json!(100)));
            Some(("set_cover_position", d))
        }
        ("cover", "open") => Some(("open_cover", Map::new())),
        ("cover", "closed") => Some(("close_cover", Map::new())),
        ("lock", "locked") => Some(("lock", Map::new())),
        ("lock", "unlocked") => Some(("unlock", Map::new())),
        ("climate", mode) => {
            let mut d = Map::new();
            d.insert("hvac_mode".into(), json!(mode));
            if let Some(t) = data.remove("temperature") {
                d.insert("temperature".into(), t);
                Some(("set_temperature", d))
            } else {
                Some(("set_hvac_mode", d))
            }
        }
        ("input_number" | "number", v) => Some(("set_value", Map::from_iter([("value".to_owned(), json!(v.parse::<f64>().unwrap_or(0.0)))]))),
        ("input_select" | "select", v) => Some(("select_option", Map::from_iter([("option".to_owned(), json!(v))]))),
        ("input_text", v) => Some(("set_value", Map::from_iter([("value".to_owned(), json!(v))]))),
        ("media_player", "playing") => Some(("media_play", data.clone())),
        ("media_player", "paused") => Some(("media_pause", Map::new())),
        ("light", "on") if gradient_capable(hub, eid) && data.get("gradient").and_then(Value::as_array).is_some_and(|g| g.len() >= 2) => {
            return gradient_scene_calls(hub, eid, data);
        }
        (_, "on") => {
            data.retain(|k, _| {
                matches!(k.as_str(), "brightness" | "color_temp_kelvin" | "rgb_color" | "percentage" | "brightness_pct" | "transition" | "effect")
            });
            Some(("turn_on", data))
        }
        (_, "off") => Some(("turn_off", Map::new())),
        _ => None,
    };
    svc.map(|(service, d)| vec![call(service, d)]).unwrap_or_default()
}

/// Every call a scene makes ([`scene_entity_calls`] per entity).
pub fn scene_calls(hub: &Hub, entities: &Map<String, Value>) -> Vec<SceneCall> {
    entities.iter().flat_map(|(eid, desired)| scene_entity_calls(hub, eid, desired)).collect()
}

/// Translate desired states into service calls (as the hub).
pub async fn apply_scene_states(hub: &Arc<Hub>, entities: &Map<String, Value>, ctx: Context) {
    apply_scene_states_by(hub, entities, ctx, None).await
}

/// [`apply_scene_states`] for a caller: every call is authorized as `actor`
/// (callers check the whole scene first with [`check_scene_calls`], so nothing applies
/// partly). Entities run concurrently, an entity's calls in order; failures are logged.
pub async fn apply_scene_states_by(hub: &Arc<Hub>, entities: &Map<String, Value>, ctx: Context, actor: Option<Arc<crate::auth::Actor>>) {
    let futs = entities.iter().map(|(eid, desired)| {
        let (hub, ctx, actor) = (hub.clone(), ctx.clone(), actor.clone());
        let calls = scene_entity_calls(&hub, eid, desired);
        async move {
            for (domain, service, eid, d) in calls {
                if let Err(e) = hub.call_service_by(actor.as_ref(), &domain, &service, Target::entities([eid.clone()]), d, ctx.clone()).await {
                    tracing::warn!("scene: {eid} → {domain}.{service}: {e:#}");
                }
            }
        }
    });
    futures::future::join_all(futs).await;
}

/// May `actor` apply every call of this scene? The first refusal / step-up need.
pub fn check_scene_calls(hub: &Hub, entities: &Map<String, Value>, actor: &crate::auth::Actor) -> Result<()> {
    for (domain, service, eid, d) in scene_calls(hub, entities) {
        actor.authorize(hub, &domain, &service, &Target::entities([eid]), &d)?;
    }
    Ok(())
}

/// Light that can show a gradient (Hue gradient strips: `gradient_points_capable` ≥ 2
/// and the `hue.set_gradient` service). Other lights ignore a scene's `gradient`.
pub(super) fn gradient_capable(hub: &Hub, eid: &str) -> bool {
    hub.services.has("hue", "set_gradient")
        && hub.states.get(eid).and_then(|s| s.attributes.get("gradient_points_capable").and_then(Value::as_u64)).is_some_and(|n| n >= 2)
}

/// A scene's gradient light: `light.turn_on` (brightness, transition; no single
/// colour, which the gradient replaces), then `hue.set_gradient` with its colours
/// (trimmed to what the light can show) and mode.
pub(super) fn gradient_scene_calls(hub: &Hub, eid: &str, mut data: Map<String, Value>) -> Vec<SceneCall> {
    let mut colors = data.remove("gradient").and_then(|g| g.as_array().cloned()).unwrap_or_default();
    let cap = hub.states.get(eid).and_then(|s| s.attributes.get("gradient_points_capable").and_then(Value::as_u64)).unwrap_or(0) as usize;
    colors.truncate(cap.max(2));
    let mode = data.remove("gradient_mode").filter(Value::is_string);
    data.retain(|k, _| matches!(k.as_str(), "brightness" | "brightness_pct" | "transition"));
    let mut d = Map::from_iter([("colors".to_owned(), Value::Array(colors))]);
    if let Some(m) = mode {
        d.insert("mode".into(), m);
    }
    vec![("light".into(), "turn_on".into(), eid.to_owned(), data), ("hue".into(), "set_gradient".into(), eid.to_owned(), d)]
}

/// A scene's playing media player with `media_content_id`: source (e.g. the
/// Spotify Connect speaker), then volume, then play_media; so a mood scene
/// starts its music on the right speaker at a low volume.
pub(super) fn media_scene_calls(eid: &str, data: &Map<String, Value>) -> Vec<SceneCall> {
    let one = |k: &str, v: &Value| Map::from_iter([(k.to_owned(), v.clone())]);
    let mut steps: Vec<(&str, Map<String, Value>)> = vec![];
    if let Some(src) = data.get("source").filter(|v| v.is_string()) {
        steps.push(("select_source", one("source", src)));
    }
    if let Some(v) = data.get("volume_level").filter(|v| v.is_number()) {
        steps.push(("volume_set", one("volume_level", v)));
    }
    let mut play = one("media_content_id", &data["media_content_id"]);
    play.insert("media_content_type".into(), data.get("media_content_type").cloned().unwrap_or_else(|| json!("music")));
    steps.push(("play_media", play));
    steps.into_iter().map(|(service, d)| ("media_player".to_owned(), service.to_owned(), eid.to_owned(), d)).collect()
}
