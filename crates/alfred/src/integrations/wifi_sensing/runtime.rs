//! Live presence runtime: finds CSI nodes, feeds their scores into the
//! engine, fuses per-room evidence, publishes `binary_sensor.<area>_occupancy`
//! and `sensor.<area>_motion_score`, and collects RSSI observations for
//! placement proposals.

use super::engine::{self, Baseline, CalibrationResult, Evidence, Kind, Node, Params};
use super::evidence;
use super::placement::{self, Fingerprint, Guess, Obs, ReceiverLoc};
use crate::core::{slugify, Context, Event, Hub, State};
use crate::house::{Derived, HousePlan};
use chrono::{DateTime, Utc};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

pub const K_CONFIG: &str = "wifi_sensing/config";
pub const K_BASELINES: &str = "wifi_sensing/baselines";
pub const EVENT_CALIBRATED: &str = "wifi_sensing_calibrated";
/// MQTT topics for non-ESPHome firmware (see docs/wifi-sensing.md).
pub const MQTT_CSI: &str = "alfred/csi/+";
pub const MQTT_RSSI: &str = "alfred/rssi/+";
const PLATFORM: &str = "wifi_sensing";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeCfg {
    pub id: String,
    pub name: String,
    /// Area the node senses (set by the user / AI); otherwise from the house plan or the entity's area.
    pub room: Option<String>,
    /// Motion score sensor (ESPectre `movement`).
    pub score_entity: Option<String>,
    /// The node's own motion binary_sensor.
    pub motion_entity: Option<String>,
    /// Fed over MQTT (`alfred/csi/<id>`).
    pub mqtt: bool,
    /// Manual threshold (score units); None = adaptive.
    pub threshold: Option<f64>,
    pub enabled: bool,
}

impl Default for NodeCfg {
    fn default() -> Self {
        Self { id: String::new(), name: String::new(), room: None, score_entity: None, motion_entity: None, mqtt: false, threshold: None, enabled: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub params: Params,
    pub nodes: Vec<NodeCfg>,
    /// Candidate score entities the user said are not CSI nodes.
    pub ignored: Vec<String>,
    /// Adopt discovered ESPHome CSI nodes automatically.
    pub auto_adopt: bool,
    /// Receiver id → area overrides for placement (BLE proxy / AP ids).
    pub receivers: BTreeMap<String, String>,
    /// Placement proposals the user rejected (device ids / entity ids).
    pub dismissed: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self { params: Params::default(), nodes: vec![], ignored: vec![], auto_adopt: true, receivers: BTreeMap::new(), dismissed: vec![] }
    }
}

impl Config {
    pub fn node(&self, q: &str) -> Option<&NodeCfg> {
        let k = slugify(q);
        self.nodes
            .iter()
            .find(|n| n.id == q || n.id == k || slugify(&n.name) == k || n.score_entity.as_deref() == Some(q) || n.motion_entity.as_deref() == Some(q))
    }
}

/// Published state of one room.
#[derive(Debug, Clone, Serialize)]
pub struct RoomState {
    pub area: String,
    pub name: String,
    pub occupied: bool,
    pub probability: f64,
    pub confidence: f64,
    pub since: DateTime<Utc>,
    pub evidence: Vec<Evidence>,
    /// Max normalised node motion (0–100, 50 = threshold).
    pub score: Option<f64>,
    pub nodes: Vec<String>,
    pub occupancy_entity: String,
    pub score_entity: String,
    pub sleep_room: bool,
    #[serde(skip)]
    published_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    published_score: Option<(f64, DateTime<Utc>)>,
}

/// A placement the AI may propose to the user.
#[derive(Debug, Clone, Serialize)]
pub struct Proposal {
    /// Device id (or entity id for devices without one).
    pub key: String,
    pub name: String,
    pub area: String,
    pub area_name: String,
    /// House-plan room of that area, when a plan exists.
    pub room_id: Option<String>,
    pub confidence: f64,
    pub method: &'static str,
    pub why: String,
    /// Area the device currently has (if any) when it disagrees.
    pub current_area: Option<String>,
    pub alternatives: Vec<(String, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Watch {
    Score,
    Motion,
}

#[derive(Default)]
pub struct Live {
    pub nodes: HashMap<String, Node>,
    pub rooms: BTreeMap<String, RoomState>,
    power_jumps: HashMap<String, DateTime<Utc>>,
    /// device key → receiver → (observation, when)
    pub rssi: HashMap<String, BTreeMap<String, (Obs, DateTime<Utc>)>>,
    pub proposals: Vec<Proposal>,
    area_index: HashMap<String, Vec<String>>,
    persons: Vec<String>,
    index_at: Option<DateTime<Utc>>,
    watched: HashMap<String, (String, Watch)>,
    pub house: Option<Arc<(HousePlan, Derived)>>,
    baselines_saved: Option<DateTime<Utc>>,
}

pub struct Runtime {
    pub hub: Arc<Hub>,
    cfg: RwLock<Config>,
    pub live: Mutex<Live>,
}

fn secs(now: DateTime<Utc>, t: DateTime<Utc>) -> f64 {
    (now - t).num_milliseconds() as f64 / 1000.0
}

fn norm_mac(s: &str) -> String {
    s.chars().filter(char::is_ascii_hexdigit).collect::<String>().to_ascii_lowercase()
}

/// Parse a score payload: number, or JSON `{score|movement|motion_score, motion|detected, room, rssi}`.
pub fn parse_csi_payload(p: &str) -> (Option<f64>, Option<bool>, Option<String>) {
    if let Ok(n) = p.trim().parse::<f64>() {
        return (Some(n), None, None);
    }
    let Ok(v) = serde_json::from_str::<Value>(p) else { return (None, None, None) };
    let score = ["score", "movement", "motion_score"].iter().find_map(|k| v.get(*k).and_then(|x| x.as_f64().or_else(|| x.as_str()?.parse().ok())));
    let motion =
        ["motion", "detected"].iter().find_map(|k| v.get(*k).and_then(|x| x.as_bool().or_else(|| x.as_str().map(|s| matches!(s, "on" | "ON" | "true" | "1")))));
    let room = v.get("room").and_then(Value::as_str).map(str::to_owned);
    (score, motion, room)
}

impl Runtime {
    pub fn new(hub: Arc<Hub>) -> Arc<Self> {
        let cfg: Config = hub.storage.get(K_CONFIG).ok().flatten().unwrap_or_default();
        let baselines: BTreeMap<String, Baseline> = hub.storage.get(K_BASELINES).ok().flatten().unwrap_or_default();
        let mut live = Live::default();
        for n in &cfg.nodes {
            let mut node = Node::with_baseline(baselines.get(&n.id).cloned().unwrap_or_default());
            node.manual_threshold = n.threshold;
            live.nodes.insert(n.id.clone(), node);
        }
        let rt = Arc::new(Self { hub, cfg: RwLock::new(cfg), live: Mutex::new(live) });
        rt.reload_house();
        rt
    }

    pub fn config(&self) -> Config {
        self.cfg.read().clone()
    }

    pub fn params(&self) -> Params {
        self.cfg.read().params.clone()
    }

    pub fn set_config(&self, c: Config) -> anyhow::Result<()> {
        self.hub.storage.set(K_CONFIG, &c)?;
        {
            let mut l = self.live.lock();
            l.nodes.retain(|id, _| c.nodes.iter().any(|n| &n.id == id));
            for n in &c.nodes {
                let node = l.nodes.entry(n.id.clone()).or_default();
                node.manual_threshold = n.threshold;
            }
            l.index_at = None;
        }
        *self.cfg.write() = c;
        Ok(())
    }

    pub fn update_config(&self, f: impl FnOnce(&mut Config) -> anyhow::Result<()>) -> anyhow::Result<Config> {
        let mut c = self.config();
        f(&mut c)?;
        self.set_config(c.clone())?;
        Ok(c)
    }

    pub fn reload_house(&self) {
        self.live.lock().house = crate::house::facts(&self.hub).map(Arc::new);
    }

    pub fn save_baselines(&self) {
        let b: BTreeMap<String, Baseline> =
            self.live.lock().nodes.iter().filter(|(_, n)| n.baseline.samples > 0).map(|(k, n)| (k.clone(), n.baseline.clone())).collect();
        if let Err(e) = self.hub.storage.set(K_BASELINES, &b) {
            tracing::warn!("wifi_sensing: saving baselines: {e:#}");
        }
    }

    // ------------------------------------------------------------ discovery

    /// CSI nodes visible in the hub that are not configured yet: ESPHome
    /// (ESPectre) motion score sensors (`…movement…`) plus their device's motion binary_sensor.
    pub fn discover(&self) -> Vec<NodeCfg> {
        let cfg = self.cfg.read().clone();
        let used: HashSet<&str> = cfg.nodes.iter().flat_map(|n| [n.score_entity.as_deref(), n.motion_entity.as_deref()]).flatten().collect();
        let mut out: Vec<NodeCfg> = vec![];
        let all = self.hub.states.all();
        for st in &all {
            if st.domain() != "sensor" || evidence::is_derived(st) || used.contains(st.entity_id.as_str()) || cfg.ignored.contains(&st.entity_id) {
                continue;
            }
            let name_l = st.name().to_lowercase();
            if !(st.object_id().contains("movement") || name_l.contains("movement")) {
                continue;
            }
            let ent = self.hub.registry.entity(&st.entity_id);
            let device = ent.as_ref().and_then(|e| e.device_id.clone()).and_then(|d| self.hub.registry.device(&d));
            let motion = device.as_ref().and_then(|d| {
                let sib = self.hub.registry.entities_of_device(&d.id);
                let mut c: Vec<String> =
                    sib.into_iter().filter(|e| e.starts_with("binary_sensor.") && e.contains("motion") && !used.contains(e.as_str())).collect();
                c.sort();
                c.into_iter().next()
            });
            let base = device.as_ref().map(|d| d.name.clone()).unwrap_or_else(|| {
                let n = st.name();
                n.trim_end_matches(" Score").trim_end_matches(" score").trim_end_matches(" Movement").trim_end_matches(" movement").to_owned()
            });
            let mut id = slugify(&base);
            if id.is_empty() {
                id = st.object_id().to_owned();
            }
            while cfg.nodes.iter().any(|n| n.id == id) || out.iter().any(|n| n.id == id) {
                id.push_str("_2");
            }
            out.push(NodeCfg { id, name: base, score_entity: Some(st.entity_id.clone()), motion_entity: motion, ..Default::default() });
        }
        out
    }

    /// Stop using a device for presence (switched off in its settings).
    pub fn ignore_device(&self, device_id: &str) {
        let theirs = self.hub.registry.entities_of_device(device_id);
        let mine = |n: &NodeCfg| [&n.score_entity, &n.motion_entity].into_iter().flatten().any(|e| theirs.contains(e));
        let scores: Vec<String> = theirs.iter().filter(|e| e.starts_with("sensor.") && e.contains("movement")).cloned().collect();
        let cfg = self.cfg.read().clone();
        if !cfg.nodes.iter().any(mine) && scores.iter().all(|e| cfg.ignored.contains(e)) {
            return;
        }
        if let Err(e) = self.update_config(|c| {
            c.nodes.retain(|n| !mine(n));
            c.ignored.extend(scores.iter().filter(|e| !cfg.ignored.contains(e)).cloned());
            Ok(())
        }) {
            tracing::warn!("wifi_sensing: ignoring {device_id}: {e:#}");
        }
        self.evaluate(Utc::now());
    }

    /// Undo [`Self::ignore_device`]; the next tick adopts the node again.
    pub fn allow_device(&self, device_id: &str) {
        let theirs = self.hub.registry.entities_of_device(device_id);
        if !self.cfg.read().ignored.iter().any(|e| theirs.contains(e)) {
            return;
        }
        if let Err(e) = self.update_config(|c| {
            c.ignored.retain(|e| !theirs.contains(e));
            Ok(())
        }) {
            tracing::warn!("wifi_sensing: using {device_id}: {e:#}");
        }
    }

    /// The device moved to another room: its node goes with it, whatever room was set before.
    pub fn follow_device_room(&self, device_id: &str) {
        let theirs = self.hub.registry.entities_of_device(device_id);
        let mine = |n: &NodeCfg| n.room.is_some() && [&n.score_entity, &n.motion_entity].into_iter().flatten().any(|e| theirs.contains(e));
        if !self.cfg.read().nodes.iter().any(mine) {
            return;
        }
        if let Err(e) = self.update_config(|c| {
            c.nodes.iter_mut().filter(|n| mine(n)).for_each(|n| n.room = None);
            Ok(())
        }) {
            tracing::warn!("wifi_sensing: moving {device_id}: {e:#}");
        }
    }

    /// Adopt discovered nodes when auto-adopt is on. Returns the new node ids.
    pub fn adopt_discovered(&self) -> Vec<String> {
        if !self.cfg.read().auto_adopt {
            return vec![];
        }
        let found = self.discover();
        if found.is_empty() {
            return vec![];
        }
        let ids: Vec<String> = found.iter().map(|n| n.id.clone()).collect();
        if let Err(e) = self.update_config(|c| {
            c.nodes.extend(found);
            Ok(())
        }) {
            tracing::warn!("wifi_sensing: adopting nodes: {e:#}");
            return vec![];
        }
        tracing::info!("wifi_sensing: adopted CSI node(s) {}", ids.join(", "));
        ids
    }

    // ------------------------------------------------------------ resolution

    /// Area of a node and where that came from: "set" | "house plan" | "device area".
    pub fn node_area(&self, n: &NodeCfg) -> (Option<String>, &'static str) {
        if let Some(r) = &n.room {
            return (Some(r.clone()), "set");
        }
        let house = self.live.lock().house.clone();
        for e in [&n.score_entity, &n.motion_entity].into_iter().flatten() {
            if let Some(h) = &house {
                if let Some(a) = h.1.placements.iter().find(|p| &p.entity_id == e).and_then(|p| p.area_id.clone()) {
                    return (Some(a), "house plan");
                }
            }
        }
        for e in [&n.score_entity, &n.motion_entity].into_iter().flatten() {
            if let Some(a) = self.hub.registry.entity_area(e) {
                return (Some(a), "device area");
            }
        }
        (None, "unknown")
    }

    pub fn area_name(&self, area: &str) -> String {
        self.hub.registry.area(area).map(|a| a.name).unwrap_or_else(|| area.replace('_', " "))
    }

    /// Resolve a user-given room (area id / area name / house room id or name) to an area id.
    pub fn resolve_area(&self, q: &str) -> Option<String> {
        if let Some(a) = self.hub.registry.area(q).or_else(|| self.hub.registry.area_by_name(q)).or_else(|| self.hub.registry.area(&slugify(q))) {
            return Some(a.id);
        }
        let house = self.live.lock().house.clone()?;
        let (fi, ri) = crate::house::edit::find_room(&house.0, q)?;
        house.0.floors[fi].rooms[ri].area_id.clone()
    }

    fn room_kind(&self, area: &str) -> Option<String> {
        let house = self.live.lock().house.clone()?;
        house.1.rooms.iter().find(|r| r.area_id.as_deref() == Some(area)).and_then(|r| r.kind.clone())
    }

    fn house_room_id(&self, area: &str) -> Option<String> {
        let house = self.live.lock().house.clone()?;
        house.1.rooms.iter().find(|r| r.area_id.as_deref() == Some(area)).map(|r| r.id.clone())
    }

    /// Rebuild the area → entities index, person list and watched node entities.
    fn refresh_index(&self, now: DateTime<Utc>) {
        // The plan can be written without a `house_updated` event (demo seed): re-read it here too.
        self.reload_house();
        let cfg = self.cfg.read().clone();
        let mut idx: HashMap<String, Vec<String>> = HashMap::new();
        let mut persons = vec![];
        for e in self.hub.registry.entities() {
            if e.entity_id.starts_with("person.") {
                persons.push(e.entity_id.clone());
            }
            if let Some(a) = self.hub.registry.entity_area(&e.entity_id) {
                idx.entry(a).or_default().push(e.entity_id);
            }
        }
        let mut watched = HashMap::new();
        for n in cfg.nodes.iter().filter(|n| n.enabled) {
            if let Some(e) = &n.score_entity {
                watched.insert(e.clone(), (n.id.clone(), Watch::Score));
            }
            if let Some(e) = &n.motion_entity {
                watched.insert(e.clone(), (n.id.clone(), Watch::Motion));
            }
        }
        let mut l = self.live.lock();
        l.area_index = idx;
        l.persons = persons;
        l.watched = watched;
        l.index_at = Some(now);
    }

    // ------------------------------------------------------------ inputs

    /// A node's motion score arrived.
    pub fn feed_score(&self, node_id: &str, score: f64, now: DateTime<Utc>) {
        let p = self.params();
        let ncfg = self.cfg.read().nodes.iter().find(|n| n.id == node_id).cloned();
        let area = ncfg.and_then(|n| self.node_area(&n).0);
        let (flipped, done) = {
            let mut l = self.live.lock();
            // Baseline drift is learned only while the room is believed empty.
            let area_empty = area.and_then(|a| l.rooms.get(&a).map(|r| !r.occupied)).unwrap_or(false);
            let n = l.nodes.entry(node_id.to_owned()).or_default();
            let was = n.active;
            let done = n.sample(&p, score, now, area_empty);
            (n.active != was, done)
        };
        if let Some(r) = done {
            self.calibration_done(node_id, &r);
        }
        if flipped {
            self.evaluate(now);
        }
    }

    pub fn feed_motion(&self, node_id: &str, on: bool, now: DateTime<Utc>) {
        {
            let mut l = self.live.lock();
            let n = l.nodes.entry(node_id.to_owned()).or_default();
            n.device_motion = Some(on);
            n.device_motion_at = Some(now);
        }
        self.evaluate(now);
    }

    /// One RSSI observation (MQTT, service, BLE). `key` = device id, entity id or BLE address.
    pub fn observe(&self, key: &str, obs: Obs, now: DateTime<Utc>) -> Option<String> {
        let key = self.device_key(key)?;
        let mut l = self.live.lock();
        l.rssi.entry(key.clone()).or_default().insert(obs.receiver.clone(), (obs, now));
        Some(key)
    }

    /// Normalise an observation subject to a hub device id (or an entity id without a device).
    fn device_key(&self, q: &str) -> Option<String> {
        if self.hub.registry.device(q).is_some() {
            return Some(q.to_owned());
        }
        if let Some(e) = self.hub.registry.entity(q) {
            return Some(e.device_id.unwrap_or(e.entity_id));
        }
        let m = norm_mac(q);
        if m.len() == 12 {
            return self.hub.registry.devices().into_iter().find(|d| d.identifiers.iter().any(|i| norm_mac(i) == m)).map(|d| d.id);
        }
        None
    }

    /// Handle a bus event (node entity changes, power jumps, house edits).
    pub fn on_event(&self, ev: &Event) {
        if ev.event_type == crate::house::EVENT_HOUSE_UPDATED {
            self.reload_house();
            self.live.lock().index_at = None;
            return;
        }
        if ev.event_type != crate::core::EVENT_STATE_CHANGED {
            return;
        }
        let Some(id) = ev.data.get("entity_id").and_then(Value::as_str) else { return };
        let Some(new) = ev.data.get("new_state").filter(|v| !v.is_null()) else { return };
        let now = Utc::now();
        let watch = self.live.lock().watched.get(id).cloned();
        if let Some((node, w)) = watch {
            let st = new.get("state").and_then(Value::as_str).unwrap_or("");
            match w {
                Watch::Score => {
                    if let Ok(s) = st.parse::<f64>() {
                        self.feed_score(&node, s, now);
                    }
                }
                Watch::Motion if st == "on" || st == "off" => self.feed_motion(&node, st == "on", now),
                Watch::Motion => {}
            }
            return;
        }
        if id.starts_with("sensor.") && evidence::power_jump(ev.data.get("old_state"), new) {
            self.live.lock().power_jumps.insert(id.to_owned(), now);
        }
    }

    /// MQTT `alfred/csi/<node>`: score / motion from non-ESPHome firmware.
    pub fn on_mqtt_csi(&self, topic: &str, payload: &str, now: DateTime<Utc>) {
        let Some(raw) = topic.rsplit('/').next().filter(|s| !s.is_empty()) else { return };
        let id = slugify(raw);
        let (score, motion, room) = parse_csi_payload(payload);
        if score.is_none() && motion.is_none() {
            return;
        }
        let known = self.cfg.read().nodes.iter().any(|n| n.id == id);
        if !known {
            if self.cfg.read().ignored.contains(&id) {
                return;
            }
            let room = room.and_then(|r| self.resolve_area(&r));
            if let Err(e) = self.update_config(|c| {
                c.nodes.push(NodeCfg { id: id.clone(), name: raw.to_owned(), room, mqtt: true, ..Default::default() });
                Ok(())
            }) {
                tracing::warn!("wifi_sensing: adding MQTT node {id}: {e:#}");
                return;
            }
        }
        if !self.cfg.read().node(&id).is_some_and(|n| n.enabled) {
            return;
        }
        if let Some(s) = score {
            self.feed_score(&id, s, now);
        }
        if let Some(m) = motion {
            self.feed_motion(&id, m, now);
        }
    }

    /// MQTT `alfred/rssi/<receiver>`: `{address|device|entity_id, rssi, distance_m?}` or an array of them.
    pub fn on_mqtt_rssi(&self, topic: &str, payload: &str, now: DateTime<Utc>) {
        let Some(receiver) = topic.rsplit('/').next().filter(|s| !s.is_empty()) else { return };
        let Ok(v) = serde_json::from_str::<Value>(payload) else { return };
        let items = match v {
            Value::Array(a) => a,
            o => vec![o],
        };
        for it in items.iter().take(256) {
            let Some(subject) = ["device", "entity_id", "address", "mac"].iter().find_map(|k| it.get(*k).and_then(Value::as_str)) else { continue };
            let Some(rssi) = it.get("rssi").and_then(Value::as_f64) else { continue };
            let distance_m = it.get("distance_m").and_then(Value::as_f64);
            self.observe(subject, Obs { receiver: receiver.to_owned(), rssi, distance_m }, now);
        }
    }

    // ------------------------------------------------------------ calibration

    pub fn start_calibration(&self, node_id: &str, secs: f64, now: DateTime<Utc>) -> DateTime<Utc> {
        let mut l = self.live.lock();
        let n = l.nodes.entry(node_id.to_owned()).or_default();
        n.start_calibration(now, secs);
        n.calibration_until().unwrap_or(now)
    }

    fn calibration_done(&self, node_id: &str, r: &CalibrationResult) {
        tracing::info!("wifi_sensing: calibration of {node_id}: {}", r.message);
        self.save_baselines();
        self.hub.bus.fire(Event::new(EVENT_CALIBRATED, json!({ "node": node_id, "ok": r.ok, "message": r.message }), Context::new()));
    }

    // ------------------------------------------------------------ evaluation

    /// Periodic work: discovery, due calibrations, room evaluation.
    pub fn tick(&self, now: DateTime<Utc>) {
        let stale_index = self.live.lock().index_at.is_none_or(|t| secs(now, t) >= 30.0);
        if stale_index {
            self.adopt_discovered();
            self.refresh_index(now);
        }
        let p = self.params();
        let due: Vec<(String, CalibrationResult)> = {
            let mut l = self.live.lock();
            l.power_jumps.retain(|_, t| secs(now, *t) < 600.0);
            l.rssi.retain(|_, m| {
                m.retain(|_, (_, t)| secs(now, *t) < 1800.0);
                !m.is_empty()
            });
            l.nodes.iter_mut().filter(|(_, n)| n.calibration_due(now)).map(|(id, n)| (id.clone(), n.finish_calibration(&p))).collect()
        };
        for (id, r) in due {
            self.calibration_done(&id, &r);
        }
        self.evaluate(now);
        let save = {
            let mut l = self.live.lock();
            let due = l.baselines_saved.is_none_or(|t| secs(now, t) > 600.0);
            if due {
                l.baselines_saved = Some(now);
            }
            due
        };
        if save {
            self.save_baselines();
        }
    }

    /// Evaluate every room with at least one enabled node and publish changes.
    pub fn evaluate(&self, now: DateTime<Utc>) {
        let cfg = self.config();
        let p = cfg.params.clone();
        let mut by_area: BTreeMap<String, Vec<&NodeCfg>> = BTreeMap::new();
        for n in cfg.nodes.iter().filter(|n| n.enabled) {
            if let (Some(a), _) = self.node_area(n) {
                by_area.entry(a).or_default().push(n);
            }
        }
        let (area_index, persons, jumps) = {
            let l = self.live.lock();
            (l.area_index.clone(), l.persons.clone(), l.power_jumps.clone())
        };
        let node_entities: HashSet<String> = cfg.nodes.iter().flat_map(|n| [n.score_entity.clone(), n.motion_entity.clone()]).flatten().collect();
        let person_states: Vec<State> = persons.iter().filter_map(|p| self.hub.states.get(p)).collect();
        let house_ev = evidence::house_evidence(&person_states);
        type RoomEval = (String, Vec<Evidence>, Option<f64>, Vec<String>);
        let mut results: Vec<RoomEval> = vec![];
        for (area, nodes) in &by_area {
            let states: Vec<State> = area_index
                .get(area)
                .map(|v| v.iter().filter(|e| !node_entities.contains(*e)).filter_map(|e| self.hub.states.get(e)).collect())
                .unwrap_or_default();
            let mut evs = evidence::area_evidence(&states, &jumps, &p, now);
            let mut score: Option<f64> = None;
            {
                let l = self.live.lock();
                for n in nodes {
                    let Some(node) = l.nodes.get(&n.id) else { continue };
                    if let Some(s) = node.normalized(&p).filter(|_| node.online(&p, now) && !node.calibrating()) {
                        score = Some(score.map_or(s, |x: f64| x.max(s)));
                    }
                    if let Some(e) = node.evidence(&p, now) {
                        evs.push(Evidence { kind: Kind::Csi, source: n.id.clone(), weight: e.weight, text: format!("{}: {}", n.name, e.text) });
                    }
                }
            }
            if let Some(h) = &house_ev {
                evs.push(h.clone());
            }
            evs.sort_by(|a, b| b.weight.abs().total_cmp(&a.weight.abs()));
            results.push((area.clone(), evs, score, nodes.iter().map(|n| n.id.clone()).collect()));
        }
        let active: HashSet<String> = results.iter().map(|r| r.0.clone()).collect();
        let mut publish = vec![];
        let mut gone = vec![];
        {
            let mut l = self.live.lock();
            for (area, evs, score, nodes) in results {
                let prev = l.rooms.get(&area).map(|r| r.occupied).unwrap_or(false);
                let (occ, pr, conf) = engine::decide(&evs, prev, &p);
                let r = l.rooms.entry(area.clone()).or_insert_with(|| RoomState {
                    area: area.clone(),
                    name: String::new(),
                    occupied: false,
                    probability: 0.0,
                    confidence: 0.0,
                    since: now,
                    evidence: vec![],
                    score: None,
                    nodes: vec![],
                    occupancy_entity: String::new(),
                    score_entity: String::new(),
                    sleep_room: false,
                    published_at: None,
                    published_score: None,
                });
                if r.occupied != occ {
                    r.since = now;
                }
                r.occupied = occ;
                r.probability = pr;
                r.confidence = conf;
                r.evidence = evs;
                r.score = score;
                r.nodes = nodes;
                publish.push(area);
            }
            let stale: Vec<String> = l.rooms.keys().filter(|a| !active.contains(*a)).cloned().collect();
            for a in stale {
                if let Some(r) = l.rooms.remove(&a) {
                    gone.push(r);
                }
            }
        }
        for r in gone {
            for e in [&r.occupancy_entity, &r.score_entity] {
                if !e.is_empty() {
                    let attrs = self.hub.states.get(e).map(|s| s.attributes).unwrap_or_default();
                    self.hub.set_state(e, "unavailable", attrs, Context::new());
                }
            }
        }
        for area in publish {
            self.publish(&area, now);
        }
    }

    fn ensure_entities(&self, area: &str) -> (String, String, String, bool) {
        let name = self.area_name(area);
        let slug = slugify(area);
        let occ = self
            .hub
            .registry
            .get_or_create_entity(PLATFORM, Some(&format!("room:{area}:occupancy")), &format!("binary_sensor.{slug}_occupancy"), None, Some(area.to_owned()))
            .entity_id;
        let score = self
            .hub
            .registry
            .get_or_create_entity(PLATFORM, Some(&format!("room:{area}:motion_score")), &format!("sensor.{slug}_motion_score"), None, Some(area.to_owned()))
            .entity_id;
        let sleep = matches!(self.room_kind(area).as_deref(), Some("bedroom" | "kids" | "nursery" | "guest"));
        (occ, score, name, sleep)
    }

    fn publish(&self, area: &str, now: DateTime<Utc>) {
        let need = self.live.lock().rooms.get(area).is_some_and(|r| r.occupancy_entity.is_empty());
        if need {
            let (occ, score, name, sleep) = self.ensure_entities(area);
            if let Some(r) = self.live.lock().rooms.get_mut(area) {
                r.occupancy_entity = occ;
                r.score_entity = score;
                r.name = name;
                r.sleep_room = sleep;
            }
        }
        let Some(r) = self.live.lock().rooms.get(area).cloned() else { return };
        let round = |x: f64, step: f64| (x / step).round() * step;
        let cur = self.hub.states.get(&r.occupancy_entity);
        let state = if r.occupied { "on" } else { "off" };
        let changed = cur.as_ref().is_none_or(|c| c.state != state);
        let due = r.published_at.is_none_or(|t| secs(now, t) >= 30.0);
        if changed || due {
            let sources: Vec<String> = r.evidence.iter().filter(|e| e.weight > 0.05).take(4).map(|e| e.source.clone()).collect();
            let attrs = json!({
                "friendly_name": format!("{} occupancy", r.name),
                "device_class": "occupancy",
                "confidence": round(r.confidence, 0.05),
                "probability": round(r.probability, 0.05),
                "evidence": sources,
                "nodes": r.nodes,
                "room_presence": true,
                "sleep_room": r.sleep_room,
                "icon": if r.occupied { "mdi:home-account" } else { "mdi:home-outline" },
            });
            self.hub.set_state(&r.occupancy_entity, state, attrs.as_object().cloned().unwrap_or_default(), Context::new());
            if let Some(x) = self.live.lock().rooms.get_mut(area) {
                x.published_at = Some(now);
            }
        }
        // Motion score: on a ≥5-point change, on the threshold crossing, or every 30 s.
        let s = r.score.map(|s| s.round());
        let pub_score = match (r.published_score, s) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some((old, at)), Some(new)) => (new - old).abs() >= 5.0 || ((old < 50.0) != (new < 50.0)) || (secs(now, at) >= 30.0 && new != old),
        };
        let unavailable = s.is_none() && self.hub.states.get(&r.score_entity).is_none_or(|x| x.state != "unavailable");
        if pub_score || unavailable {
            let attrs = json!({ "friendly_name": format!("{} motion score", r.name), "unit_of_measurement": "%", "state_class": "measurement", "icon": "mdi:motion-sensor", "room_presence": true, "threshold": 50 });
            let st = s.map(|v| format!("{v:.0}")).unwrap_or_else(|| "unavailable".into());
            self.hub.set_state(&r.score_entity, &st, attrs.as_object().cloned().unwrap_or_default(), Context::new());
            if let (Some(x), Some(v)) = (self.live.lock().rooms.get_mut(area), s) {
                x.published_score = Some((v, now));
            }
        }
    }

    // ------------------------------------------------------------ views

    /// One node for list_nodes / the Advanced page.
    pub fn node_view(&self, n: &NodeCfg, now: DateTime<Utc>) -> Value {
        let p = self.params();
        let (area, source) = self.node_area(n);
        let l = self.live.lock();
        let node = l.nodes.get(&n.id).cloned().unwrap_or_default();
        drop(l);
        let (on, off) = node.thresholds(&p);
        let last_seen = [node.last_at, node.device_motion_at].into_iter().flatten().max();
        let status = if !n.enabled {
            "disabled"
        } else if node.calibrating() {
            "calibrating"
        } else if !node.online(&p, now) {
            "offline"
        } else if node.active {
            "motion"
        } else {
            "quiet"
        };
        json!({
            "id": n.id, "name": n.name, "status": status, "enabled": n.enabled,
            "area": area, "area_name": area.as_deref().map(|a| self.area_name(a)), "room_source": source,
            "source": if n.mqtt { "mqtt" } else { "esphome" },
            "score_entity": n.score_entity, "motion_entity": n.motion_entity,
            "score": node.last_score, "normalized": node.normalized(&p).map(|v| v.round()),
            "baseline": node.baseline.mean, "baseline_std": node.baseline.std,
            "threshold": on, "threshold_off": off, "manual_threshold": n.threshold,
            "calibrated": node.baseline.calibrated(), "calibrated_at": node.baseline.calibrated_at,
            "calibrating_until": node.calibration_until(),
            "last_calibration": node.last_result,
            "last_seen": last_seen,
            "device_motion": node.device_motion,
        })
    }

    pub fn room_view(&self, r: &RoomState) -> Value {
        let why = explain(r);
        json!({
            "area": r.area, "name": r.name, "occupied": r.occupied, "confidence": (r.confidence * 100.0).round() / 100.0,
            "probability": (r.probability * 100.0).round() / 100.0, "since": r.since, "motion_score": r.score.map(|s| s.round()),
            "nodes": r.nodes, "occupancy_entity": r.occupancy_entity, "score_entity": r.score_entity, "sleep_room": r.sleep_room,
            "evidence": r.evidence.iter().map(|e| json!({"kind": e.kind, "source": e.source, "weight": (e.weight * 100.0).round() / 100.0, "text": e.text})).collect::<Vec<_>>(),
            "why": why,
        })
    }

    // ------------------------------------------------------------ placement

    /// Receivers with a known location: CSI nodes, BLE proxies (via their hub device), config overrides.
    pub fn receivers(&self) -> HashMap<String, ReceiverLoc> {
        let cfg = self.config();
        let house = self.live.lock().house.clone();
        let placed = |entities: &[String]| -> Option<(Option<String>, f64, f64, Option<String>)> {
            let h = house.as_ref()?;
            entities.iter().find_map(|e| h.1.placements.iter().find(|p| &p.entity_id == e).map(|p| (Some(p.floor_id.clone()), p.x, p.y, p.area_id.clone())))
        };
        let mut out = HashMap::new();
        for n in &cfg.nodes {
            let ents: Vec<String> = [n.motion_entity.clone(), n.score_entity.clone()].into_iter().flatten().collect();
            let (area, _) = self.node_area(n);
            let pl = placed(&ents);
            if let Some(a) = area.or_else(|| pl.as_ref().and_then(|p| p.3.clone())) {
                out.insert(
                    n.id.clone(),
                    ReceiverLoc { area: a, floor: pl.as_ref().and_then(|p| p.0.clone()), x: pl.as_ref().map(|p| p.1), y: pl.as_ref().map(|p| p.2) },
                );
            }
        }
        // BLE scanners (ESPHome proxies): scanner.address → hub device.
        let devices = self.hub.registry.devices();
        for s in crate::bluetooth::manager(&self.hub).scanners() {
            let Some(addr) = s.address.as_deref().map(norm_mac) else { continue };
            let Some(d) = devices.iter().find(|d| d.identifiers.iter().any(|i| norm_mac(i) == addr)) else { continue };
            let ents = self.hub.registry.entities_of_device(&d.id);
            let pl = placed(&ents);
            let area =
                d.area_id.clone().or_else(|| pl.as_ref().and_then(|p| p.3.clone())).or_else(|| ents.iter().find_map(|e| self.hub.registry.entity_area(e)));
            if let Some(a) = area {
                out.insert(
                    s.id.clone(),
                    ReceiverLoc { area: a, floor: pl.as_ref().and_then(|p| p.0.clone()), x: pl.as_ref().map(|p| p.1), y: pl.as_ref().map(|p| p.2) },
                );
            }
        }
        for (id, a) in &cfg.receivers {
            let area = self.resolve_area(a).unwrap_or_else(|| a.clone());
            let prev = out.remove(id);
            out.insert(
                id.clone(),
                ReceiverLoc {
                    area,
                    floor: prev.as_ref().and_then(|p| p.floor.clone()),
                    x: prev.as_ref().and_then(|p| p.x),
                    y: prev.as_ref().and_then(|p| p.y),
                },
            );
        }
        out
    }

    /// Observations per device key: BLE manager (all proxies) + reported RSSI.
    pub fn observations(&self) -> HashMap<String, Vec<Obs>> {
        let mut out: HashMap<String, BTreeMap<String, Obs>> = HashMap::new();
        let devices = self.hub.registry.devices();
        for d in crate::bluetooth::manager(&self.hub).devices() {
            let a = norm_mac(&d.adv.address);
            let Some(dev) = devices.iter().find(|x| x.identifiers.iter().any(|i| norm_mac(i) == a)) else { continue };
            let e = out.entry(dev.id.clone()).or_default();
            for (src, s) in &d.sources {
                e.insert(src.clone(), Obs { receiver: src.clone(), rssi: s.rssi as f64, distance_m: None });
            }
        }
        for (k, m) in &self.live.lock().rssi {
            let e = out.entry(k.clone()).or_default();
            for (r, (o, _)) in m {
                e.insert(r.clone(), o.clone());
            }
        }
        out.into_iter().map(|(k, m)| (k, m.into_values().collect())).collect()
    }

    /// Known area of a device key (placed on the plan, or an area) and whether it is placed.
    fn known_area(&self, key: &str) -> (Option<String>, bool) {
        let ents = if self.hub.registry.device(key).is_some() { self.hub.registry.entities_of_device(key) } else { vec![key.to_owned()] };
        let house = self.live.lock().house.clone();
        if let Some(h) = &house {
            if let Some(a) = ents.iter().find_map(|e| h.1.placements.iter().find(|p| &p.entity_id == e)).map(|p| p.area_id.clone()) {
                return (a, true);
            }
        }
        let area = self.hub.registry.device(key).and_then(|d| d.area_id).or_else(|| ents.iter().find_map(|e| self.hub.registry.entity_area(e)));
        (area, false)
    }

    fn key_name(&self, key: &str) -> String {
        self.hub.registry.device(key).map(|d| d.name).or_else(|| self.hub.states.get(key).map(|s| s.name())).unwrap_or_else(|| key.to_owned())
    }

    /// Compute placement proposals for devices without a placement.
    pub fn propose(&self, include_dismissed: bool) -> Vec<Proposal> {
        let cfg = self.config();
        let receivers = self.receivers();
        let obs = self.observations();
        let house = self.live.lock().house.clone();
        let node_devices: HashSet<String> = cfg
            .nodes
            .iter()
            .flat_map(|n| [n.score_entity.clone(), n.motion_entity.clone()])
            .flatten()
            .filter_map(|e| self.hub.registry.entity(&e).and_then(|x| x.device_id))
            .collect();
        let mut fps = vec![];
        let mut todo = vec![];
        for (key, o) in &obs {
            let (area, placed) = self.known_area(key);
            if let Some(a) = area.clone().filter(|_| o.len() >= 2 && (placed || house.is_none())) {
                fps.push(Fingerprint { area: a, rssi: o.iter().map(|x| (x.receiver.clone(), x.rssi)).collect() });
            }
            let lacking = if house.is_some() { !placed } else { area.is_none() };
            if lacking && !node_devices.contains(key) && !receivers.contains_key(key) && (include_dismissed || !cfg.dismissed.contains(key)) {
                todo.push((key.clone(), area));
            }
        }
        let room_at = |floor: &str, x: f64, y: f64| -> Option<String> {
            let h = house.as_ref()?;
            let f = h.0.floor(floor)?;
            f.rooms.iter().find(|r| crate::house::geom::contains(&r.polygon, [x, y])).and_then(|r| r.area_id.clone())
        };
        let mut out = vec![];
        todo.sort();
        for (key, current) in todo {
            let Some(o) = obs.get(&key) else { continue };
            let Some(Guess { area, confidence, method, text, alternatives }) = placement::guess(o, &receivers, &fps, &room_at) else { continue };
            out.push(Proposal {
                name: self.key_name(&key),
                area_name: self.area_name(&area),
                room_id: self.house_room_id(&area),
                current_area: current.filter(|c| *c != area),
                key,
                area,
                confidence,
                method,
                why: text,
                alternatives,
            });
        }
        out.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
        self.live.lock().proposals = out.clone();
        out
    }

    /// Apply a confirmed placement: device area + house-plan placement of its main entity.
    pub fn apply_placement(&self, key: &str, area: &str, ctx: Context) -> anyhow::Result<Value> {
        let key = self.device_key(key).ok_or_else(|| anyhow::anyhow!("unknown device '{key}'"))?;
        let is_device = self.hub.registry.device(&key).is_some();
        let ents = if is_device { self.hub.registry.entities_of_device(&key) } else { vec![key.clone()] };
        use crate::auth::perm::{opener_device_into_area, opener_into_area};
        let opens = if is_device { opener_device_into_area(&self.hub, &key, Some(area)) } else { opener_into_area(&self.hub, &key, Some(area)) };
        if let Some(what) = opens {
            anyhow::bail!("{what}: change the room in the device's settings");
        }
        if is_device {
            self.hub.registry.update_device(&key, |d| d.area_id = Some(area.to_owned()));
        } else {
            self.hub.registry.update_entity(&key, |e| e.area_id = Some(area.to_owned()));
        }
        let mut placed = Value::Null;
        if let Some(room) = self.house_room_id(area) {
            let rank = |e: &String| match e.split('.').next().unwrap_or("") {
                "climate" | "light" | "media_player" | "switch" | "cover" | "lock" => 0,
                "binary_sensor" => 1,
                "sensor" if e.contains("temperature") => 1,
                "sensor" if e.contains("battery") || e.contains("signal") || e.contains("rssi") => 4,
                "sensor" => 2,
                _ => 3,
            };
            let mut ents = ents.clone();
            ents.sort_by_key(|e| (rank(e), e.clone()));
            if let Some(main) = ents.first() {
                placed = crate::house::edit::place_device(&self.hub, &json!({ "entity_id": main, "room": room, "height_m": 1.0 }), ctx, false)?;
                self.reload_house();
            }
        }
        let mut l = self.live.lock();
        l.proposals.retain(|p| p.key != key);
        drop(l);
        Ok(json!({ "device": key, "area": area, "area_name": self.area_name(area), "placed": placed }))
    }
}

/// Plain-language "why" for a room.
pub fn explain(r: &RoomState) -> String {
    let state = if r.occupied { "occupied" } else { "empty" };
    let pos: Vec<String> = r.evidence.iter().filter(|e| e.weight > 0.02).take(4).map(|e| format!("{} (+{:.0} %)", e.text, e.weight * 100.0)).collect();
    let neg: Vec<String> = r.evidence.iter().filter(|e| e.weight < 0.0).take(3).map(|e| format!("{} (−{:.0} %)", e.text, -e.weight * 100.0)).collect();
    let mut s = format!("{} is {state} ({:.0} % sure).", if r.name.is_empty() { &r.area } else { &r.name }, r.confidence * 100.0);
    if pos.is_empty() {
        s.push_str(" Nothing indicates anyone is there.");
    } else {
        s.push_str(&format!(" For: {}.", pos.join("; ")));
    }
    if !neg.is_empty() {
        s.push_str(&format!(" Against: {}.", neg.join("; ")));
    }
    if r.occupied {
        s.push_str(&format!(" Stays occupied until the evidence fades below {:.0} %.", Params::default().occupied_off * 100.0));
    }
    s
}
