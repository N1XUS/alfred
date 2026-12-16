//! Mapping between bridge data and entities: light state / attributes,
//! command bodies, effects, scenes and the entity owner (services).

use super::*;

/// Supported color modes of a Hue light (from capabilities, else type).
pub fn color_modes(light: &Value) -> Vec<&'static str> {
    let ctl = &light["capabilities"]["control"];
    let (has_ct, has_color) = if ctl.is_object() {
        (ctl.get("ct").is_some(), ctl.get("colorgamut").is_some() || ctl.get("colorgamuttype").is_some())
    } else {
        let t = light["type"].as_str().unwrap_or("").to_lowercase();
        (t.contains("extended") || t.contains("temperature"), t.contains("color light") && !t.contains("temperature"))
    };
    let st = &light["state"];
    let dimmable = st.get("bri").is_some();
    let mut m = vec![];
    if has_color {
        m.push("xy");
    }
    if has_ct {
        m.push("color_temp");
    }
    if m.is_empty() {
        m.push(if dimmable { "brightness" } else { "onoff" });
    }
    m
}

/// (state, attributes) for a light object from `GET /lights` (+ optional v2 data).
pub fn light_state(light: &Value, v2: Option<&V2Light>) -> (String, Attributes) {
    let st = &light["state"];
    let mut a = Attributes::new();
    a.insert("friendly_name".into(), json!(light["name"].as_str().unwrap_or("Hue light")));
    let modes = color_modes(light);
    a.insert("supported_color_modes".into(), json!(modes));
    if let Some(ct) = light["capabilities"]["control"]["ct"].as_object() {
        if let (Some(min), Some(max)) = (ct.get("min").and_then(Value::as_f64), ct.get("max").and_then(Value::as_f64)) {
            if min > 0.0 && max > 0.0 {
                a.insert("min_color_temp_kelvin".into(), json!(mired_to_kelvin(max).round() as i64));
                a.insert("max_color_temp_kelvin".into(), json!(mired_to_kelvin(min).round() as i64));
            }
        }
    }
    // Capabilities: v1 `alert` works on every light; transitions on anything dimmable.
    let mut features = lf::FLASH;
    if modes != ["onoff"] {
        features |= lf::TRANSITION;
    }
    let mut effects: Vec<String> = vec![];
    if modes.contains(&"xy") {
        effects.push("colorloop".into());
    }
    if let Some(v) = v2 {
        for e in v.effects.iter().chain(&v.timed_effects) {
            if !effects.contains(e) {
                effects.push(e.clone());
            }
        }
        gradient_attrs(&mut a, v);
        if let Some(s) = v.dynamics_speed {
            a.insert("dynamics_speed".into(), json!(s));
        }
    }
    if !effects.is_empty() {
        features |= lf::EFFECT;
        let current = if st["effect"].as_str() == Some("colorloop") && effects.iter().any(|e| e == "colorloop") {
            "colorloop".to_owned()
        } else {
            v2.and_then(|v| v.effect.clone()).filter(|e| effects.contains(e)).unwrap_or_else(|| "none".into())
        };
        effects.insert(0, "none".into());
        a.insert("effect_list".into(), json!(effects));
        a.insert("effect".into(), json!(current));
    }
    a.insert("supported_features".into(), json!(features));

    let on = st["on"].as_bool().unwrap_or(false);
    if on {
        if let Some(b) = st["bri"].as_f64() {
            a.insert("brightness".into(), json!((b * 255.0 / 254.0).round().clamp(0.0, 255.0) as i64));
        }
    }
    match st["colormode"].as_str() {
        Some("ct") => {
            if let Some(ct) = st["ct"].as_f64().filter(|c| *c > 0.0) {
                a.insert("color_temp_kelvin".into(), json!(mired_to_kelvin(ct).round() as i64));
            }
            a.insert("color_mode".into(), json!("color_temp"));
        }
        Some("xy" | "hs") => {
            if let Some(xy) = st["xy"].as_array().filter(|x| x.len() == 2) {
                let (x, y) = (xy[0].as_f64().unwrap_or(0.0), xy[1].as_f64().unwrap_or(0.0));
                a.insert("xy_color".into(), json!([x, y]));
                a.insert("rgb_color".into(), json!(xy_to_rgb(x, y)));
            }
            a.insert("color_mode".into(), json!("xy"));
        }
        _ => {
            a.insert("color_mode".into(), json!(modes[0]));
        }
    }
    let reachable = st["reachable"].as_bool().unwrap_or(true);
    let s = if !reachable {
        STATE_UNAVAILABLE
    } else if on {
        "on"
    } else {
        "off"
    };
    (s.into(), a)
}

/// Body for `PUT /lights/<id>/state` (effects are light specific, see [`effect_plan`]).
/// `current` is the light's brightness (0-255) for `brightness_step*`.
pub fn command_body(service: &str, data: &Map<String, Value>, current: Option<u8>) -> Result<Value> {
    let num = |k: &str| data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
    let mut b = Map::new();
    match service {
        "turn_off" => {
            b.insert("on".into(), json!(false));
        }
        "turn_on" => {
            let c = LightCmd::parse(service, data, current)?;
            if !c.on {
                b.insert("on".into(), json!(false));
            } else {
                b.insert("on".into(), json!(true));
                if let Some(l) = c.level {
                    b.insert("bri".into(), json!((l * 254.0).round().clamp(1.0, 254.0) as i64));
                }
                if let Some(k) = c.kelvin {
                    b.insert("ct".into(), json!(kelvin_to_mired(f64::from(k)).round().clamp(153.0, 500.0) as i64));
                }
                if let Some(rgb) = c.rgb {
                    let (x, y) = c.xy.unwrap_or_else(|| rgb_to_xy(rgb.map(i64::from)));
                    b.insert("xy".into(), json!([x, y]));
                }
            }
        }
        s => bail!("light.{s} not supported by Hue"),
    }
    if let Some(t) = num("transition") {
        b.insert("transitiontime".into(), json!((t * 10.0).round().max(0.0) as i64));
    }
    match data.get("flash") {
        None | Some(Value::Null) => {}
        Some(f) => {
            let alert = match f.as_str() {
                Some("short") => "select",
                Some("long") => "lselect",
                _ => bail!("flash must be 'short' or 'long'"),
            };
            b.insert("alert".into(), json!(alert));
        }
    }
    Ok(Value::Object(b))
}

/// How to apply `effect` to a light: (v1 `effect` value, v2 light body).
/// `effect_list` is the light's list (incl. "none"); `current` its active effect.
pub fn effect_plan(effect: &str, effect_list: &[String], v2: Option<&V2Light>, current: &str) -> Result<(Option<&'static str>, Option<Value>)> {
    if effect_list.is_empty() {
        bail!("this light does not support effects");
    }
    if !effect_list.iter().any(|e| e == effect) {
        bail!("unknown effect '{effect}'; valid effects: {}", effect_list.join(", "));
    }
    let has_colorloop = effect_list.iter().any(|e| e == "colorloop");
    Ok(match effect {
        "colorloop" => (Some("colorloop"), v2.and_then(V2Light::clear_body)),
        "none" => (has_colorloop.then_some("none"), v2.and_then(V2Light::clear_body)),
        e => {
            let v = v2.ok_or_else(|| anyhow!("effect '{e}' needs the Hue API v2, which is not available"))?;
            let body = if v.is_timed(e) { json!({"timed_effects": {"effect": e}}) } else { json!({"effects": {"effect": e}}) };
            ((current == "colorloop").then_some("none"), Some(body))
        }
    })
}

/// Optimistic (state, attributes) after a successful v1 command.
pub(super) fn optimistic(mut a: Attributes, body: &Value, effect: Option<&str>) -> (&'static str, Attributes) {
    let on = body["on"].as_bool().unwrap_or(true);
    if let Some(b) = body["bri"].as_f64() {
        a.insert("brightness".into(), json!((b * 255.0 / 254.0).round() as i64));
    }
    if let Some(ct) = body["ct"].as_f64().filter(|c| *c > 0.0) {
        a.insert("color_temp_kelvin".into(), json!(mired_to_kelvin(ct).round() as i64));
        a.insert("color_mode".into(), json!("color_temp"));
        a.remove("xy_color");
        a.remove("rgb_color");
    }
    if let Some(xy) = body["xy"].as_array().filter(|x| x.len() == 2) {
        let (x, y) = (xy[0].as_f64().unwrap_or(0.0), xy[1].as_f64().unwrap_or(0.0));
        a.insert("xy_color".into(), json!([x, y]));
        a.insert("rgb_color".into(), json!(xy_to_rgb(x, y)));
        a.insert("color_mode".into(), json!("xy"));
        a.remove("color_temp_kelvin");
    }
    if let Some(e) = effect {
        a.insert("effect".into(), json!(e));
    }
    if !on {
        a.remove("brightness");
    }
    (if on { "on" } else { "off" }, a)
}

/// A v1 group scene.
#[derive(Debug, Clone, PartialEq)]
pub struct HueScene {
    pub id: String,
    pub name: String,
    pub group_id: String,
    pub group_name: String,
    /// "room" | "zone" | "entertainment" | "light_group"
    pub group_type: &'static str,
    /// v1 light ids
    pub lights: Vec<String>,
}

/// Group scenes from `GET /groups` + `GET /scenes` (recycle/light scenes skipped), sorted by name.
pub fn parse_scenes(groups: &Value, scenes: &Value) -> Vec<HueScene> {
    let ids = |v: &Value| -> Vec<String> { v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect() };
    let mut out = vec![];
    for (sid, s) in scenes.as_object().into_iter().flatten() {
        if s["type"].as_str() != Some("GroupScene") || s["recycle"].as_bool() == Some(true) || !safe_id(sid) {
            continue;
        }
        let Some(gid) = s["group"].as_str().filter(|g| safe_id(g)) else { continue };
        let g = &groups[gid];
        let group_type = match g["type"].as_str() {
            Some("Room") => "room",
            Some("Zone") => "zone",
            Some("Entertainment") => "entertainment",
            Some("LightGroup") => "light_group",
            _ => continue,
        };
        let group_name = g["name"].as_str().unwrap_or(gid).to_owned();
        let mut lights = ids(&s["lights"]);
        if lights.is_empty() {
            lights = ids(&g["lights"]);
        }
        out.push(HueScene { id: sid.clone(), name: s["name"].as_str().unwrap_or(sid).to_owned(), group_id: gid.to_owned(), group_name, group_type, lights });
    }
    out.sort_by(|a, b| (&a.group_name, &a.name, &a.id).cmp(&(&b.group_name, &b.name, &b.id)));
    out
}

pub(super) struct HueOwner(pub(super) Arc<Bridge>);

impl HueOwner {
    async fn light_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let effect = match call.data.get("effect") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if call.service == "turn_on" => Some(s.as_str()),
            Some(Value::String(_)) => None,
            Some(_) => bail!("effect must be a string"),
        };
        for id in &call.entity_ids {
            let Some(lid) = self.0.lights.lock().get(id).cloned() else { continue };
            let attrs = hub.states.get(id).map(|s| s.attributes).unwrap_or_default();
            let v2l = self.0.v2_light(&lid);
            let on = hub.states.get(id).is_some_and(|s| s.state == "on");
            let cur = attrs.get("brightness").and_then(Value::as_f64).filter(|_| on).map(|b| b.round().clamp(0.0, 255.0) as u8);
            let mut body = command_body(&call.service, &call.data, cur)?;
            let mut v2_body = None;
            if let Some(e) = effect {
                let list: Vec<String> =
                    attrs.get("effect_list").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
                let current = attrs.get("effect").and_then(Value::as_str).unwrap_or("none");
                let (v1e, v2b) = effect_plan(e, &list, v2l.as_ref(), current).map_err(|err| anyhow!("{id}: {err}"))?;
                if let Some(x) = v1e {
                    body["effect"] = json!(x);
                }
                v2_body = v2b;
            }
            self.0.put_v1(&format!("lights/{lid}/state"), &body).await?;
            if let (Some(b), Some(v)) = (v2_body, v2l.as_ref()) {
                self.0.put_v2(&v.id, &b).await?;
                // Keep the cache in line so the next v1 poll doesn't revert the effect.
                if let Some(Some(c)) = self.0.v2.lock().as_mut().map(|m| m.get_mut(&lid)) {
                    c.effect = effect.filter(|e| *e != "none" && *e != "colorloop").map(str::to_owned);
                }
            }
            // Optimistic update; the next poll corrects it.
            if hub.states.get(id).is_some() {
                let (st, a) = optimistic(attrs, &body, effect);
                hub.set_state(id, st, a, call.context.clone());
            }
        }
        Ok(Value::Null)
    }

    async fn scene_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        if call.service != "turn_on" {
            bail!("scene.{} not supported by Hue", call.service);
        }
        let transition = call.data.get("transition").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        for id in &call.entity_ids {
            let Some(sc) = self.0.scenes.lock().get(id).cloned() else { continue };
            let mut body = json!({"scene": sc.id});
            if let Some(t) = transition {
                body["transitiontime"] = json!((t * 10.0).round().max(0.0) as i64);
            }
            self.0.put_v1(&format!("groups/{}/action", sc.group_id), &body).await?;
            let attrs = hub.states.get(id).map(|s| s.attributes).unwrap_or_default();
            hub.set_state(id, &chrono::Utc::now().to_rfc3339(), attrs, call.context.clone());
        }
        Ok(Value::Null)
    }

    async fn gradient_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let colors = call.data.get("colors");
        let mode = match call.data.get("mode") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.is_empty() => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => bail!("mode must be a string"),
        };
        for id in &call.entity_ids {
            let Some(lid) = self.0.lights.lock().get(id).cloned() else { bail!("{id} is not a Hue light") };
            if self.0.v2.lock().is_none() {
                bail!("gradients need the Hue API v2, which is not available on this bridge");
            }
            let v = self.0.v2_light(&lid).ok_or_else(|| anyhow!("{id}: light not found in Hue API v2"))?;
            if v.gradient_points.is_none() {
                bail!("{id} is not gradient capable");
            }
            let body = gradient_body(colors, mode, &v)?;
            self.0.put_v2(&v.id, &body).await?;
            // Optimistic: the eventstream / next v2 refresh confirms it.
            self.0.apply_v2_update(&hub, &v.id, &body);
        }
        Ok(Value::Null)
    }
}

#[async_trait]
impl EntityOwner for HueOwner {
    fn owner_name(&self) -> String {
        format!("hue:{}", self.0.base)
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        match call.domain.as_str() {
            "scene" => self.scene_service(hub, call).await,
            "hue" if call.service == "set_gradient" => self.gradient_service(hub, call).await,
            _ => self.light_service(hub, call).await,
        }
    }
}

/// `hue.set_gradient`: dispatch to the owning bridge of each entity.
pub(super) async fn set_gradient(hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
    if call.entity_ids.is_empty() {
        bail!("entity_id is required");
    }
    for id in &call.entity_ids {
        let owner = hub.services.owner(id).filter(|o| o.owner_name().starts_with("hue:")).ok_or_else(|| anyhow!("{id} is not a Hue light"))?;
        let c = ServiceCall {
            domain: "hue".into(),
            service: "set_gradient".into(),
            entity_ids: vec![id.clone()],
            data: call.data.clone(),
            context: call.context.clone(),
            actor: None,
        };
        owner.handle_service(hub.clone(), c).await?;
    }
    Ok(Value::Null)
}
