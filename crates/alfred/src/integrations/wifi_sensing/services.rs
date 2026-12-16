//! `wifi_sensing.*` services: the AI/MCP surface (exposed as typed tools
//! automatically). Configuration services are admin-only ([`ADMIN_ONLY`]);
//! `accept_placement` additionally goes through the confirmation flow when
//! an agent calls it.

use super::placement::Obs;
use super::runtime::{NodeCfg, Runtime};
use crate::core::{slugify, Hub, ServiceCall, Target};
use crate::integrations::SetupCtx;
use anyhow::{anyhow, bail, Result};
use chrono::Utc;
use serde_json::{json, Value};
use std::future::Future;
use std::sync::Arc;

pub const ADMIN_ONLY: &[&str] =
    &["calibrate", "set_room", "update_node", "add_node", "remove_node", "set_settings", "accept_placement", "reject_placement", "set_receiver"];

fn reg<F, Fut>(ctx: &mut SetupCtx, rt: &Arc<Runtime>, service: &str, name: &str, desc: &str, fields: Value, f: F)
where
    F: Fn(Arc<Runtime>, ServiceCall) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value>> + Send + 'static,
{
    let rt = rt.clone();
    let f = Arc::new(f);
    let access = if ADMIN_ONLY.contains(&service) { crate::core::Access::Admin } else { crate::core::Access::Control };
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
    call.data.get(k).and_then(|v| v.as_str().map(str::to_owned)).filter(|x| !x.trim().is_empty())
}

fn text(desc: &str, required: bool) -> Value {
    json!({ "description": desc, "required": required, "selector": { "text": {} } })
}

fn num(desc: &str) -> Value {
    json!({ "description": desc, "selector": { "number": {} } })
}

fn node_id(rt: &Runtime, call: &ServiceCall) -> Result<NodeCfg> {
    let cfg = rt.config();
    let q = s(call, "node")
        .or_else(|| call.entity_ids.first().cloned())
        .ok_or_else(|| anyhow!("node required (one of: {})", cfg.nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>().join(", ")))?;
    cfg.node(&q).cloned().ok_or_else(|| anyhow!("unknown node '{q}' (one of: {})", cfg.nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>().join(", ")))
}

fn area(rt: &Runtime, q: &str) -> Result<String> {
    rt.resolve_area(q)
        .ok_or_else(|| anyhow!("unknown room '{q}' (rooms: {})", rt.hub.registry.areas().iter().map(|a| a.id.as_str()).collect::<Vec<_>>().join(", ")))
}

/// `list_nodes` response.
pub fn list(rt: &Runtime) -> Value {
    let now = Utc::now();
    let cfg = rt.config();
    let nodes: Vec<Value> = cfg.nodes.iter().map(|n| rt.node_view(n, now)).collect();
    let candidates: Vec<Value> =
        rt.discover().iter().map(|n| json!({"id": n.id, "name": n.name, "score_entity": n.score_entity, "motion_entity": n.motion_entity})).collect();
    let mut hints = vec![];
    if nodes.is_empty() {
        hints.push("No Wi-Fi sensing nodes yet. Flash an ESP32 with the ESPHome template from docs/wifi-sensing.md (one per room), add it to Alfred like any ESPHome device, and it is picked up automatically.".to_owned());
    }
    for n in &nodes {
        if n["area"].is_null() {
            hints.push(format!("Node {} has no room: ask the user which room it is in, then call wifi_sensing.set_room.", n["id"].as_str().unwrap_or("?")));
        } else if n["calibrated"] == false && n["status"] != "calibrating" {
            hints.push(format!("Node {} is not calibrated (uses an automatic baseline). For best results ask the user to leave {} empty for a minute and call wifi_sensing.calibrate.", n["id"].as_str().unwrap_or("?"), n["area_name"].as_str().unwrap_or("the room")));
        }
    }
    json!({ "nodes": nodes, "candidates": candidates, "settings": cfg.params, "auto_adopt": cfg.auto_adopt, "receivers": cfg.receivers, "hints": hints, "mqtt_topics": {"csi": super::runtime::MQTT_CSI, "rssi": super::runtime::MQTT_RSSI} })
}

/// `presence` response: rooms with their evidence and a plain explanation.
pub fn presence(rt: &Runtime, room: Option<&str>) -> Result<Value> {
    let rooms: Vec<_> = rt.live.lock().rooms.values().cloned().collect();
    let want = room.map(|q| rt.resolve_area(q).unwrap_or_else(|| slugify(q)));
    let sel: Vec<Value> = rooms.iter().filter(|r| want.as_deref().is_none_or(|w| w == r.area)).map(|r| rt.room_view(r)).collect();
    if let (Some(w), true) = (&want, sel.is_empty()) {
        bail!("no Wi-Fi sensing for room '{w}' (rooms with nodes: {})", rooms.iter().map(|r| r.area.as_str()).collect::<Vec<_>>().join(", "));
    }
    let occupied: Vec<&str> = rooms.iter().filter(|r| r.occupied).map(|r| r.name.as_str()).collect();
    let summary = if rooms.is_empty() {
        "No rooms have Wi-Fi sensing yet.".to_owned()
    } else if occupied.is_empty() {
        "All sensed rooms look empty.".to_owned()
    } else {
        format!("Occupied: {}.", occupied.join(", "))
    };
    Ok(json!({ "summary": summary, "rooms": sel }))
}

pub fn register(ctx: &mut SetupCtx, rt: &Arc<Runtime>) {
    reg(
        ctx,
        rt,
        "list_nodes",
        "List Wi-Fi sensing nodes",
        "Wi-Fi motion sensing (CSI) nodes: room, status (quiet / motion / offline / calibrating), motion score vs. empty-room baseline and threshold, calibration, plus unadopted candidates and setup hints. Start here.",
        json!({}),
        |rt, _| async move { Ok(list(&rt)) },
    );
    reg(
        ctx,
        rt,
        "presence",
        "Room presence and why",
        "Which rooms are occupied according to Wi-Fi sensing fused with motion/mmWave sensors, doors, media, manual switching and power use — with confidence and the evidence for and against (explanation). Optional room.",
        json!({ "room": text("room / area (all rooms when empty)", false) }),
        |rt, call| async move { presence(&rt, s(&call, "room").as_deref()) },
    );
    reg(
        ctx,
        rt,
        "calibrate",
        "Calibrate a node",
        "Learn a node's empty-room baseline. FIRST ask the user to leave the room (and keep pets out, fans off) for the duration (default 60 s); then call this. Also restarts the node's on-device calibration when it has a Recalibrate button. Check the result afterwards with list_nodes (last_calibration). Admin only.",
        json!({ "node": text("node id / name", true), "seconds": num("duration (10–600, default 60)") }),
        |rt, call| async move {
            let n = node_id(&rt, &call)?;
            let secs = call.get_f64("seconds").unwrap_or(60.0).clamp(10.0, 600.0);
            let until = rt.start_calibration(&n.id, secs, Utc::now());
            // ESPectre's own threshold calibration (built-in `Recalibrate` button), if the node has one.
            let button = n
                .score_entity
                .as_deref()
                .and_then(|e| rt.hub.registry.entity(e))
                .and_then(|e| e.device_id)
                .and_then(|d| rt.hub.registry.entities_of_device(&d).into_iter().find(|e| e.starts_with("button.") && e.contains("recalibrat")));
            if let Some(b) = &button {
                if let Err(e) = rt.hub.call_service("button", "press", Target::entities([b.as_str()]), Default::default(), call.context.child()).await {
                    tracing::warn!("wifi_sensing: pressing {b}: {e:#}");
                }
            }
            let (a, _) = rt.node_area(&n);
            Ok(json!({
                "node": n.id, "until": until, "seconds": secs, "device_recalibrate": button,
                "message": format!("Calibrating {} for {secs:.0} s. {} must stay empty and still until {}. Then check wifi_sensing.list_nodes.", n.name, a.as_deref().map(|a| rt.area_name(a)).unwrap_or_else(|| "The room".into()), until.with_timezone(&rt.hub.core_config().tz()).format("%H:%M:%S")),
            }))
        },
    );
    reg(
        ctx,
        rt,
        "set_room",
        "Set the room of a node",
        "Assign a CSI node to the room (area) it senses — area id, area name or house-plan room. Admin only.",
        json!({ "node": text("node id / name", true), "room": text("room / area", true) }),
        |rt, call| async move {
            let n = node_id(&rt, &call)?;
            let a = area(&rt, &s(&call, "room").ok_or_else(|| anyhow!("room required"))?)?;
            rt.update_config(|c| {
                if let Some(x) = c.nodes.iter_mut().find(|x| x.id == n.id) {
                    x.room = Some(a.clone());
                }
                Ok(())
            })?;
            rt.evaluate(Utc::now());
            Ok(json!({ "node": n.id, "area": a, "area_name": rt.area_name(&a) }))
        },
    );
    reg(
        ctx,
        rt,
        "update_node",
        "Update a node",
        "Change a node: name, enabled, threshold (score units; null = adaptive from the baseline). Admin only.",
        json!({ "node": text("node id / name", true), "name": text("new name", false), "enabled": { "description": "use this node", "selector": { "boolean": {} } }, "threshold": num("manual threshold (null = adaptive)") }),
        |rt, call| async move {
            let n = node_id(&rt, &call)?;
            let c = rt.update_config(|c| {
                let x = c.nodes.iter_mut().find(|x| x.id == n.id).ok_or_else(|| anyhow!("node vanished"))?;
                if let Some(v) = s(&call, "name") {
                    x.name = v;
                }
                if let Some(v) = call.data.get("enabled").and_then(Value::as_bool) {
                    x.enabled = v;
                }
                match call.data.get("threshold") {
                    Some(Value::Null) => x.threshold = None,
                    Some(v) => {
                        x.threshold = Some(v.as_f64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| anyhow!("threshold must be a number or null"))?)
                    }
                    None => {}
                }
                Ok(())
            })?;
            let n = c.nodes.iter().find(|x| x.id == n.id).cloned().unwrap_or(n);
            Ok(rt.node_view(&n, Utc::now()))
        },
    );
    reg(
        ctx,
        rt,
        "add_node",
        "Add a node",
        "Add a CSI node from existing entities (when not found automatically): score_entity (motion score sensor) and/or motion_entity (binary_sensor), optional room. Admin only.",
        json!({ "name": text("node name", true), "score_entity": { "description": "motion score sensor", "selector": { "entity": { "domain": "sensor" } } }, "motion_entity": { "description": "motion binary_sensor", "selector": { "entity": { "domain": "binary_sensor" } } }, "room": text("room / area", false) }),
        |rt, call| async move {
            let name = s(&call, "name").ok_or_else(|| anyhow!("name required"))?;
            let (score, motion) = (s(&call, "score_entity"), s(&call, "motion_entity"));
            if score.is_none() && motion.is_none() {
                bail!("give score_entity and/or motion_entity");
            }
            for e in [&score, &motion].into_iter().flatten() {
                if rt.hub.states.get(e).is_none() {
                    bail!("unknown entity {e}");
                }
            }
            let room = match s(&call, "room") {
                Some(r) => Some(area(&rt, &r)?),
                None => None,
            };
            let id = slugify(&name);
            rt.update_config(|c| {
                if c.nodes.iter().any(|n| n.id == id) {
                    bail!("a node '{id}' already exists");
                }
                c.ignored.retain(|e| Some(e) != score.as_ref());
                c.nodes.push(NodeCfg { id: id.clone(), name: name.clone(), room, score_entity: score.clone(), motion_entity: motion.clone(), ..Default::default() });
                Ok(())
            })?;
            rt.tick(Utc::now());
            let n = rt.config().node(&id).cloned().ok_or_else(|| anyhow!("node vanished"))?;
            Ok(rt.node_view(&n, Utc::now()))
        },
    );
    reg(
        ctx,
        rt,
        "remove_node",
        "Remove a node",
        "Stop using a node (it is not adopted again automatically). Admin only.",
        json!({ "node": text("node id / name", true) }),
        |rt, call| async move {
            let n = node_id(&rt, &call)?;
            rt.update_config(|c| {
                c.nodes.retain(|x| x.id != n.id);
                c.ignored.push(n.score_entity.clone().unwrap_or_else(|| n.id.clone()));
                Ok(())
            })?;
            rt.evaluate(Utc::now());
            Ok(json!({ "removed": n.id }))
        },
    );
    reg(
        ctx,
        rt,
        "set_settings",
        "Tune presence detection",
        "Merge settings: sensitivity (threshold = baseline + sensitivity × noise; default 4, lower = more sensitive), min_delta, hysteresis, on_samples, hold_s (how long a room stays occupied after the last sign, default 120), confirm_s, stale_s, occupied_on, occupied_off, adapt_tau_min, auto_adopt (bool). Admin only.",
        json!({ "sensitivity": num("k × noise (default 4)"), "hold_s": num("hold seconds (default 120)"), "min_delta": num("min threshold gap"), "confirm_s": num("sustained-motion seconds"), "auto_adopt": { "description": "adopt new ESPHome CSI nodes automatically", "selector": { "boolean": {} } } }),
        |rt, call| async move {
            let c = rt.update_config(|c| {
                let mut p = serde_json::to_value(&c.params)?;
                for (k, v) in &call.data {
                    if k == "auto_adopt" {
                        c.auto_adopt = v.as_bool().ok_or_else(|| anyhow!("auto_adopt must be true/false"))?;
                    } else if p.get(k).is_some() {
                        p[k] = v.clone();
                    } else {
                        bail!("unknown setting '{k}'");
                    }
                }
                c.params = serde_json::from_value(p).map_err(|e| anyhow!("bad value: {e}"))?;
                Ok(())
            })?;
            rt.evaluate(Utc::now());
            Ok(json!({ "settings": c.params, "auto_adopt": c.auto_adopt }))
        },
    );
    reg(
        ctx,
        rt,
        "propose_placements",
        "Propose device rooms",
        "Guess the room of devices that have no place on the house plan yet, from the signal strength several receivers (ESPHome Bluetooth proxies, CSI nodes, reported APs) hear. Each proposal has confidence and why. Ask the user to confirm each one (accept_placement) or reject it; never accept on your own.",
        json!({ "include_dismissed": { "description": "also devices the user rejected before", "selector": { "boolean": {} } } }),
        |rt, call| async move {
            let p = rt.propose(call.data.get("include_dismissed").and_then(Value::as_bool).unwrap_or(false));
            let receivers = rt.receivers().len();
            let note = if p.is_empty() {
                if receivers == 0 {
                    "No receivers with a known room yet: place ESPHome Bluetooth proxies / CSI nodes in rooms first.".to_owned()
                } else {
                    "Every device that receivers hear already has a place.".to_owned()
                }
            } else {
                "Confirm with the user before calling accept_placement; proposals below 0.5 confidence are weak.".to_owned()
            };
            Ok(json!({ "proposals": p, "receivers": receivers, "note": note }))
        },
    );
    reg(
        ctx,
        rt,
        "accept_placement",
        "Accept a placement",
        "Put a device into the proposed (or given) room: sets its area and places its main entity in that room on the house plan. Only after the user explicitly agreed. Admin only; agents need confirmation.",
        json!({ "device": text("device id / entity id from propose_placements", true), "room": text("room (default: the proposal)", false) }),
        |rt, call| async move {
            let key = s(&call, "device").or_else(|| s(&call, "entity_id")).ok_or_else(|| anyhow!("device required"))?;
            let a = match s(&call, "room") {
                Some(r) => area(&rt, &r)?,
                None => {
                    let props = rt.live.lock().proposals.clone();
                    let props = if props.iter().any(|p| p.key == key) { props } else { rt.propose(true) };
                    props.into_iter().find(|p| p.key == key).map(|p| p.area).ok_or_else(|| anyhow!("no proposal for '{key}': give room"))?
                }
            };
            rt.apply_placement(&key, &a, call.context.clone())
        },
    );
    reg(
        ctx,
        rt,
        "reject_placement",
        "Reject a placement",
        "The user says a proposal is wrong: it is not proposed again. Admin only.",
        json!({ "device": text("device id / entity id", true) }),
        |rt, call| async move {
            let key = s(&call, "device").ok_or_else(|| anyhow!("device required"))?;
            rt.update_config(|c| {
                if !c.dismissed.contains(&key) {
                    c.dismissed.push(key.clone());
                }
                Ok(())
            })?;
            rt.live.lock().proposals.retain(|p| p.key != key);
            Ok(json!({ "dismissed": key }))
        },
    );
    reg(
        ctx,
        rt,
        "set_receiver",
        "Set a receiver's room",
        "Tell placement where a receiver is (BLE proxy scanner id, AP name, or MQTT receiver): receiver + room; room empty removes the override. Admin only.",
        json!({ "receiver": text("receiver id", true), "room": text("room / area", false) }),
        |rt, call| async move {
            let r = s(&call, "receiver").ok_or_else(|| anyhow!("receiver required"))?;
            let a = match s(&call, "room") {
                Some(q) => Some(area(&rt, &q)?),
                None => None,
            };
            rt.update_config(|c| {
                match &a {
                    Some(a) => c.receivers.insert(r.clone(), a.clone()),
                    None => c.receivers.remove(&r),
                };
                Ok(())
            })?;
            Ok(json!({ "receiver": r, "area": a }))
        },
    );
    reg(
        ctx,
        rt,
        "report_rssi",
        "Report signal strength",
        "Record what a receiver hears of a device: receiver, device (device id, entity id or MAC), rssi (dBm), optional distance_m (Wi-Fi RTT/FTM). For scripts and firmware without MQTT.",
        json!({ "receiver": text("receiver id", true), "device": text("device / entity / MAC", true), "rssi": num("dBm"), "distance_m": num("measured distance (m)") }),
        |rt, call| async move {
            let receiver = s(&call, "receiver").ok_or_else(|| anyhow!("receiver required"))?;
            let dev = s(&call, "device").ok_or_else(|| anyhow!("device required"))?;
            let rssi = call.get_f64("rssi").ok_or_else(|| anyhow!("rssi required"))?;
            if !(-127.0..=20.0).contains(&rssi) {
                bail!("rssi out of range");
            }
            let key = rt.observe(&dev, Obs { receiver, rssi, distance_m: call.get_f64("distance_m") }, Utc::now()).ok_or_else(|| anyhow!("unknown device '{dev}'"))?;
            Ok(json!({ "device": key }))
        },
    );
}
