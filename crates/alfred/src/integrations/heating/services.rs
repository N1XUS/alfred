//! `heating.*` services: the AI/MCP tool surface. Configuration happens here
//! (admin-only, see [`ADMIN_ONLY`]); the UI only reads status and calls the
//! quick actions (boost, set_mode).

use super::config::*;
use super::learn::Learned;
use super::model::House;
use super::runtime::{zone_entity, Mode, Runtime, K_SCHEDULE};
use super::said::Said;
use super::sim::{self, SimOptions};
use crate::core::climate_schedule::Schedule;
use crate::core::{Hub, ServiceCall};
use crate::i18n::Msg;
use crate::integrations::SetupCtx;
use anyhow::{anyhow, bail, Result};
use chrono::{Duration, Utc};
use serde_json::{json, Map, Value};
use std::future::Future;
use std::sync::Arc;

/// Services that change the heating configuration: admin-only via REST/WS and the AI.
pub const ADMIN_ONLY: &[&str] = &[
    "set_topology",
    "apply_template",
    "add_zone",
    "update_zone",
    "remove_zone",
    "add_source",
    "add_circuit",
    "set_dhw",
    "remove_dhw",
    "set_buffer",
    "map_entities",
    "match_rooms",
    "set_comfort",
    "set_tariff",
    "set_settings",
    "calibrate_felt",
    "reset_learning",
    "set_automation_enabled",
];

fn reg<F, Fut>(ctx: &mut SetupCtx, rt: &Arc<Runtime>, service: &str, name: &str, desc: &str, fields: Value, f: F)
where
    F: Fn(Arc<Runtime>, ServiceCall) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value>> + Send + 'static,
{
    let rt = rt.clone();
    let f = Arc::new(f);
    let access = if ADMIN_ONLY.contains(&service) { crate::core::Access::Admin } else { crate::core::Access::Home };
    ctx.add_service_access(
        access,
        super::DOMAIN,
        service,
        name,
        desc,
        fields,
        Arc::new(move |_hub: Arc<Hub>, call: ServiceCall| {
            let rt = rt.clone();
            let f = f.clone();
            Box::pin(async move { f(rt, call).await })
        }),
    );
}

fn s(call: &ServiceCall, k: &str) -> Option<String> {
    call.data.get(k).and_then(|v| v.as_str().map(str::to_owned).or_else(|| v.as_f64().map(|n| n.to_string())))
}

fn f(call: &ServiceCall, k: &str) -> Option<f64> {
    call.data.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
}

/// Merge a JSON object patch into a serde value (shallow per object level, recursive for objects).
pub fn merge(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            for (k, v) in p {
                match b.get_mut(k) {
                    Some(bv) if bv.is_object() && v.is_object() => merge(bv, v),
                    _ => {
                        b.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (b, p) => *b = p.clone(),
    }
}

fn zone_id(rt: &Runtime, call: &ServiceCall) -> Result<String> {
    let cfg = rt.config();
    let raw = s(call, "zone")
        .or_else(|| s(call, "zone_id"))
        .or_else(|| call.entity_ids.iter().find_map(|e| cfg.zones.iter().find(|z| zone_entity(&z.id) == *e).map(|z| z.id.clone())));
    let raw = raw.ok_or_else(|| anyhow!("zone required (one of: {})", cfg.zones.iter().map(|z| z.id.as_str()).collect::<Vec<_>>().join(", ")))?;
    cfg.zones
        .iter()
        .find(|z| z.id == raw || z.name.eq_ignore_ascii_case(&raw) || zone_entity(&z.id) == raw || z.area_id.as_deref() == Some(&raw))
        .map(|z| z.id.clone())
        .ok_or_else(|| anyhow!("unknown zone '{raw}' (one of: {})", cfg.zones.iter().map(|z| z.id.as_str()).collect::<Vec<_>>().join(", ")))
}

async fn apply(rt: &Arc<Runtime>, c: HouseConfig) -> Result<Value> {
    let old: Vec<String> = rt.config().zones.iter().map(|z| z.id.clone()).collect();
    rt.set_config(c)?;
    super::sync_entities(rt);
    let cfg = rt.config();
    for z in old.iter().filter(|z| cfg.zone(z).is_none()) {
        rt.hub.set_state(&zone_entity(z), "unavailable", Default::default(), Default::default());
    }
    rt.tick(Utc::now()).await;
    Ok(describe(rt))
}

/// Structured description + short text (`heating.describe_house`).
pub fn describe(rt: &Runtime) -> Value {
    let cfg = rt.config();
    let learned = rt.learned.lock().clone();
    json!({
        "configured": cfg.is_configured(),
        "text": text_summary(&cfg, &learned),
        "config": cfg,
        "learned": learned_summary(&cfg, &learned),
        "topology_templates": TOPOLOGY_TEMPLATES,
        "schedule_templates": SCHEDULE_TEMPLATES,
        "emitter_types": TYPES,
    })
}

pub fn text_summary(cfg: &HouseConfig, learned: &Learned) -> String {
    if !cfg.is_configured() {
        return "Heating is not configured. Pick a topology template (heating.apply_template) or describe the house with heating.set_topology.".into();
    }
    let mut out = vec![];
    for s in &cfg.sources {
        out.push(format!(
            "Source {} ({:?}, {:?} control, {} kW{}).",
            s.name,
            s.kind,
            s.control,
            s.power_kw,
            if s.n_stages() > 1 { format!(", {} stages", s.n_stages()) } else { String::new() }
        ));
    }
    for c in &cfg.circuits {
        out.push(format!("Circuit {} ({:?}) from {} serves {}.", c.name, c.kind, c.source, c.zones.join(", ")));
    }
    for z in &cfg.zones {
        let em: Vec<String> = z.emitters.iter().map(|e| format!("{} ({:?})", if e.name.is_empty() { &e.id } else { &e.name }, e.kind)).collect();
        let lz = learned.zone(&z.id);
        out.push(format!(
            "Zone {}{}: ideal {}° (band −{}/+{}), eco {}°, {} sensor(s), emitters: {}{}.",
            z.name,
            z.parent.as_ref().map(|p| format!(" (part of {p})")).unwrap_or_default(),
            z.ideal,
            z.band_below,
            z.band_above,
            z.eco,
            z.sensors.len(),
            if em.is_empty() { "none".into() } else { em.join(", ") },
            lz.map(|l| format!("; learned loss confidence {:.0}%", l.loss_confidence * 100.0)).unwrap_or_default()
        ));
    }
    for d in &cfg.dhw {
        let heat = match (&d.element, &d.source) {
            (Some(e), _) => {
                format!("own {} kW element on {}{}", e.power_kw, e.entity_id, if d.temp_sensor.is_none() { ", no sensor (temperature estimated)" } else { "" })
            }
            (None, Some(s)) => format!("coil from {s}{}", if d.priority { " with priority" } else { "" }),
            _ => "no heat source".into(),
        };
        let ready = if d.ready_by.is_empty() { "learned usage peaks".to_string() } else { d.ready_by.join(", ") };
        out.push(format!(
            "Hot water {} ({} L, {heat}): target {}°, top-up below {}°, ready by {ready}, legionella {} {} at {}°.",
            d.name, d.volume_l, d.target_c, d.min_c, d.legionella.day, d.legionella.time, d.legionella.temp_c
        ));
    }
    if let Some(b) = &cfg.buffer {
        let circuits: Vec<&str> = cfg.circuits.iter().filter(|c| b.draws(c)).map(|c| c.name.as_str()).collect();
        out.push(format!(
            "{} ({} L, {}–{}°) charged by {} feeds {}{}.",
            b.name,
            b.volume_l,
            b.min_useful_c,
            b.max_c,
            b.source,
            circuits.join(", "),
            if b.mixing.is_some() { " through a mixing valve" } else { "" }
        ));
    }
    out.push(format!("Tariff: {:?} {} {}.", cfg.tariff.kind, cfg.tariff.price, cfg.tariff.unit));
    out.join("\n")
}

fn learned_summary(cfg: &HouseConfig, learned: &Learned) -> Value {
    let h = House::from_config(cfg, learned);
    json!({
        "zones": h.zones.iter().map(|z| {
            let l = learned.zone(&z.id);
            json!({"id": z.id, "loss_per_h": z.loss, "door_loss": z.door_loss, "confidence": l.map(|l| l.loss_confidence).unwrap_or(0.0), "samples": l.map(|l| l.samples).unwrap_or(0)})
        }).collect::<Vec<_>>(),
        "emitters": h.emitters.iter().map(|e| {
            let l = learned.emitter(&h.zones[e.zone].id, &e.id);
            json!({"id": e.id, "zone": h.zones[e.zone].id, "gain": e.gain, "tau_up_min": e.tau_up_h * 60.0, "tau_down_min": e.tau_down_h * 60.0, "power_kw": e.power_kw, "power": if l.is_some_and(|l| l.power_samples > 0) { "measured" } else { "estimated" }, "confidence": l.map(|l| l.confidence).unwrap_or(0.0)})
        }).collect::<Vec<_>>(),
        "sensors": learned.sensors,
    })
}

/// Entity candidates per role (`heating.suggest_mapping`).
pub fn suggest_mapping(hub: &Hub, area: Option<&str>) -> Value {
    let mut out: Map<String, Value> = Map::new();
    let mut push = |k: &str, v: Value| {
        out.entry(k.to_owned()).or_insert_with(|| json!([])).as_array_mut().expect("array").push(v);
    };
    for st in hub.states.all() {
        let id = st.entity_id.clone();
        if id.starts_with("climate.heating_") {
            continue;
        }
        let reg = hub.registry.entity(&id);
        let area_id = reg
            .as_ref()
            .and_then(|r| r.area_id.clone())
            .or_else(|| reg.as_ref().and_then(|r| r.device_id.clone()).and_then(|d| hub.registry.device(&d)).and_then(|d| d.area_id));
        if let Some(a) = area {
            if area_id.as_deref() != Some(a) {
                continue;
            }
        }
        let name = st.attributes.get("friendly_name").and_then(Value::as_str).unwrap_or_else(|| id.split_once('.').map(|x| x.1).unwrap_or(&id)).to_owned();
        let lname = format!("{} {}", name.to_lowercase(), id.split_once('.').map(|x| x.1).unwrap_or(&id));
        let dc = st.attributes.get("device_class").and_then(Value::as_str).unwrap_or("");
        let item = json!({"entity_id": id, "name": name, "area_id": area_id});
        let domain = st.domain().to_owned();
        match domain.as_str() {
            "climate" => {
                // Device model too: TRVs are often named after the room (e.g. Tapo KE100 "Bedroom").
                let model = reg
                    .as_ref()
                    .and_then(|r| r.device_id.clone())
                    .and_then(|d| hub.registry.device(&d))
                    .and_then(|d| d.model)
                    .unwrap_or_default()
                    .to_lowercase();
                let trv_model = ["ke100", "trv", "radiator", "thermostatic"].iter().any(|k| model.contains(k));
                let kind = if lname.contains("floor") || lname.contains("mat") {
                    "floor_thermostat"
                } else if trv_model
                    || lname.contains("trv")
                    || lname.contains("valve")
                    || lname.contains("radiator")
                    || st.attributes.contains_key("pi_heating_demand")
                    || st.attributes.contains_key("valve_position")
                {
                    "trv"
                } else if lname.contains("boiler") {
                    "boiler"
                } else {
                    "thermostat"
                };
                push(kind, item);
            }
            "switch" | "input_boolean" if lname.contains("mix") && (lname.contains("open") || lname.contains("close")) => push("mixing_valve_relay", item),
            "switch" | "input_boolean" if is_dhw(&lname) => push("dhw_switch", item),
            "switch" | "input_boolean" if lname.contains("buffer") || lname.contains("charge_pump") || lname.contains("diverter") => {
                push("buffer_charge", item)
            }
            "switch" | "input_boolean" => {
                if lname.contains("boiler")
                    || lname.contains("stage")
                    || lname.contains("burner")
                    || lname.contains("heating_active")
                    || lname.contains("heatingactivated")
                {
                    push("boiler_relay", item);
                } else if lname.contains("floor")
                    || lname.contains("mat")
                    || lname.contains("valve")
                    || lname.contains("pump")
                    || lname.contains("heater")
                    || lname.contains("ir")
                {
                    push("heating_relay", item);
                }
            }
            "number" if is_dhw(&lname) => push("dhw_setpoint", item),
            "number" if lname.contains("mix") => push("mixing_valve", item),
            "number" => {
                if lname.contains("external_measured_room_sensor") || lname.contains("external_temperature") || lname.contains("temperature_calibration") {
                    push("external_sensor_input", item);
                } else if lname.contains("flow") || lname.contains("selflowtemp") || lname.contains("boiler") {
                    push("flow_temperature", item);
                }
            }
            "sensor" => {
                if dc == "temperature" || lname.contains("temperature") {
                    if is_dhw(&lname) {
                        push("dhw_temperature", item);
                    } else if lname.contains("buffer") || lname.contains("puffer") || lname.contains("thermal_store") || lname.contains("accumulator") {
                        push("buffer_sensor", item);
                    } else if lname.contains("flow") && (lname.contains("mix") || lname.contains("floor") || lname.contains("ufh") || lname.contains("hc")) {
                        push("mixing_flow_sensor", item);
                    } else if lname.contains("outside") || lname.contains("outdoor") {
                        push("outdoor_sensor", item);
                    } else if lname.contains("floor") {
                        push("floor_sensor", item);
                    } else if !lname.contains("flow") && !lname.contains("boiler") {
                        push("temperature_sensor", item);
                    }
                } else if dc == "humidity" {
                    push("humidity_sensor", item);
                } else if dc == "power" {
                    push("power_sensor", item);
                } else if st.attributes.contains_key("raw_today")
                    || lname.contains("price")
                    || lname.contains("nordpool")
                    || lname.contains("tibber")
                    || lname.contains("tariff")
                {
                    push("price_sensor", item);
                } else if lname.contains("modulation") {
                    push("modulation_sensor", item);
                }
            }
            "binary_sensor" => match dc {
                "window" => push("window", item),
                "door" | "garage_door" => push("door", item),
                "opening" => {
                    if lname.contains("door") {
                        push("door", item)
                    } else {
                        push("window", item)
                    }
                }
                "occupancy" | "presence" => push("presence", item),
                _ => {
                    if lname.contains("burner") || lname.contains("heating") {
                        push("burner_state", item)
                    }
                }
            },
            "person" | "device_tracker" => push("presence", item),
            "weather" => push("outdoor_sensor", item),
            "select" | "input_select" if lname.contains("tariff") || lname.contains("rate") => push("tariff_select", item),
            _ => {}
        }
    }
    json!({ "area_id": area, "candidates": out, "hint": "Assign sensors with a role (air_head, air_low, near_radiator, floor_surface, ceiling), TRVs as emitters kind=trv, relays as boiler/circuit actuators. Hot water: dhw_switch (a coil charge switch, or the relay / smart plug of an electric water heater → element.entity_id), dhw_setpoint (EMS-ESP number.boiler_dhw_settemp → control setpoint), dhw_temperature. Buffer: buffer_sensor (top / bottom), buffer_charge, mixing_valve, mixing_flow_sensor. Ask the user when unsure." })
}

/// Hot-water entity names (EMS-ESP `dhw_*`, OpenTherm, electric water heaters).
fn is_dhw(lname: &str) -> bool {
    ["dhw", "hot_water", "hot water", "water_heater", "water heater", "waterheater", "tapwater", "wwseltemp", "cylinder"].iter().any(|k| lname.contains(k))
}

/// Run a simulation of the current (or reference) house.
pub fn simulate(rt: &Runtime, call: &ServiceCall) -> Result<Value> {
    let days = f(call, "days").unwrap_or(7.0).clamp(1.0, 7.0);
    let which = s(call, "house").unwrap_or_else(|| if rt.config().is_configured() { "current".into() } else { "reference".into() });
    let tz = rt.tz();
    let (cfg, truth, learn) = match which.as_str() {
        "reference" => (sim::reference_house(), sim::reference_truth(), true),
        _ => {
            let c = rt.config();
            if !c.is_configured() {
                bail!("heating is not configured; use house=reference for the demo house");
            }
            // Truth = current learned model (what the planner believes), no further learning.
            (c.clone(), c, false)
        }
    };
    let mut o = SimOptions::week(tz);
    o.days = days;
    o.learn = learn;
    if which != "reference" {
        o.learned = rt.learned.lock().clone();
    }
    let r = sim::run_closed_loop(&cfg, &truth, &o);
    let mut v = serde_json::to_value(&r)?;
    if let Some(m) = v.as_object_mut() {
        m.insert("summary".into(), sim::summary(&r));
        m.insert("text".into(), json!(sim_text(&r)));
    }
    Ok(v)
}

pub fn sim_text(r: &sim::SimReport) -> String {
    let saving = if r.baseline_cost > 0.0 { (1.0 - r.cost / r.baseline_cost) * 100.0 } else { 0.0 };
    format!(
        "Simulated {:.0} day(s): planner {:.2} vs simple thermostats {:.2} ({saving:.0}% cheaper), {:.0} vs {:.0} kWh, comfort violations {:.0} vs {:.0} min.",
        r.days, r.cost, r.baseline_cost, r.energy_kwh, r.baseline_energy_kwh, r.violation_min, r.baseline_violation_min
    )
}

/// Explain the current plan (`heating.explain_plan`).
pub async fn explain(rt: &Runtime, hours: f64) -> Value {
    let need = rt.live.lock().plan.is_none();
    if need {
        rt.live.lock().need_replan = true;
        rt.tick(Utc::now()).await;
    }
    let l = rt.live.lock();
    let Some(p) = &l.plan else {
        return json!({"text": "No plan yet: heating is not configured or has no sensor data.", "decisions": []});
    };
    let end = chrono::DateTime::parse_from_rfc3339(p.times.first().map(String::as_str).unwrap_or(""))
        .map(|t| t.with_timezone(&Utc) + Duration::minutes((hours * 60.0) as i64))
        .ok();
    let decisions: Vec<&super::planner::Decision> = p
        .decisions
        .iter()
        .filter(|d| end.is_none_or(|e| chrono::DateTime::parse_from_rfc3339(&d.from).map(|f| f.with_timezone(&Utc) < e).unwrap_or(true)))
        .collect();
    let mut text = vec![p.headline.clone()];
    text.extend(decisions.iter().map(|d| format!("{}–{}: {} — {}", short(&d.from), short(&d.to), d.subject, d.text)));
    text.push(format!("Planned cost {:.2} vs {:.2} with simple thermostats.", p.cost, p.baseline_cost));
    json!({
        "text": text.join("\n"),
        "headline": p.headline,
        "decisions": decisions,
        "cost": p.cost, "baseline_cost": p.baseline_cost, "energy_kwh": p.energy_kwh, "baseline_energy_kwh": p.baseline_energy_kwh,
        "times": p.times, "price": p.price, "heat_kw": p.heat_kw, "zones": p.zones, "circuits": p.circuits, "emitters": p.emitters, "sources": p.sources,
    })
}

fn short(iso: &str) -> String {
    iso.get(11..16).unwrap_or(iso).to_owned()
}

pub fn register(ctx: &mut SetupCtx, rt: &Arc<Runtime>) {
    let zone_f = json!({"description": "Zone id, name, area id or climate.heating_<zone> entity", "example": "living_room"});

    // ---------------- read ----------------
    reg(ctx, rt, "status", "Heating status",
        "What's heating right now and what it costs: per zone felt (operative) temperature, band, state (heating/idle/window/away/off), reason, next change, power, today's kWh and cost; sources (stages, modulation, flow, starts today), total power, today's cost vs simple thermostats, tariff, mode; hot-water cylinders (temperature or estimate, state charging/ready/idle/off, next charge, ready by, mode) and the buffer tank (charge %, kWh, mixing flow). Returns JSON.",
        json!({}), |rt, _| async move { Ok(rt.status()) });
    reg(ctx, rt, "describe_house", "Describe heating setup",
        "Full heating configuration (sources → circuits → zones → emitters, sensors with roles, tariff, settings), learned parameters with confidence, available topology templates, schedule templates and emitter types, plus a short text summary. Call this first before changing anything.",
        json!({}), |rt, _| async move { Ok(describe(&rt)) });
    reg(ctx, rt, "explain_plan", "Explain heating plan",
        "The planner's next hours with why-texts (e.g. 'Underfloor on 23:00–06:00: cheap tariff, charging the slab so Living Room stays above 19.5° until 18:00'), planned cost vs simple thermostats, and per-step series.",
        json!({"hours": {"description": "How many hours ahead to explain (default 24)", "example": 12}}),
        |rt, call| async move { Ok(explain(&rt, f(&call, "hours").filter(|h| h.is_finite()).unwrap_or(24.0).clamp(0.0, 168.0)).await) });
    reg(ctx, rt, "simulate", "Simulate heating",
        "Simulate 1–7 winter days with the planner vs simple thermostats. house=current (default when configured) uses the learned model of this house; house=reference runs the built-in reference house (electric boiler + slab + radiators + bathroom mat, TOU tariff) with learning and reports learned-vs-true parameter errors. Returns summary, text and 30-min series.",
        json!({"days": {"description": "Days to simulate (1–7, default 7)", "example": 7}, "house": {"description": "current | reference", "example": "reference"}}),
        |rt, call| async move {
            let rt2 = rt.clone();
            tokio::task::spawn_blocking(move || simulate(&rt2, &call)).await.map_err(|e| anyhow!("simulation failed: {e}"))?
        });
    reg(ctx, rt, "suggest_mapping", "Suggest entity mapping",
        "Candidate entities for heating roles (TRVs, thermostats, boiler relays, flow-temperature numbers, external-sensor inputs, temperature/floor/humidity sensors, windows, doors, presence, price sensors), optionally limited to one area. Use it to propose a mapping; confirm with the user before applying.",
        json!({"area_id": {"description": "Limit to this area id", "example": "living_room"}}),
        |rt, call| async move { Ok(suggest_mapping(&rt.hub, s(&call, "area_id").as_deref())) });

    // ---------------- quick actions ----------------
    reg(
        ctx,
        rt,
        "boost",
        "Boost heating",
        "Heat a zone (or all zones) to ideal + boost delta for a while.",
        json!({"zone": zone_f.clone(), "minutes": {"description": "Duration in minutes (default from settings, 60)", "example": 60}}),
        |rt, call| async move {
            let cfg = rt.config();
            let minutes = f(&call, "minutes").unwrap_or(cfg.boost_minutes).clamp(5.0, 360.0);
            let zones = if s(&call, "zone").is_some() || s(&call, "zone_id").is_some() || !call.entity_ids.is_empty() {
                vec![zone_id(&rt, &call)?]
            } else {
                cfg.zones.iter().map(|z| z.id.clone()).collect()
            };
            let until = Utc::now() + Duration::minutes(minutes as i64);
            {
                let mut l = rt.live.lock();
                for z in &zones {
                    l.persist.boost.insert(z.clone(), until);
                }
                l.need_replan = true;
            }
            rt.save_persist();
            rt.tick(Utc::now()).await;
            Ok(json!({"boosted": zones, "until": until.to_rfc3339()}))
        },
    );
    reg(
        ctx,
        rt,
        "hot_water_now",
        "Hot water now",
        "Charge a hot-water cylinder (or all) to its target now, whatever the tariff. It stops when the cylinder is hot.",
        json!({"id": {"description": "Cylinder id, name or water_heater entity (default all)", "example": "upstairs"}}),
        |rt, call| async move {
            let id = s(&call, "id").or_else(|| call.entity_ids.first().cloned());
            rt.hot_water_now(id.as_deref()).await
        },
    );
    reg(ctx, rt, "cancel_boost", "Cancel boost", "End a boost (one zone or all).", json!({"zone": zone_f.clone()}), |rt, call| async move {
        let zone = zone_id(&rt, &call).ok();
        {
            let mut l = rt.live.lock();
            match &zone {
                Some(z) => {
                    l.persist.boost.remove(z);
                }
                None => l.persist.boost.clear(),
            }
            l.need_replan = true;
        }
        rt.save_persist();
        rt.tick(Utc::now()).await;
        Ok(json!({"ok": true}))
    });
    reg(ctx, rt, "set_mode", "Set heating mode",
        "home (comfort per schedule), away (eco temperatures), vacation (frost-safe +3°), off (frost protection only). Optional `until` (ISO time) or `hours` returns to home afterwards.",
        json!({"mode": {"required": true, "description": "home | away | vacation | off", "example": "away"}, "hours": {"description": "Return to home after this many hours"}, "until": {"description": "Return to home at this ISO time"}}),
        |rt, call| async move {
            let m = s(&call, "mode").and_then(|m| Mode::parse(&m)).ok_or_else(|| anyhow!("mode must be home, away, vacation or off"))?;
            let until = s(&call, "until").and_then(|u| chrono::DateTime::parse_from_rfc3339(&u).ok()).map(|t| t.with_timezone(&Utc)).or_else(|| f(&call, "hours").filter(|h| h.is_finite()).map(|h| Utc::now() + Duration::minutes((h.clamp(0.0, 24.0 * 366.0) * 60.0) as i64)));
            {
                let mut l = rt.live.lock();
                l.persist.mode = m;
                l.persist.mode_until = until;
                l.need_replan = true;
            }
            rt.save_persist();
            rt.tick(Utc::now()).await;
            Ok(json!({"mode": m.as_str(), "until": until.map(|u| u.to_rfc3339())}))
        });

    reg(ctx, rt, "check_plan", "Check heating against the house plan",
        "Why heating is on but the house view does not show it. Response: {has_plan, off_plan: [zones no plan room shows: {zone, name, area_id, demo (simulated devices), suggested_room}], rooms: [{id, name, area_id, zone, emitters, emitters_without_valve, shares_area_with}], hint}. Fix with heating.match_rooms.",
        json!({}),
        |rt, _| async move { Ok(super::plan_match::check(&rt.hub, &rt.config())) });

    // ---------------- configuration (admin) ----------------
    reg(ctx, rt, "match_rooms", "Match heating to rooms",
        "Show heating zones in rooms of the house plan: matches = [{zone, room}] (zone id or name, plan room id or name); each zone takes the room's area, one zone per room. Response: {matched, undo (data for a call that puts the old areas back), check (heating.check_plan after the change)}. Admin only.",
        json!({"matches": {"required": true, "description": "Which room each zone heats", "example": [{"zone": "living", "room": "kitchen"}]}}),
        |rt, call| async move {
            let matches = call.data.get("matches").and_then(Value::as_array).cloned().ok_or_else(|| anyhow!("matches required: [{{zone, room}}]"))?;
            let (c, mut out) = super::plan_match::match_rooms(&rt.hub, rt.config(), &matches)?;
            apply(&rt, c).await?;
            out["check"] = super::plan_match::check(&rt.hub, &rt.config());
            Ok(out)
        });
    reg(ctx, rt, "set_topology", "Set heating topology",
        "Replace the whole heating configuration. `config` = the `config` object from heating.describe_house (sources, circuits, zones with sensors/emitters, tariff, settings). Validated; errors say what to fix. Admin only.",
        json!({"config": {"required": true, "description": "Full HouseConfig JSON (see describe_house.config)"}}),
        |rt, call| async move {
            let c: HouseConfig = serde_json::from_value(call.data.get("config").cloned().ok_or_else(|| anyhow!("config required"))?).map_err(|e| anyhow!("invalid config: {e}"))?;
            apply(&rt, c).await
        });
    reg(ctx, rt, "apply_template", "Apply heating template",
        "Build the configuration from a topology template plus entity mapping. template: electric_boiler_ufh_radiators | gas_boiler_radiators | gas_boiler_buffer_ufh_dhw | heat_pump_ufh | direct_electric | electric_mats | mixed. rooms: [{name, area_id?, parent?, underfloor?, floor_valves:[the room's own floor-loop valves, several open and close together], trvs:[climate…], radiators?, heaters:[switch…], ir_panels:[…], mat?, mat_area_m2?, sensors:[{entity_id, role, min_guard?}], windows:[…], doors:[…], ideal?, floor_blocks?, template?}], boiler / boiler_stages / boiler_kw / control (relay|stages|opentherm|ems_esp|climate) / flow_entity / burner_entity / modulation_entity / floor_actuator / radiator_actuator / outdoor_sensor / presence / tariff / max_power_kw, plus optional dhw: [cylinders as in heating.set_dhw; a coil defaults to the boiler] (any template) and buffer (as in heating.set_buffer; required by gas_boiler_buffer_ufh_dhw). Admin only.",
        json!({"template": {"required": true, "description": "Topology template id", "example": "gas_boiler_radiators"}, "rooms": {"required": true, "description": "Rooms with their entities"}, "boiler": {"description": "Boiler relay / climate / heating-active switch"}, "boiler_stages": {"description": "Stage relays (electric boilers)"}, "boiler_kw": {"description": "Boiler nominal kW"}, "control": {"description": "relay | stages | opentherm | ems_esp | climate"}, "flow_entity": {"description": "Flow temperature number (OpenTherm/EMS-ESP)"}, "tariff": {"description": "{kind: flat|tou|sensor|select, price, windows:[{from,to,price}], entity_id, gas_price}"}, "keep_settings": {"description": "Keep current tariff/presence/settings (default true)"}}),
        |rt, call| async move {
            let spec: TemplateSpec = serde_json::from_value(Value::Object(call.data.clone())).map_err(|e| anyhow!("invalid template spec: {e}"))?;
            let base = if call.data.get("keep_settings").and_then(Value::as_bool) == Some(false) { HouseConfig::default() } else { rt.config() };
            let c = build_from_template(&spec, &base)?;
            apply(&rt, c).await
        });
    reg(ctx, rt, "add_zone", "Add heating zone", "Add a zone (room / floor / sub-zone). `zone` = ZoneCfg JSON: {id?, name, area_id?, parent?, ideal, band_below, band_above, eco, sensors, emitters, windows, doors, humidity_sensor, floor_blocks, eco_blocks, template}. Admin only.",
        json!({"zone": {"required": true, "description": "ZoneCfg JSON"}}),
        |rt, call| async move {
            let z: ZoneCfg = serde_json::from_value(call.data.get("zone").cloned().ok_or_else(|| anyhow!("zone required"))?).map_err(|e| anyhow!("invalid zone: {e}"))?;
            let mut c = rt.config();
            c.zones.push(z);
            apply(&rt, c).await
        });
    reg(
        ctx,
        rt,
        "update_zone",
        "Update heating zone",
        "Merge `changes` (partial ZoneCfg JSON) into a zone. Lists (sensors, emitters…) are replaced as a whole. Admin only.",
        json!({"zone": zone_f.clone(), "changes": {"required": true, "description": "Partial ZoneCfg JSON", "example": {"ideal": 21.5}}}),
        |rt, call| async move {
            let id = zone_id(&rt, &call)?;
            let mut c = rt.config();
            let z = c.zone_mut(&id).ok_or_else(|| anyhow!("unknown zone"))?;
            let mut v = serde_json::to_value(&*z)?;
            merge(&mut v, call.data.get("changes").ok_or_else(|| anyhow!("changes required"))?);
            *z = serde_json::from_value(v).map_err(|e| anyhow!("invalid changes: {e}"))?;
            apply(&rt, c).await
        },
    );
    reg(ctx, rt, "remove_zone", "Remove heating zone", "Remove a zone. Admin only.", json!({"zone": zone_f.clone()}), |rt, call| async move {
        let id = zone_id(&rt, &call)?;
        let mut c = rt.config();
        c.zones.retain(|z| z.id != id);
        for ci in &mut c.circuits {
            ci.zones.retain(|z| *z != id);
        }
        apply(&rt, c).await
    });
    reg(ctx, rt, "add_source", "Add heat source",
        "Add or replace (same id) a heat source: {id, name, kind: electric_boiler|gas_boiler|heat_pump, control: relay|stages|opentherm|ems_esp|climate, entity_id, stage_entities, stages, power_kw, efficiency, cop, flow_entity, flow_min, flow_max, weather_curve:{slope, offset}, burner_entity, modulation_entity, power_sensor, min_on_min, min_off_min, pump, overrun_min}. Admin only.",
        json!({"source": {"required": true, "description": "SourceCfg JSON"}}),
        |rt, call| async move {
            let src: SourceCfg = serde_json::from_value(call.data.get("source").cloned().ok_or_else(|| anyhow!("source required"))?).map_err(|e| anyhow!("invalid source: {e}"))?;
            let mut c = rt.config();
            c.sources.retain(|s| s.id != src.id);
            c.sources.push(src);
            apply(&rt, c).await
        });
    reg(
        ctx,
        rt,
        "add_circuit",
        "Add heating circuit",
        "Add or replace (same id) a circuit: {id, name, source, kind: underfloor|radiators, actuator (zone valve / pump relay), zones:[zone ids]}. Admin only.",
        json!({"circuit": {"required": true, "description": "CircuitCfg JSON"}}),
        |rt, call| async move {
            let ci: CircuitCfg = serde_json::from_value(call.data.get("circuit").cloned().ok_or_else(|| anyhow!("circuit required"))?)
                .map_err(|e| anyhow!("invalid circuit: {e}"))?;
            let mut c = rt.config();
            c.circuits.retain(|x| x.id != ci.id);
            c.circuits.push(ci);
            apply(&rt, c).await
        },
    );
    reg(ctx, rt, "set_dhw", "Set up hot water",
        "Add or update (same id / name: merged) a hot-water cylinder: {id?, name, area_id?, volume_l (150), target_c (50), min_c (40, top-up below), max_c (65), temp_sensor?, ready_by? ['06:30','18:30'] (empty = learned usage peaks), legionella? {enabled, day, time, temp_c (60)}, max_charge_min?} plus how it is heated — either a boiler coil: {source: boiler id (default the first source), control: switch|setpoint, entity_id (charge switch, or EMS-ESP number.boiler_dhw_settemp for setpoint), enable_entity? (switch.boiler_dhw_activated), priority (true), temp_sensor required} — or its own element (standalone electric water heater): {element: {power_kw (2.4), entity_id (relay / smart plug), power_sensor?, thermostat_c? (the heater's own thermostat, default 60)}}; no temperature sensor needed then. Admin only.",
        json!({"dhw": {"required": true, "description": "DhwCfg JSON", "example": {"name": "Upstairs water heater", "volume_l": 80, "element": {"power_kw": 2.4, "entity_id": "switch.water_heater_80l", "power_sensor": "sensor.water_heater_80l_power"}}}}),
        |rt, call| async move {
            let patch = call.data.get("dhw").cloned().ok_or_else(|| anyhow!("dhw required"))?;
            let mut c = rt.config();
            let key = patch.get("id").or_else(|| patch.get("name")).and_then(Value::as_str).map(str::to_owned).unwrap_or_default();
            let existing = c.dhw.iter().position(|d| !key.is_empty() && (d.id == key || d.name.eq_ignore_ascii_case(&key) || d.id == crate::core::slugify(&key)));
            let mut v = existing.map(|i| serde_json::to_value(&c.dhw[i])).transpose()?.unwrap_or_else(|| json!({}));
            merge(&mut v, &patch);
            let mut d: DhwCfg = serde_json::from_value(v).map_err(|e| anyhow!("invalid dhw: {e}"))?;
            if patch.get("element").is_some_and(|e| !e.is_null()) && patch.get("source").is_none() {
                d.source = None;
            }
            if patch.get("source").is_some_and(|e| !e.is_null()) && patch.get("element").is_none() {
                d.element = None;
            }
            if d.source.is_none() && d.element.is_none() {
                d.source = c.sources.first().map(|s| s.id.clone());
            }
            match existing {
                Some(i) => c.dhw[i] = d,
                None => c.dhw.push(d),
            }
            apply(&rt, c).await
        });
    reg(
        ctx,
        rt,
        "remove_dhw",
        "Remove hot-water cylinder",
        "Remove a cylinder by id or name. Admin only.",
        json!({"id": {"required": true, "description": "Cylinder id or name"}}),
        |rt, call| async move {
            let id = s(&call, "id").ok_or_else(|| anyhow!("id required"))?;
            let mut c = rt.config();
            let before = c.dhw.len();
            c.dhw.retain(|d| d.id != id && !d.name.eq_ignore_ascii_case(&id));
            if c.dhw.len() == before {
                bail!("unknown cylinder '{id}' (one of: {})", c.dhw.iter().map(|d| d.id.as_str()).collect::<Vec<_>>().join(", "));
            }
            rt.hub.set_state(&super::runtime::dhw_entity(&id), "unavailable", Default::default(), Default::default());
            apply(&rt, c).await
        },
    );
    reg(ctx, rt, "set_buffer", "Set up buffer tank",
        "Set (merge) or remove (buffer: null) the buffer tank / thermal store: {name?, area_id?, top_sensor, bottom_sensor?, volume_l (500), max_c (80), min_useful_c (30: below it the floors can't draw), source (boiler id, default the first), circuits [ids] (default every circuit of the source), charge_entity? (charge pump / diverter), pump? (distribution pump), mixing?: {flow_sensor, actuator: number|three_point, entity_id (0–100 %) or open_entity + close_entity, run_time_s (120), weather_curve? {slope, offset}, min_flow_c (20), max_flow_c (45)}}. Admin only.",
        json!({"buffer": {"required": true, "description": "BufferCfg JSON or null", "example": {"volume_l": 500, "top_sensor": "sensor.buffer_top_temperature", "charge_entity": "switch.buffer_charge_pump"}}}),
        |rt, call| async move {
            let patch = call.data.get("buffer").cloned().ok_or_else(|| anyhow!("buffer required (null removes it)"))?;
            let mut c = rt.config();
            if patch.is_null() {
                c.buffer = None;
                rt.hub.set_state(super::runtime::BUFFER_ENTITY, "unavailable", Default::default(), Default::default());
            } else {
                let mut v = serde_json::to_value(c.buffer.clone().unwrap_or_default())?;
                merge(&mut v, &patch);
                let mut b: BufferCfg = serde_json::from_value(v).map_err(|e| anyhow!("invalid buffer: {e}"))?;
                if b.source.is_empty() {
                    b.source = c.sources.first().map(|s| s.id.clone()).ok_or_else(|| anyhow!("add the boiler first (heating.add_source)"))?;
                }
                c.buffer = Some(b);
            }
            apply(&rt, c).await
        });
    reg(ctx, rt, "map_entities", "Map entities to a zone",
        "Attach entities to a zone. sensors: [{entity_id, role: air_head|air_low|near_radiator|floor_surface|ceiling, weight?, offset?, min_guard?}], emitters: [{id?, name?, kind, entity_id, extra_valves?: [further valves of the same water-heated floor / wall panel, opened and closed together with entity_id], circuit?, power_kw?, area_m2?, power_sensor?, feed: auto|external|offset|compensate|none}], windows, doors, humidity_sensor. Given lists replace the zone's lists. Admin only.",
        json!({"zone": zone_f.clone(), "sensors": {"description": "Sensor list"}, "emitters": {"description": "Emitter list"}, "windows": {"description": "Window contacts"}, "doors": {"description": "Door contacts"}, "humidity_sensor": {"description": "Humidity sensor"}}),
        |rt, call| async move {
            let id = zone_id(&rt, &call)?;
            let mut c = rt.config();
            let z = c.zone_mut(&id).ok_or_else(|| anyhow!("unknown zone"))?;
            let mut v = serde_json::to_value(&*z)?;
            let mut patch = Map::new();
            for k in ["sensors", "emitters", "windows", "doors", "humidity_sensor"] {
                if let Some(x) = call.data.get(k) {
                    patch.insert(k.into(), x.clone());
                }
            }
            merge(&mut v, &Value::Object(patch));
            *z = serde_json::from_value(v).map_err(|e| anyhow!("invalid mapping: {e}"))?;
            apply(&rt, c).await
        });
    reg(ctx, rt, "set_comfort", "Set comfort",
        "Comfort for a zone (or all): ideal, band_below, band_above, eco, allow_precharge, eco_when_expensive, preheat_before_cheap_end, floor_blocks [{days, from, to, temperature}], eco_blocks [{days?, from, to, temperature}] (eco temperature by time of day, e.g. 20° 09:00–17:00 and 23° 22:00–07:00; may cross midnight; outside blocks `eco`; used for schedule eco periods, empty-room setback and away), template (workday|home_all_day|bedroom_night|office|bathroom) or a full weekly `schedule` ({mon..sun: [{from, to, temperature}]}). Admin only.",
        json!({"zone": zone_f.clone(), "ideal": {"description": "Ideal felt temperature °C", "example": 21}, "band_below": {}, "band_above": {}, "eco": {}, "allow_precharge": {}, "eco_when_expensive": {}, "floor_blocks": {}, "eco_blocks": {"description": "Eco temperature by time of day", "example": [{"from": "09:00", "to": "17:00", "temperature": 20}, {"from": "22:00", "to": "07:00", "temperature": 23}]}, "template": {}, "schedule": {}}),
        |rt, call| async move {
            let mut c = rt.config();
            let ids: Vec<String> = if s(&call, "zone").is_some() || s(&call, "zone_id").is_some() || !call.entity_ids.is_empty() { vec![zone_id(&rt, &call)?] } else { c.zones.iter().map(|z| z.id.clone()).collect() };
            for id in &ids {
                let z = c.zone_mut(id).ok_or_else(|| anyhow!("unknown zone"))?;
                let mut v = serde_json::to_value(&*z)?;
                let mut patch = Map::new();
                for k in ["ideal", "band_below", "band_above", "eco", "allow_precharge", "eco_when_expensive", "preheat_before_cheap_end", "floor_blocks", "eco_blocks", "template"] {
                    if let Some(x) = call.data.get(k) {
                        patch.insert(k.into(), x.clone());
                    }
                }
                merge(&mut v, &Value::Object(patch));
                *z = serde_json::from_value(v).map_err(|e| anyhow!("invalid comfort: {e}"))?;
                if let Some(sched) = call.data.get("schedule") {
                    let parsed = Schedule::parse(sched)?;
                    rt.hub.storage.set(&format!("{K_SCHEDULE}{id}"), &parsed)?;
                }
            }
            apply(&rt, c).await
        });
    reg(ctx, rt, "get_tariff", "Get energy tariff",
        "The electricity tariff shared by heating, smart charging and the savings report: {kind: flat|tou|sensor|select, price (standard price per kWh), windows:[{from, to, price}] (cheaper hours), entity_id, select_prices, gas_price, unit}.",
        json!({}),
        |rt, _call| async move { Ok(serde_json::to_value(rt.config().tariff)?) });
    reg(ctx, rt, "set_tariff", "Set energy tariff",
        "tariff: {kind: flat|tou|sensor|select, price (€/kWh), windows:[{from:'23:00', to:'07:00', price}], entity_id (price sensor with forecast attribute, or tariff select), select_prices {option: price}, gas_price (per kWh of gas), unit}. Admin only.",
        json!({"tariff": {"required": true, "description": "Tariff JSON"}}),
        |rt, call| async move {
            let t: Tariff = serde_json::from_value(call.data.get("tariff").cloned().ok_or_else(|| anyhow!("tariff required"))?).map_err(|e| anyhow!("invalid tariff: {e}"))?;
            let mut c = rt.config();
            c.tariff = t;
            apply(&rt, c).await
        });
    reg(ctx, rt, "set_settings", "Heating settings",
        "Merge top-level settings: frost_temp, boost_minutes, boost_delta, knob_override (next_block|revert|ignore), presence [entities], auto_away, away_delay_min, anticipate_arrival, anticipate_km, proximity_entity, outdoor_sensor, horizon_h, step_min, replan_min, window_temp_drop, window_drop_c, window_drop_min, window_hold_min, door_holdoff_min, max_power_kw, house_power_sensor, burn_watchdog_h, valve_exercise, exercise_day, exercise_time, battery_threshold. Admin only.",
        json!({"settings": {"required": true, "description": "Partial settings JSON", "example": {"frost_temp": 7}}}),
        |rt, call| async move {
            let patch = call.data.get("settings").cloned().ok_or_else(|| anyhow!("settings required"))?;
            if patch.get("zones").is_some() || patch.get("sources").is_some() || patch.get("circuits").is_some() {
                bail!("use set_topology / add_zone / add_source / add_circuit for topology");
            }
            let mut v = serde_json::to_value(rt.config())?;
            merge(&mut v, &patch);
            let c: HouseConfig = serde_json::from_value(v).map_err(|e| anyhow!("invalid settings: {e}"))?;
            apply(&rt, c).await
        });
    reg(
        ctx,
        rt,
        "calibrate_felt",
        "It feels like…",
        "The user says a room feels like X °C: store the correction between the estimated felt temperature and X. Admin only.",
        json!({"zone": zone_f.clone(), "felt": {"required": true, "description": "What the room feels like, °C", "example": 20}}),
        |rt, call| async move {
            let id = zone_id(&rt, &call)?;
            let felt = f(&call, "felt").ok_or_else(|| anyhow!("felt required"))?;
            let cfg = rt.config();
            let zi = cfg.zones.iter().position(|z| z.id == id).unwrap_or(0);
            let off = {
                let mut l = rt.live.lock();
                let cur = l.zones.get(zi).and_then(|z| z.operative).ok_or_else(|| anyhow!("no current reading for {id}"))?;
                let old = l.persist.felt_offset.get(&id).copied().unwrap_or(0.0);
                let new = (old + felt - cur).clamp(-4.0, 4.0);
                l.persist.felt_offset.insert(id.clone(), new);
                l.need_replan = true;
                new
            };
            rt.save_persist();
            rt.tick(Utc::now()).await;
            Ok(json!({"zone": id, "felt_offset": off}))
        },
    );
    reg(
        ctx,
        rt,
        "reset_learning",
        "Reset learning",
        "Forget learned parameters (one zone or all). Admin only.",
        json!({"zone": zone_f.clone()}),
        |rt, call| async move {
            let zone = zone_id(&rt, &call).ok();
            {
                let mut l = rt.learned.lock();
                match &zone {
                    Some(z) => {
                        l.zones.remove(z);
                        l.est.remove(z);
                        l.emitters.retain(|k, _| !k.starts_with(&format!("{z}/")));
                    }
                    None => *l = Learned::default(),
                }
            }
            rt.save_learned();
            rt.live.lock().need_replan = true;
            Ok(json!({"reset": zone.unwrap_or_else(|| "all".into())}))
        },
    );
    reg(
        ctx,
        rt,
        "pause_zone",
        "Pause zone heating",
        "Pause heating in a zone (or all) at frost protection until heating.resume_zone, e.g. from your own window-contact automation.",
        json!({"zone": zone_f.clone()}),
        |rt, call| async move {
            let zones = zone_id(&rt, &call).map(|z| vec![z]).unwrap_or_else(|_| rt.config().zones.iter().map(|z| z.id.clone()).collect());
            {
                let mut l = rt.live.lock();
                for z in &zones {
                    if !l.persist.paused.contains(z) {
                        l.persist.paused.push(z.clone());
                    }
                }
                l.need_replan = true;
            }
            rt.save_persist();
            rt.tick(Utc::now()).await;
            Ok(json!({"paused": zones}))
        },
    );
    reg(ctx, rt, "resume_zone", "Resume zone heating", "End a heating.pause_zone (one zone or all).", json!({"zone": zone_f.clone()}), |rt, call| async move {
        let zone = zone_id(&rt, &call).ok();
        {
            let mut l = rt.live.lock();
            match &zone {
                Some(z) => l.persist.paused.retain(|p| p != z),
                None => l.persist.paused.clear(),
            }
            l.need_replan = true;
        }
        rt.save_persist();
        rt.tick(Utc::now()).await;
        Ok(json!({"resumed": zone.unwrap_or_else(|| "all".into())}))
    });
    reg(
        ctx,
        rt,
        "set_automation_enabled",
        "Enable smart automation",
        "Enable/disable one of the built-in smart behaviours: house_planner, auto_away, window_detection, door_holdoff, valve_exercise, learning. Admin only.",
        json!({"id": {"required": true, "description": "Behaviour id"}, "enabled": {"required": true, "description": "true/false"}}),
        |rt, call| async move {
            let id = s(&call, "id").ok_or_else(|| anyhow!("id required"))?;
            let en = call.data.get("enabled").and_then(Value::as_bool).ok_or_else(|| anyhow!("enabled required"))?;
            {
                let mut l = rt.live.lock();
                l.persist.disabled.retain(|d| *d != id);
                if !en {
                    l.persist.disabled.push(id.clone());
                }
            }
            rt.save_persist();
            Ok(json!({"id": id, "enabled": en}))
        },
    );

    // ---------------- native schedule (climate.set_schedule forwards here) ----------------
    reg(
        ctx,
        rt,
        "set_schedule",
        "Set zone schedule",
        "Weekly comfort schedule for heating zones (climate.set_schedule on climate.heating_* forwards here).",
        json!({"entity_id": {"required": true, "description": "climate.heating_<zone>"}, "schedule": {"required": true, "description": "{mon..sun: [{from, to, temperature}], default?}"}}),
        |rt, call| async move {
            let sched = Schedule::parse(call.data.get("schedule").ok_or_else(|| anyhow!("schedule required"))?)?;
            let cfg = rt.config();
            for e in &call.entity_ids {
                let z = cfg.zones.iter().find(|z| zone_entity(&z.id) == *e).ok_or_else(|| anyhow!("{e} is not a heating zone"))?;
                rt.hub.storage.set(&format!("{K_SCHEDULE}{}", z.id), &sched)?;
            }
            rt.live.lock().need_replan = true;
            rt.tick(Utc::now()).await;
            Ok(json!({"ok": true}))
        },
    );
    reg(
        ctx,
        rt,
        "clear_schedule",
        "Clear zone schedule",
        "Remove a zone's weekly schedule (falls back to its template / ideal).",
        json!({"entity_id": {"required": true, "description": "climate.heating_<zone>"}}),
        |rt, call| async move {
            let cfg = rt.config();
            for e in &call.entity_ids {
                if let Some(z) = cfg.zones.iter().find(|z| zone_entity(&z.id) == *e) {
                    let _ = rt.hub.storage.delete(&format!("{K_SCHEDULE}{}", z.id));
                }
            }
            rt.live.lock().need_replan = true;
            Ok(json!({"ok": true}))
        },
    );
}

/// Smart automations shown as cards (`GET /api/heating/automations`).
pub fn automations(rt: &Runtime) -> Vec<Value> {
    let cfg = rt.config();
    let disabled = rt.live.lock().persist.disabled.clone();
    let item = |id: &str, name: &'static str, plain: Said| {
        let name = Said::new(Msg::new(name));
        json!({"id": id, "name": name.en, "enabled": !disabled.iter().any(|d| d == id), "plain": plain.en, "i18n": Said::fields(&[("name", &name), ("plain", &plain)])})
    };
    let zones: Vec<&str> = cfg.zones.iter().map(|z| z.name.as_str()).collect();
    let say = |key: &'static str| Msg::new(key);
    json!([
        item(
            "house_planner",
            "heating.automation.house_planner.name",
            Said::new(say("heating.automation.house_planner.plain").p("every", cfg.replan_min).p("hours", cfg.horizon_h).p("zones", zones.join(", ")))
        ),
        item(
            "auto_away",
            "heating.automation.auto_away.name",
            if cfg.presence.is_empty() {
                Said::new(say("heating.automation.auto_away.no_presence"))
            } else {
                Said::new(say("heating.automation.auto_away.plain").p("min", cfg.away_delay_min).p("km", cfg.anticipate_km))
            }
        ),
        item(
            "window_detection",
            "heating.automation.window_detection.name",
            Said::new(
                say("heating.automation.window_detection.plain")
                    .p("delay", cfg.zones.first().map(|z| z.window_delay_s).unwrap_or(30.0))
                    .p("drop", cfg.window_drop_c)
                    .p("min", cfg.window_drop_min)
                    .p("hold", cfg.window_hold_min)
            )
        ),
        item("door_holdoff", "heating.automation.door_holdoff.name", Said::new(say("heating.automation.door_holdoff.plain").p("min", cfg.door_holdoff_min))),
        item(
            "valve_exercise",
            "heating.automation.valve_exercise.name",
            Said::with_en(
                say("heating.automation.valve_exercise.plain").p("day", cfg.exercise_day.clone()).p("time", cfg.exercise_time.clone()),
                &[("day", json!(cfg.exercise_day))]
            )
        ),
        item("learning", "heating.automation.learning.name", Said::new(say("heating.automation.learning.plain"))),
    ])
    .as_array()
    .cloned()
    .unwrap_or_default()
    .into_iter()
    .map(|mut v| {
        let id = v["id"].as_str().unwrap_or_default().to_owned();
        v["convertible"] = json!(CONVERTIBLE.contains(&id.as_str()));
        v
    })
    .collect()
}

/// Built-in behaviours that "take control" can turn into plain automations. The house
/// planner, learning and door hold-off have no automation equivalent.
pub const CONVERTIBLE: &[&str] = &["auto_away", "window_detection", "valve_exercise"];

const HOME_STATES: &[&str] = &["home", "on", "true", "detected"];
const OPEN_STATES: &[&str] = &["on", "open"];
const CLOSED_STATES: &[&str] = &["off", "closed"];

/// Plain automations equivalent to a built-in behaviour, plus what they can't do.
/// Returns `{automations: [Automation JSON], lost: [text]}`.
pub fn take_control_plan(rt: &Runtime, id: &str) -> Result<Value> {
    let cfg = rt.config();
    let note = "Created by taking control of a built-in heating behaviour; the built-in version is turned off.";
    let mut lost: Vec<Said> = vec![];
    let automations = match id {
        "auto_away" => {
            if cfg.presence.is_empty() {
                bail!("no presence entities are set for heating; add some (heating.set_settings presence) first");
            }
            if cfg.anticipate_arrival && cfg.proximity_entity.is_some() {
                lost.push(Said::new(Msg::new("heating.take_control.lost.preheat").p("km", cfg.anticipate_km)));
            }
            lost.push(Said::new(Msg::new("heating.take_control.lost.unavailable_away")));
            let p = &cfg.presence;
            vec![json!({
                "alias": "Heating: away when everyone leaves",
                "description": format!("When nobody is home for {} min, switch heating to away (eco); back to home when someone returns. {note}", cfg.away_delay_min),
                "mode": "restart",
                "triggers": [
                    {"trigger": "state", "entity_id": p, "for": {"minutes": cfg.away_delay_min}, "id": "left"},
                    {"trigger": "state", "entity_id": p, "to": HOME_STATES, "id": "back"},
                ],
                "actions": [{"choose": [
                    {
                        "conditions": [
                            {"condition": "trigger", "id": "left"},
                            {"condition": "not", "conditions": [{"condition": "state", "entity_id": p, "state": HOME_STATES, "match": "any"}]},
                            {"condition": "state", "entity_id": "select.heating_mode", "state": "home"},
                        ],
                        "sequence": [{"action": "heating.set_mode", "data": {"mode": "away"}}],
                    },
                    {
                        "conditions": [
                            {"condition": "trigger", "id": "back"},
                            {"condition": "state", "entity_id": "select.heating_mode", "state": "away"},
                        ],
                        "sequence": [{"action": "heating.set_mode", "data": {"mode": "home"}}],
                    },
                ]}],
            })]
        }
        "window_detection" => {
            let with: Vec<&ZoneCfg> = cfg.zones.iter().filter(|z| !z.windows.is_empty()).collect();
            if with.is_empty() {
                bail!("no window contacts are mapped to heating zones; only contacts can become automations");
            }
            let without: Vec<&str> = cfg.zones.iter().filter(|z| z.windows.is_empty()).map(|z| z.name.as_str()).collect();
            if !without.is_empty() {
                lost.push(Said::new(Msg::new("heating.take_control.lost.no_contact").p("rooms", without.join(", "))));
            }
            lost.push(Said::new(Msg::new("heating.take_control.lost.trv_flags")));
            if cfg.window_temp_drop {
                lost.push(Said::new(Msg::new("heating.take_control.lost.temp_drop").p("drop", cfg.window_drop_c).p("min", cfg.window_drop_min)));
            }
            with.iter()
                .map(|z| {
                    json!({
                        "alias": format!("Heating: pause {} when a window opens", z.name),
                        "description": format!("Pause {}'s heating while a window is open for {} s; resume when all are closed. {note}", z.name, z.window_delay_s),
                        "mode": "restart",
                        "triggers": [
                            {"trigger": "state", "entity_id": z.windows, "to": OPEN_STATES, "for": {"seconds": z.window_delay_s}, "id": "open"},
                            {"trigger": "state", "entity_id": z.windows, "to": CLOSED_STATES, "id": "closed"},
                        ],
                        "actions": [{"choose": [
                            {"conditions": [{"condition": "trigger", "id": "open"}], "sequence": [{"action": "heating.pause_zone", "data": {"zone": z.id}}]},
                            {
                                "conditions": [
                                    {"condition": "trigger", "id": "closed"},
                                    {"condition": "state", "entity_id": z.windows, "state": CLOSED_STATES},
                                ],
                                "sequence": [{"action": "heating.resume_zone", "data": {"zone": z.id}}],
                            },
                        ]}],
                    })
                })
                .collect()
        }
        "valve_exercise" => {
            let trvs: Vec<&str> =
                cfg.zones.iter().flat_map(|z| z.emitters.iter()).filter(|e| e.kind == EmitterKind::Trv).filter_map(|e| e.entity_id.as_deref()).collect();
            if trvs.is_empty() {
                bail!("no radiator valves (TRVs) are mapped");
            }
            let actions: Vec<Value> = trvs
                .iter()
                .map(|id| match id.split('.').next() {
                    Some("climate") => json!({"action": "climate.set_temperature", "target": {"entity_id": id}, "data": {"temperature": 30}}),
                    Some("input_number") => json!({"action": "input_number.set_value", "target": {"entity_id": id}, "data": {"value": 30}}),
                    _ => json!({"action": "number.set_value", "target": {"entity_id": id}, "data": {"value": 30}}),
                })
                .collect();
            vec![json!({
                "alias": "Heating: weekly valve exercise",
                "description": format!("Every {} at {}, open each radiator valve fully so it doesn't seize; the heating takes over again on its next update. {note}", cfg.exercise_day, cfg.exercise_time),
                "mode": "single",
                "triggers": [{"trigger": "time", "at": format!("{}:00", cfg.exercise_time)}],
                "conditions": [{"condition": "time", "weekday": [cfg.exercise_day.clone()]}],
                "actions": actions,
            })]
        }
        _ => bail!("'{id}' can't be turned into automations (convertible: {})", CONVERTIBLE.join(", ")),
    };
    Ok(json!({ "id": id, "automations": automations, "lost": lost.iter().map(|l| l.en.clone()).collect::<Vec<_>>(), "lost_i18n": Said::list(&lost) }))
}

/// Save the automations from [`take_control_plan`] and turn the built-in behaviour off.
pub fn take_control(rt: &Runtime, engine: &crate::automation::Engine, id: &str) -> Result<Value> {
    let plan = take_control_plan(rt, id)?;
    let mut saved = vec![];
    for a in plan["automations"].as_array().cloned().unwrap_or_default() {
        let a: crate::automation::Automation = serde_json::from_value(a)?;
        crate::automation::model::validate(&engine.resolve(&a)?)?;
        let s = engine.save(a)?;
        saved.push(json!({ "id": s.id, "alias": s.alias }));
    }
    {
        let mut l = rt.live.lock();
        if !l.persist.disabled.iter().any(|d| d == id) {
            l.persist.disabled.push(id.to_owned());
        }
        l.need_replan = true;
    }
    rt.save_persist();
    Ok(json!({ "id": id, "automations": saved, "lost": plan["lost"], "lost_i18n": plan["lost_i18n"] }))
}
