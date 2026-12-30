//! Touch panels: boards whose firmware declares Alfred's screen actions
//! (`firmware/esphome/screens/panel-lvgl.yaml`).
//!
//! The hub sends the tiles of the board's room ([`ROOM`], then one [`TILE`] per slot) and again
//! whatever changed. The board answers with the event [`EVENT`]: a slot and what was done to it,
//! never an entity, so it can only touch what it was sent; the call itself runs as the board's
//! own principal (restricted to its room), the same as its voice commands.

use super::proto::{self, enc, id, ExecuteServiceArgument as Arg};
use super::{AbortOnDrop, Shared};
use crate::auth::{Actor, Principal};
use crate::core::{Context, Hub, State, Target};
use anyhow::{anyhow, bail, Result};
use parking_lot::Mutex;
use prost::Message;
use serde_json::{json, Map, Value};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

const ROOM: &str = "alfred_room";
const TILE: &str = "alfred_tile";
const REPLY: &str = "alfred_reply";
const EVENT: &str = "esphome.alfred_panel";

/// What each action takes, in order. A board that declares anything else runs other firmware.
const ROOM_ARGS: &[&str] = &["rev", "count", "name", "temperature", "present"];
const TILE_ARGS: &[&str] = &["rev", "slot", "icon", "name", "state", "unit", "value", "low", "high", "step", "now"];
const REPLY_ARGS: &[&str] = &["words"];

/// All of it, as the firmware must declare it.
#[cfg(test)]
pub const DECLARED: &[(&str, &[&str])] = &[(ROOM, ROOM_ARGS), (TILE, TILE_ARGS), (REPLY, REPLY_ARGS)];

/// Slots a panel has.
pub const MAX_TILES: usize = 12;
/// Longest answer sent to a screen, in characters.
const MAX_REPLY: usize = 600;
/// Several devices often change together (a scene): one round of updates for them.
const SETTLE: Duration = Duration::from_millis(80);
/// Rooms, names and new devices have no event of their own here.
const RECHECK: Duration = Duration::from_secs(10);

/// What a tile can be, in the order an automatic panel shows them.
pub const DOMAINS: &[&str] = &["light", "climate", "switch", "input_boolean", "fan", "cover", "scene", "script"];

/// Service keys of the board's actions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Actions {
    room: u32,
    tile: u32,
    reply: u32,
}

impl Actions {
    /// `None`: not a panel.
    pub fn of(list: &[proto::ListEntitiesServicesResponse]) -> Option<Self> {
        let key = |name: &str, args: &[&str]| {
            let s = list.iter().find(|s| s.name == name)?;
            if s.args.iter().map(|a| a.name.as_str()).eq(args.iter().copied()) {
                return Some(s.key);
            }
            tracing::warn!("esphome: action {name} of the board's screen does not match this version of Alfred: update its firmware");
            None
        };
        Some(Self { room: key(ROOM, ROOM_ARGS)?, tile: key(TILE, TILE_ARGS)?, reply: key(REPLY, REPLY_ARGS)? })
    }
}

/// How a tile is adjusted on its own page.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Unit {
    None = 0,
    Percent = 1,
    Degrees = 2,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Look {
    Off = 0,
    On = 1,
    Unavailable = 2,
    /// Runs when tapped, has no state (scene, script).
    Run = 3,
    /// Heating that is on but has nothing to do now.
    Waiting = 4,
}

#[derive(Debug, Clone, PartialEq)]
struct Tile {
    entity_id: String,
    icon: &'static str,
    name: String,
    look: Look,
    unit: Unit,
    value: f64,
    low: f64,
    high: f64,
    step: f64,
    /// Measured temperature; NaN is never stored (it would never compare equal): below -200 = unknown.
    now: f64,
}

const UNKNOWN: f64 = -999.0;

fn tile(entity_id: &str, st: &State, room: &str) -> Tile {
    let domain = domain_of(entity_id);
    let on = st.state == "on" || (domain == "cover" && matches!(st.state.as_str(), "open" | "opening"));
    let mut t = Tile {
        entity_id: entity_id.to_owned(),
        icon: match domain {
            "light" => "light",
            "climate" => "climate",
            "fan" => "fan",
            "cover" => "cover",
            "scene" | "script" => "scene",
            _ => "switch",
        },
        name: short_name(st, entity_id, room),
        look: if on { Look::On } else { Look::Off },
        unit: Unit::None,
        value: 0.0,
        low: 0.0,
        high: 100.0,
        step: 1.0,
        now: UNKNOWN,
    };
    match domain {
        "light" => {
            let dims = st.attributes.get("supported_color_modes").and_then(Value::as_array).is_some_and(|m| m.iter().any(|m| m != "onoff"));
            if dims {
                t.unit = Unit::Percent;
                t.value = if on { st.attr_f64("brightness").map_or(100.0, |b| (b / 2.55).round().max(1.0)) } else { 0.0 };
            }
        }
        "fan" => {
            if let Some(p) = st.attr_f64("percentage") {
                t.unit = Unit::Percent;
                t.value = p.round();
                t.step = st.attr_f64("percentage_step").filter(|s| *s >= 1.0).unwrap_or(1.0).round();
            }
        }
        "climate" => {
            t.now = st.attr_f64("current_temperature").unwrap_or(UNKNOWN);
            let action = st.attributes.get("hvac_action").and_then(Value::as_str);
            t.look = match (st.state.as_str(), action) {
                ("off", _) => Look::Off,
                (_, Some("idle" | "off")) => Look::Waiting,
                _ => Look::On,
            };
            if let Some(target) = st.attr_f64("temperature") {
                t.unit = Unit::Degrees;
                t.value = target;
                t.low = st.attr_f64("min_temp").unwrap_or(5.0);
                t.high = st.attr_f64("max_temp").unwrap_or(30.0);
                t.step = st.attr_f64("target_temp_step").filter(|s| *s > 0.0).unwrap_or(0.5);
            }
        }
        "scene" | "script" => t.look = Look::Run,
        _ => {}
    }
    // A scene nobody has run yet is "unknown", and that is fine.
    if st.state == crate::core::STATE_UNAVAILABLE || (st.is_unavailable() && t.look != Look::Run) {
        t.look = Look::Unavailable;
        t.unit = Unit::None;
    }
    t
}

/// The device's name without the room's: the panel hangs in that room.
fn short_name(st: &State, entity_id: &str, room: &str) -> String {
    let full = st.attributes.get("friendly_name").and_then(Value::as_str).unwrap_or(entity_id).trim();
    let rest = full.get(..room.len()).filter(|p| !room.is_empty() && p.to_lowercase() == room.to_lowercase()).map(|_| &full[room.len()..]);
    match rest {
        Some(r) if r.starts_with(char::is_whitespace) && !r.trim().is_empty() => {
            let r = r.trim();
            let mut c = r.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        }
        _ => full.to_owned(),
    }
}

fn domain_of(entity_id: &str) -> &str {
    entity_id.split_once('.').map_or("", |(d, _)| d)
}

/// Who the board acts as: it controls its own room only.
fn principal(hub: &Hub, device: &str, area: Option<String>) -> Principal {
    Principal::satellite(hub, device, area)
}

/// Those of `ids` that a panel in the room `area` cannot show or control.
pub fn not_usable(hub: &Hub, device: &str, area: Option<String>, ids: &[String]) -> Vec<String> {
    let who = principal(hub, device, area);
    ids.iter().filter(|e| !usable(hub, &who, e)).cloned().collect()
}

fn usable(hub: &Hub, who: &Principal, entity_id: &str) -> bool {
    let domain = domain_of(entity_id);
    DOMAINS.contains(&domain) && who.can_view(entity_id) && who.can_control(hub, entity_id, service_for(domain))
}

fn service_for(domain: &str) -> &'static str {
    match domain {
        "climate" => "set_temperature",
        "scene" | "script" => "turn_on",
        _ => "toggle",
    }
}

/// Everything on the screen.
#[derive(Debug, Clone, Default, PartialEq)]
struct Shown {
    rev: i32,
    room: String,
    temperature: String,
    /// Someone is in the room: 1 yes, 0 no, -1 not known or not wanted.
    present: i32,
    tiles: Vec<Tile>,
    /// Sensors behind `present`: a change there matters at once.
    watch: Vec<String>,
}

fn build(hub: &Hub, device: &str, chosen: &[String], wake: bool) -> Shown {
    let area = hub.registry.device(device).and_then(|d| d.area_id);
    let room = area.as_ref().and_then(|a| hub.registry.area(a)).map(|a| a.name).unwrap_or_default();
    let who = principal(hub, device, area.clone());
    let in_room = area.as_ref().map(|a| hub.registry.entities_in_area(a)).unwrap_or_default();
    let ids = if chosen.is_empty() { automatic(hub, device, &in_room) } else { chosen.to_vec() };
    let tiles: Vec<Tile> = ids.iter().filter(|e| usable(hub, &who, e)).filter_map(|e| hub.states.get(e).map(|s| tile(e, &s, &room))).take(MAX_TILES).collect();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    tiles.iter().for_each(|t| t.entity_id.hash(&mut h));
    // Positive, and never 0 (the board's "nothing yet").
    let rev = ((h.finish() & 0x3fff_ffff) as i32) | 1;
    let (present, watch) = if wake { presence(hub, &in_room) } else { (-1, vec![]) };
    Shown { rev, temperature: room_temperature(hub, &in_room), room, present, tiles, watch }
}

/// What the room has, main things first; not the board's own screen light, no settings.
fn automatic(hub: &Hub, device: &str, in_room: &[String]) -> Vec<String> {
    let rank = |e: &str| DOMAINS.iter().position(|d| *d == domain_of(e));
    let mut ids: Vec<(usize, String, String)> = in_room
        .iter()
        // A script is not on the wall until someone puts it there.
        .filter(|e| domain_of(e) != "script")
        .filter_map(|e| {
            let r = rank(e)?;
            let entry = hub.registry.entity(e).filter(|x| !x.hidden && !x.disabled && x.device_id.as_deref() != Some(device))?;
            let st = hub.states.get(e).filter(|s| !s.attributes.contains_key("entity_category"))?;
            let name = st.attributes.get("friendly_name").and_then(Value::as_str).unwrap_or(e).to_lowercase();
            Some((r, name, entry.entity_id))
        })
        .collect();
    ids.sort();
    ids.into_iter().map(|(_, _, e)| e).collect()
}

fn room_temperature(hub: &Hub, in_room: &[String]) -> String {
    let states = || in_room.iter().filter_map(|e| hub.states.get(e)).filter(|s| !s.is_unavailable() && !s.attributes.contains_key("entity_category"));
    let sensor = states()
        .filter(|s| domain_of(&s.entity_id) == "sensor" && s.attributes.get("device_class").is_some_and(|c| c == "temperature"))
        .min_by(|a, b| a.entity_id.cmp(&b.entity_id))
        .and_then(|s| s.as_f64());
    let t = sensor.or_else(|| states().filter(|s| domain_of(&s.entity_id) == "climate").find_map(|s| s.attr_f64("current_temperature")));
    t.map(|t| format!("{t:.1}°")).unwrap_or_default()
}

/// Whether someone is in the room, and the sensors that say so. Occupancy sensors know best;
/// plain motion counts only without them (someone reading does not move).
fn presence(hub: &Hub, in_room: &[String]) -> (i32, Vec<String>) {
    let sensors = |classes: &[&str]| -> Vec<State> {
        in_room
            .iter()
            .filter(|e| domain_of(e) == "binary_sensor")
            .filter_map(|e| hub.states.get(e))
            .filter(|s| s.attributes.get("device_class").and_then(Value::as_str).is_some_and(|c| classes.contains(&c)))
            .collect()
    };
    let mut found = sensors(&["occupancy", "presence"]);
    if found.is_empty() {
        found = sensors(&["motion"]);
    }
    let known: Vec<&State> = found.iter().filter(|s| !s.is_unavailable()).collect();
    let present = if known.is_empty() { -1 } else { i32::from(known.iter().any(|s| s.state == "on")) };
    (present, found.into_iter().map(|s| s.entity_id).collect())
}

pub struct Panel {
    actions: Actions,
    device: String,
    /// What the board shows now; a slot is forgotten to have it sent again.
    sent: Mutex<(Shown, Vec<bool>)>,
    again: tokio::sync::Notify,
}

fn text(s: &str) -> Arg {
    Arg { string_: s.to_owned(), ..Default::default() }
}
fn int(i: i32) -> Arg {
    Arg { int_: i, ..Default::default() }
}
fn float(f: f64) -> Arg {
    Arg { float_: f as f32, ..Default::default() }
}

impl Panel {
    async fn run_action(sh: &Shared, key: u32, args: Vec<Arg>) -> Result<()> {
        sh.send(id::EXECUTE_SERVICE, &enc(&proto::ExecuteServiceRequest { key, args })).await
    }

    /// Send what differs from what the board shows.
    async fn refresh(&self, sh: &Shared) -> Result<()> {
        let now = build(&sh.hub, &self.device, &sh.cfg.tiles, sh.cfg.screen_wake);
        let (room, slots) = {
            let mut g = self.sent.lock();
            let (old, valid) = &*g;
            let all = old.rev != now.rev;
            let room = all || (&old.room, &old.temperature, old.present) != (&now.room, &now.temperature, now.present);
            let slots: Vec<usize> =
                (0..now.tiles.len()).filter(|&i| all || !valid.get(i).copied().unwrap_or(false) || old.tiles.get(i) != now.tiles.get(i)).collect();
            *g = (now.clone(), vec![true; now.tiles.len()]);
            (room, slots)
        };
        if room {
            let args = vec![int(now.rev), int(now.tiles.len() as i32), text(&now.room), text(&now.temperature), int(now.present)];
            Self::run_action(sh, self.actions.room, args).await?;
        }
        for i in slots {
            let t = &now.tiles[i];
            let mut args = vec![int(now.rev), int(i as i32), text(t.icon), text(&t.name), int(t.look as i32), int(t.unit as i32)];
            args.extend([t.value, t.low, t.high, t.step, t.now].map(float));
            Self::run_action(sh, self.actions.tile, args).await?;
        }
        Ok(())
    }

    /// The answer to a spoken request. Spoken replies carry it too, but need a voice.
    pub(super) async fn reply(&self, sh: &Shared, answer: &str) -> Result<()> {
        let mut s: String = answer.trim().chars().take(MAX_REPLY).collect();
        if answer.trim().chars().count() > MAX_REPLY {
            s.push('…');
        }
        Self::run_action(sh, self.actions.reply, vec![text(&s)]).await
    }

    /// Something was done on the screen.
    async fn act(&self, sh: &Shared, e: &proto::HomeassistantActionRequest) -> Result<()> {
        let get = |k: &str| e.data.iter().find(|d| d.key == k).map(|d| d.value.as_str());
        let slot: usize = get("slot").and_then(|s| s.parse().ok()).ok_or_else(|| anyhow!("no slot"))?;
        let rev: i32 = get("rev").and_then(|s| s.parse().ok()).ok_or_else(|| anyhow!("no rev"))?;
        let t = {
            let mut g = self.sent.lock();
            if g.0.rev != rev {
                bail!("the tiles changed meanwhile");
            }
            // Whatever happens, the board gets the real state again.
            if let Some(v) = g.1.get_mut(slot) {
                *v = false;
            }
            g.0.tiles.get(slot).cloned().ok_or_else(|| anyhow!("no tile {slot}"))?
        };
        let domain = domain_of(&t.entity_id);
        let (service, data): (&str, Map<String, Value>) = match get("do") {
            Some("tap") if domain != "climate" => (service_for(domain), Map::new()),
            Some("set") => {
                let v: f64 = get("value").and_then(|s| s.parse().ok()).filter(|v: &f64| v.is_finite()).ok_or_else(|| anyhow!("no value"))?;
                let v = v.clamp(t.low, t.high);
                match (domain, t.unit) {
                    ("light" | "fan", Unit::Percent) if v < 1.0 => ("turn_off", Map::new()),
                    ("light", Unit::Percent) => ("turn_on", Map::from_iter([("brightness_pct".to_owned(), json!(v.round()))])),
                    ("fan", Unit::Percent) => ("set_percentage", Map::from_iter([("percentage".to_owned(), json!(v.round()))])),
                    ("climate", Unit::Degrees) => ("set_temperature", Map::from_iter([("temperature".to_owned(), json!((v * 10.0).round() / 10.0))])),
                    _ => bail!("{} cannot be adjusted", t.entity_id),
                }
            }
            other => bail!("unknown action {other:?}"),
        };
        // The room as it is now, not as it was when the tiles were sent.
        let area = sh.hub.registry.device(&self.device).and_then(|d| d.area_id);
        let who = Arc::new(Actor::new(principal(&sh.hub, &self.device, area)));
        sh.hub.call_service_by(Some(&who), domain, service, Target::entities([t.entity_id.as_str()]), data, Context::new()).await.map(|_| ())
    }
}

/// After connecting: show the room, then keep it current for as long as the returned task lives.
pub(super) async fn on_connected(sh: &Arc<Shared>, actions: Option<Actions>, device: String) -> Result<Option<AbortOnDrop>> {
    let Some(actions) = actions.filter(|_| sh.cfg.uses.screen) else { return Ok(None) };
    let panel = Arc::new(Panel { actions, device, sent: Mutex::default(), again: tokio::sync::Notify::new() });
    *sh.panel.lock() = Some(panel.clone());
    sh.send(id::SUBSCRIBE_HOMEASSISTANT_SERVICES, &[]).await?;
    let mut rx = sh.hub.bus.subscribe();
    panel.refresh(sh).await?;
    let me = Arc::downgrade(sh);
    Ok(Some(AbortOnDrop(tokio::spawn(async move {
        loop {
            let recheck = tokio::time::sleep(RECHECK);
            tokio::pin!(recheck);
            loop {
                tokio::select! {
                    ev = crate::core::bus::recv(&mut rx) => {
                        let Some(ev) = ev else { return };
                        let ours = ev.changed_entity_id().is_some_and(|e| {
                            let g = panel.sent.lock();
                            g.0.tiles.iter().any(|t| t.entity_id == e) || g.0.watch.iter().any(|w| w == e)
                        });
                        if ours {
                            tokio::time::sleep(SETTLE).await;
                            break;
                        }
                    }
                    () = panel.again.notified() => break,
                    () = &mut recheck => break,
                }
            }
            let Some(sh) = me.upgrade() else { return };
            if panel.refresh(&sh).await.is_err() {
                return;
            }
        }
    }))))
}

/// Screen message from the board. Returns false if `ty` is not one.
pub(super) fn handle(sh: &Arc<Shared>, ty: u16, data: &[u8]) -> bool {
    if ty != id::HOMEASSISTANT_ACTION {
        return false;
    }
    // Other events and every service call a board asks for are not followed.
    let Some(panel) = sh.panel.lock().clone() else { return true };
    let Ok(e) = proto::HomeassistantActionRequest::decode(data) else { return true };
    if !e.is_event || e.service != EVENT {
        return true;
    }
    let sh = sh.clone();
    // Not awaited: the connection must keep reading while a slow device answers.
    tokio::spawn(async move {
        if let Err(err) = panel.act(&sh, &e).await {
            tracing::info!("esphome {}: touch refused: {err:#}", sh.cfg.host);
        }
        panel.again.notify_one();
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(id: &str, st: &str, attrs: Value) -> State {
        let (h, _d) = crate::testkit::hub();
        h.set_state(id, st, attrs.as_object().cloned().unwrap().into_iter().collect(), Context::new());
        h.states.get(id).unwrap()
    }

    #[test]
    fn tiles_show_what_can_be_adjusted() {
        let t = |id: &str, st: &str, a: Value| tile(id, &state(id, st, a), "Living Room");
        let l = t("light.a", "on", json!({"friendly_name": "Living room lamp", "supported_color_modes": ["brightness"], "brightness": 178}));
        assert_eq!((l.name.as_str(), l.look, l.unit, l.value), ("Lamp", Look::On, Unit::Percent, 70.0));
        assert_eq!(t("light.b", "on", json!({"supported_color_modes": ["onoff"]})).unit, Unit::None);
        let heat = json!({"temperature": 22, "current_temperature": 21.5, "min_temp": 7, "max_temp": 28, "hvac_action": "heating"});
        let c = t("climate.z", "heat", heat.clone());
        assert_eq!((c.look, c.unit, c.value, c.low, c.high, c.now), (Look::On, Unit::Degrees, 22.0, 7.0, 28.0, 21.5));
        let mut idle = heat;
        idle["hvac_action"] = json!("idle");
        assert_eq!(t("climate.z", "heat", idle).look, Look::Waiting);
        assert_eq!(t("scene.film", "unknown", json!({})).look, Look::Run);
        assert_eq!(t("switch.s", "unavailable", json!({})).look, Look::Unavailable);
    }

    #[test]
    fn someone_in_the_room() {
        let (h, _d) = crate::testkit::hub();
        let ids: Vec<String> = ["binary_sensor.pir", "binary_sensor.occ", "binary_sensor.door"].map(str::to_owned).to_vec();
        let set = |id: &str, st: &str, class: &str| h.set_state(id, st, [("device_class".to_owned(), json!(class))].into_iter().collect(), Context::new());
        set("binary_sensor.door", "on", "door");
        assert_eq!(presence(&h, &ids), (-1, vec![]));
        set("binary_sensor.pir", "on", "motion");
        assert_eq!(presence(&h, &ids).0, 1);
        set("binary_sensor.occ", "off", "occupancy");
        assert_eq!(presence(&h, &ids), (0, vec!["binary_sensor.occ".to_owned()]), "the occupancy sensor knows better");
        set("binary_sensor.occ", "unavailable", "occupancy");
        assert_eq!(presence(&h, &ids).0, -1);
    }

    #[test]
    fn the_room_is_left_out_of_names() {
        let n = |name: &str, room: &str| short_name(&state("light.x", "on", json!({ "friendly_name": name })), "light.x", room);
        assert_eq!(n("Вітальня світло", "Вітальня"), "Світло");
        assert_eq!(n("Вітальня", "Вітальня"), "Вітальня");
        assert_eq!(n("Hallway lamp", "Hall"), "Hallway lamp");
        assert_eq!(n("Лампа", "Vi"), "Лампа");
        assert_eq!(n("Lamp", ""), "Lamp");
    }
}
