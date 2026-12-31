//! Touch panels: boards whose firmware declares Alfred's screen actions
//! (`firmware/esphome/screens/panel-lvgl.yaml`).
//!
//! The hub sends the devices of the board's room ([`ROOM`], then one [`TILE`] per slot), where they
//! are on the screen ([`LAYOUT`]), the weather and the temperature curve, and again whatever changed.
//! Firmware from before layouts has four tiles to a page and takes only the first two.
//! The board answers with the event [`EVENT`]: a slot and what was done to it,
//! never an entity, so it can only touch what it was sent; the call itself runs as the board's
//! own principal (restricted to its room), the same as its voice commands.

use super::layout::{Kind, Layout};
use super::outlook;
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
const RESULT: &str = "alfred_result";
const LAYOUT: &str = "alfred_layout";
const SCREEN: &str = "alfred_screen";
const WEATHER: &str = "alfred_weather";
const CURVE: &str = "alfred_curve";
const EVENT: &str = "esphome.alfred_panel";

/// What each action takes, in order. A board that declares anything else runs other firmware.
const ROOM_ARGS: &[&str] = &["rev", "count", "name", "temperature", "present"];
const TILE_ARGS: &[&str] = &["rev", "slot", "icon", "name", "state", "unit", "value", "low", "high", "step", "now"];
const REPLY_ARGS: &[&str] = &["words"];
const RESULT_ARGS: &[&str] = &["kind", "words", "icon", "name", "state", "unit", "value", "before"];
const LAYOUT_ARGS: &[&str] = &["blocks"];
const SCREEN_ARGS: &[&str] = &["dim_after", "dim_level", "off_after"];
const WEATHER_ARGS: &[&str] = &["sky", "temperature", "next", "when", "at", "days"];
const CURVE_ARGS: &[&str] = &["points", "at", "now", "next", "next_at", "from", "to"];

/// All of it, as the firmware must declare it.
#[cfg(test)]
pub const DECLARED: &[(&str, &[&str])] = &[
    (ROOM, ROOM_ARGS),
    (TILE, TILE_ARGS),
    (REPLY, REPLY_ARGS),
    (LAYOUT, LAYOUT_ARGS),
    (SCREEN, SCREEN_ARGS),
    (WEATHER, WEATHER_ARGS),
    (CURVE, CURVE_ARGS),
    (RESULT, RESULT_ARGS),
];

/// Devices a panel without a layout of its own shows.
pub const MAX_TILES: usize = 12;
/// Longest answer sent to a screen, in characters.
const MAX_REPLY: usize = 600;
/// A longer reply to a command says more than the device's card would.
const SHORT_REPLY: usize = 80;
/// Devices that tell their new state a moment after the command.
const SLOW_DEVICE: Duration = Duration::from_millis(600);
/// Several devices often change together (a scene): one round of updates for them.
const SETTLE: Duration = Duration::from_millis(80);
/// Rooms, names and new devices have no event of their own here.
const RECHECK: Duration = Duration::from_secs(10);
/// How often the weather and the curve are worked out again; sooner if there was nothing to show.
const OUTLOOK_EVERY: Duration = Duration::from_secs(5 * 60);
const OUTLOOK_RETRY: Duration = Duration::from_secs(20);

/// What a tile can be, in the order an automatic panel shows them.
pub const DOMAINS: &[&str] = &["light", "climate", "switch", "input_boolean", "fan", "cover", "scene", "script", "media_player"];

/// Service keys of the board's actions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Actions {
    room: u32,
    tile: u32,
    reply: u32,
    /// Shows what came of a request, not only the words.
    result: Option<u32>,
    more: Option<More>,
}

/// Actions of a board whose screen is a grid of blocks.
#[derive(Debug, Clone, Copy, PartialEq)]
struct More {
    layout: u32,
    screen: u32,
    weather: u32,
    curve: u32,
}

impl Actions {
    /// Its screen can be arranged.
    pub fn arranged(&self) -> bool {
        self.more.is_some()
    }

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
        let more = || {
            Some(More {
                layout: key(LAYOUT, LAYOUT_ARGS)?,
                screen: key(SCREEN, SCREEN_ARGS)?,
                weather: key(WEATHER, WEATHER_ARGS)?,
                curve: key(CURVE, CURVE_ARGS)?,
            })
        };
        Some(Self { room: key(ROOM, ROOM_ARGS)?, tile: key(TILE, TILE_ARGS)?, reply: key(REPLY, REPLY_ARGS)?, result: key(RESULT, RESULT_ARGS), more: more() })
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
            "media_player" => "media",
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
        "cover" => {
            if let Some(p) = st.attr_f64("current_position") {
                t.unit = Unit::Percent;
                t.value = p.round();
            }
        }
        "media_player" => {
            t.look = if matches!(st.state.as_str(), "off" | "idle" | "standby" | "paused") { Look::Off } else { Look::On };
            if let Some(v) = st.attr_f64("volume_level") {
                t.unit = Unit::Percent;
                t.value = (v * 100.0).round();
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

pub(super) fn domain_of(entity_id: &str) -> &str {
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
        "media_player" => "media_play_pause",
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
    /// Where they are ([`Layout::encode`]); empty for a board that cannot be told.
    layout: String,
    /// Sensors behind `present`: a change there matters at once.
    watch: Vec<String>,
}

/// What the board shows and when it stops doing so, from the entry's options.
#[derive(Debug, Clone, Default)]
pub(super) struct Wanted {
    /// Devices on the screen of a board without a layout; empty: what its room has.
    pub tiles: Vec<String>,
    /// `None`: Alfred lays it out.
    pub layout: Option<Layout>,
    /// Its screen stays on while someone is in the room.
    pub wake: bool,
    pub screen: Screen,
}

/// The screen when nobody uses it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Screen {
    pub dim_after_s: i32,
    pub dim_level: i32,
    /// 0: never.
    pub off_after_s: i32,
}

impl Default for Screen {
    fn default() -> Self {
        Self { dim_after_s: 60, dim_level: 6, off_after_s: 0 }
    }
}

/// The board's room: id, name, what is in it.
pub(super) fn room_of(hub: &Hub, device: &str) -> (Option<String>, String, Vec<String>) {
    let area = hub.registry.device(device).and_then(|d| d.area_id);
    let name = area.as_ref().and_then(|a| hub.registry.area(a)).map(|a| a.name).unwrap_or_default();
    let in_room = area.as_ref().map(|a| hub.registry.entities_in_area(a)).unwrap_or_default();
    (area, name, in_room)
}

/// The layout of a board nobody arranged. `chosen`: its devices; empty: what its room has.
pub(super) fn automatic_layout(hub: &Hub, device: &str, chosen: &[String]) -> Layout {
    let (area, _, in_room) = room_of(hub, device);
    let who = principal(hub, device, area);
    let ids = if chosen.is_empty() { automatic(hub, device, &in_room) } else { chosen.to_vec() };
    let ids: Vec<String> = ids.into_iter().filter(|e| usable(hub, &who, e) && hub.states.get(e).is_some()).take(MAX_TILES).collect();
    Layout::automatic(&ids, !hub.states.domain("weather").is_empty(), thermometer(hub, &in_room).is_some())
}

fn build(hub: &Hub, device: &str, want: &Wanted, arranged: bool) -> (Shown, Layout) {
    let (area, room, in_room) = room_of(hub, device);
    let who = principal(hub, device, area);
    let layout = want.layout.clone().filter(|_| arranged).unwrap_or_else(|| automatic_layout(hub, device, &want.tiles));
    let ids = layout.entities();
    let tiles: Vec<Tile> = ids.iter().filter(|e| usable(hub, &who, e)).filter_map(|e| hub.states.get(e).map(|s| tile(e, &s, &room))).collect();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    tiles.iter().for_each(|t| t.entity_id.hash(&mut h));
    // Positive, and never 0 (the board's "nothing yet").
    let rev = ((h.finish() & 0x3fff_ffff) as i32) | 1;
    let (present, watch) = if want.wake { presence(hub, &in_room) } else { (-1, vec![]) };
    let blocks = if arranged { layout.encode(&tiles.iter().map(|t| t.entity_id.as_str()).collect::<Vec<_>>()) } else { String::new() };
    (Shown { rev, temperature: room_temperature(hub, &in_room), room, present, tiles, layout: blocks, watch }, layout)
}

/// What the room has, main things first; not the board's own screen light, no settings.
fn automatic(hub: &Hub, device: &str, in_room: &[String]) -> Vec<String> {
    let rank = |e: &str| DOMAINS.iter().position(|d| *d == domain_of(e));
    let mut ids: Vec<(usize, String, String)> = in_room
        .iter()
        // Scripts and music are not on the wall until someone puts them there.
        .filter(|e| !matches!(domain_of(e), "script" | "media_player"))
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

/// What measures the room: a sensor, or its thermostat.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Thermometer {
    pub entity_id: String,
}

impl Thermometer {
    /// The temperature in a state or a record of it.
    pub fn value(&self, state: &str, attributes: &Map<String, Value>) -> Option<f64> {
        match domain_of(&self.entity_id) {
            "climate" => attributes.get("current_temperature").and_then(Value::as_f64),
            _ => state.parse().ok(),
        }
        .filter(|t: &f64| t.is_finite())
    }
    pub fn read(&self, st: &State) -> Option<f64> {
        self.value(&st.state, &st.attributes)
    }
}

fn thermometer(hub: &Hub, in_room: &[String]) -> Option<Thermometer> {
    let states = || in_room.iter().filter_map(|e| hub.states.get(e)).filter(|s| !s.is_unavailable() && !s.attributes.contains_key("entity_category"));
    let sensor = states()
        .filter(|s| domain_of(&s.entity_id) == "sensor" && s.attributes.get("device_class").is_some_and(|c| c == "temperature") && s.as_f64().is_some())
        .min_by(|a, b| a.entity_id.cmp(&b.entity_id));
    let found = sensor.or_else(|| states().find(|s| domain_of(&s.entity_id) == "climate" && s.attr_f64("current_temperature").is_some()))?;
    Some(Thermometer { entity_id: found.entity_id })
}

pub(super) fn room_temperature(hub: &Hub, in_room: &[String]) -> String {
    let t = thermometer(hub, in_room).and_then(|t| t.read(&hub.states.get(&t.entity_id)?));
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
    /// The layout on the board now, and a sign that it changed.
    layout: Mutex<Layout>,
    arranged: tokio::sync::Notify,
    /// The room's devices when somebody began to speak.
    before: Mutex<Vec<Tile>>,
}

fn shorten(words: &str) -> String {
    let words = words.trim();
    match words.char_indices().nth(MAX_REPLY) {
        Some((end, _)) => format!("{}…", &words[..end]),
        None => words.to_owned(),
    }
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
        let (now, layout) = build(&sh.hub, &self.device, &sh.cfg.panel, self.actions.arranged());
        let (room, blocks, slots) = {
            let mut g = self.sent.lock();
            let (old, valid) = &*g;
            let all = old.rev != now.rev;
            let room = all || (&old.room, &old.temperature, old.present) != (&now.room, &now.temperature, now.present);
            let slots: Vec<usize> =
                (0..now.tiles.len()).filter(|&i| all || !valid.get(i).copied().unwrap_or(false) || old.tiles.get(i) != now.tiles.get(i)).collect();
            let blocks = old.layout != now.layout;
            *g = (now.clone(), vec![true; now.tiles.len()]);
            (room, blocks, slots)
        };
        if room {
            let args = vec![int(now.rev), int(now.tiles.len() as i32), text(&now.room), text(&now.temperature), int(now.present)];
            Self::run_action(sh, self.actions.room, args).await?;
        }
        if let Some(more) = self.actions.more.filter(|_| blocks) {
            Self::run_action(sh, more.layout, vec![text(&now.layout)]).await?;
            *self.layout.lock() = layout;
            self.arranged.notify_one();
        }
        for i in slots {
            let t = &now.tiles[i];
            let mut args = vec![int(now.rev), int(i as i32), text(t.icon), text(&t.name), int(t.look as i32), int(t.unit as i32)];
            args.extend([t.value, t.low, t.high, t.step, t.now].map(float));
            Self::run_action(sh, self.actions.tile, args).await?;
        }
        Ok(())
    }

    /// Keeps the weather and the curve current, if the board shows them.
    async fn follow_outlook(&self, sh: &Shared, more: More) -> Result<()> {
        let (mut weather, mut curve) = (None, None);
        loop {
            let layout = self.layout.lock().clone();
            let (wants_weather, wants_curve) = (layout.has(&[Kind::Weather, Kind::Days]), layout.has(&[Kind::Curve]));
            let mut missing = false;
            if wants_weather {
                let now = outlook::read_weather(&sh.hub).await;
                missing |= now.is_none();
                // Not blank at once: a weather service may be away for a moment.
                if let Some(w) = now.filter(|w| weather.as_ref() != Some(w)) {
                    let args = vec![text(&w.sky), text(&w.temperature), text(&w.next), int(w.when as i32), text(&w.at), text(&w.days)];
                    Self::run_action(sh, more.weather, args).await?;
                    weather = Some(w);
                }
            }
            if wants_curve {
                let (area, _, in_room) = room_of(&sh.hub, &self.device);
                let now = match (area, thermometer(&sh.hub, &in_room)) {
                    (Some(a), Some(t)) => outlook::read_curve(&sh.hub, &a, t).await,
                    _ => None,
                };
                missing |= now.is_none();
                // Another room without a thermometer: not the old room's curve.
                let c = now.unwrap_or_default();
                if curve.as_ref() != Some(&c) {
                    let args = vec![text(&c.points), int(c.at), text(&c.now), text(&c.next), text(&c.next_at), text(&c.from), text(&c.to)];
                    Self::run_action(sh, more.curve, args).await?;
                    curve = Some(c);
                }
            }
            tokio::select! {
                () = self.arranged.notified() => {}
                () = tokio::time::sleep(if missing { OUTLOOK_RETRY } else { OUTLOOK_EVERY }) => {}
            }
        }
    }

    /// The answer to a spoken request. Spoken replies carry it too, but need a voice.
    pub(super) async fn reply(&self, sh: &Shared, answer: &str) -> Result<()> {
        Self::run_action(sh, self.actions.reply, vec![text(&shorten(answer))]).await
    }

    /// Somebody begins to speak: how the room's devices are now.
    pub(super) fn listen(&self, hub: &Hub) {
        if self.actions.result.is_none() {
            return;
        }
        let (area, room, in_room) = room_of(hub, &self.device);
        let who = principal(hub, &self.device, area);
        *self.before.lock() = in_room.iter().filter(|e| usable(hub, &who, e)).filter_map(|e| hub.states.get(e).map(|s| tile(e, &s, &room))).collect();
    }

    /// The end of a spoken request (`response` of the pipeline's `intent-end`): what was done and
    /// to which device, or the words.
    pub(super) async fn result(&self, sh: &Shared, response: &Value) -> Result<()> {
        let Some(words) = response["speech"]["plain"]["speech"].as_str() else { return Ok(()) };
        match self.actions.result {
            Some(action) => Self::run_action(sh, action, self.told(&sh.hub, response, &shorten(words)).await).await,
            None => self.reply(sh, words).await,
        }
    }

    /// Arguments of [`RESULT`].
    async fn told(&self, hub: &Hub, response: &Value, words: &str) -> Vec<Arg> {
        let kind = match (response["response_type"].as_str(), response["data"]["code"].as_str()) {
            (Some("action_done"), _) => "done",
            (Some("error"), Some("no_intent_match")) => "unknown",
            (Some("error"), _) => "failed",
            _ => "answer",
        };
        let ids: Vec<&str> = response["data"]["success"].as_array().into_iter().flatten().filter_map(|e| e["id"].as_str()).collect();
        let card = match ids[..] {
            [id] if kind == "done" && words.chars().count() <= SHORT_REPLY => self.card(hub, id).await,
            _ => None,
        };
        let (icon, name, look, unit, value, before) = match &card {
            Some((t, before)) => (t.icon, t.name.as_str(), t.look as i32, t.unit as i32, t.value, before.unwrap_or(UNKNOWN)),
            None => ("", "", 0, 0, 0.0, UNKNOWN),
        };
        vec![text(kind), text(words), text(icon), text(name), int(look), int(unit), float(value), float(before)]
    }

    /// The device a command was about, and its number before if that is what changed. `None`: not
    /// one a panel shows, or it does not (yet) tell anything new; then the words say it better.
    async fn card(&self, hub: &Hub, id: &str) -> Option<(Tile, Option<f64>)> {
        let old = self.before.lock().iter().find(|t| t.entity_id == id).cloned()?;
        let (_, room, _) = room_of(hub, &self.device);
        let until = tokio::time::Instant::now() + SLOW_DEVICE;
        loop {
            let t = tile(id, &hub.states.get(id)?, &room);
            if t.look == Look::Run || (t.look, t.value) != (old.look, old.value) {
                let was_on = |t: &Tile| domain_of(id) == "climate" || t.look == Look::On;
                let number = t.unit != Unit::None && t.unit == old.unit && t.value != old.value && was_on(&old) && was_on(&t);
                return Some((t, number.then_some(old.value)));
            }
            if tokio::time::Instant::now() >= until {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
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
                    ("cover", Unit::Percent) => ("set_cover_position", Map::from_iter([("position".to_owned(), json!(v.round()))])),
                    ("media_player", Unit::Percent) => ("volume_set", Map::from_iter([("volume_level".to_owned(), json!(v.round() / 100.0))])),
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
    let panel = Arc::new(Panel {
        actions,
        device,
        sent: Mutex::default(),
        again: Default::default(),
        layout: Mutex::default(),
        arranged: Default::default(),
        before: Mutex::default(),
    });
    *sh.panel.lock() = Some(panel.clone());
    sh.send(id::SUBSCRIBE_HOMEASSISTANT_SERVICES, &[]).await?;
    let mut rx = sh.hub.bus.subscribe();
    if let Some(more) = actions.more {
        let s = sh.cfg.panel.screen;
        Panel::run_action(sh, more.screen, vec![int(s.dim_after_s), int(s.dim_level), int(s.off_after_s)]).await?;
    }
    panel.refresh(sh).await?;
    let me = Arc::downgrade(sh);
    let outlook = actions.more.map(|more| {
        let (panel, me) = (panel.clone(), me.clone());
        AbortOnDrop(tokio::spawn(async move {
            let Some(sh) = me.upgrade() else { return };
            // Ends with an error once the connection is gone.
            let _ = panel.follow_outlook(&sh, more).await;
        }))
    });
    Ok(Some(AbortOnDrop(tokio::spawn(async move {
        let _outlook = outlook;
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

    /// The firmware in this repository declares what is sent to it, in this order.
    #[test]
    fn the_firmware_matches() {
        let yaml = include_str!("../../../../../firmware/esphome/screens/panel-lvgl.yaml");
        for (name, args) in DECLARED {
            let after = yaml
                .split(&format!("- action: {name} "))
                .nth(1)
                .or_else(|| yaml.split(&format!("- action: {name}\n")).nth(1))
                .unwrap_or_else(|| panic!("{name}"));
            let vars = after.split("variables: {").nth(1).unwrap().split('}').next().unwrap();
            let names: Vec<&str> = vars.split(',').map(|v| v.split(':').next().unwrap().trim()).collect();
            assert_eq!(names, *args, "{name}");
        }
    }

    #[test]
    fn sliders_for_blinds_and_volume() {
        let c = tile("cover.b", &state("cover.b", "open", json!({"current_position": 60})), "");
        assert_eq!((c.look, c.unit, c.value), (Look::On, Unit::Percent, 60.0));
        assert_eq!(tile("cover.b", &state("cover.b", "open", json!({})), "").unit, Unit::None);
        let m = tile("media_player.m", &state("media_player.m", "playing", json!({"volume_level": 0.35})), "");
        assert_eq!((m.icon, m.look, m.unit, m.value), ("media", Look::On, Unit::Percent, 35.0));
        assert_eq!(tile("media_player.m", &state("media_player.m", "paused", json!({})), "").look, Look::Off);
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

    #[tokio::test]
    async fn what_came_of_a_request() {
        let (h, _d) = crate::testkit::hub();
        let kitchen = h.registry.ensure_area("Kitchen").id;
        let add = |name: &str, domain: &str, st: &str, a: Value| {
            let e = h.register_entity("test", Some(&format!("{domain}{name}")), domain, name, None, Some("Kitchen"), None);
            h.registry.update_entity(&e, |x| x.area_id = Some(kitchen.clone()));
            h.set_state(&e, st, a.as_object().cloned().unwrap(), Context::new());
            e
        };
        let dims = |b: f64| json!({ "friendly_name": "Kitchen Lamp", "supported_color_modes": ["brightness"], "brightness": b });
        let lamp = add("Lamp", "light", "off", dims(0.0));
        let heat = |t: f64| json!({ "friendly_name": "Heating", "temperature": t });
        let heating = add("Heating", "climate", "heat", heat(20.5));
        let lock = add("Lock", "lock", "locked", json!({ "friendly_name": "Lock" }));
        let mut device = crate::core::registry::Device { id: "board".into(), ..Default::default() };
        device.area_id = Some(kitchen.clone());
        h.registry.upsert_device(device);

        let actions = Actions { room: 1, tile: 2, reply: 3, result: Some(4), more: None };
        let panel = Panel {
            actions,
            device: "board".into(),
            sent: Mutex::default(),
            again: Default::default(),
            layout: Mutex::default(),
            arranged: Default::default(),
            before: Mutex::default(),
        };
        let done =
            |ids: &[&String]| json!({ "response_type": "action_done", "data": { "success": ids.iter().map(|i| json!({ "id": i })).collect::<Vec<_>>() } });
        let told = async |r: Value, words: &str| {
            let a = panel.told(&h, &r, words).await;
            (a[0].string_.clone(), a[1].string_.clone(), a[2].string_.clone(), a[3].string_.clone(), a[4].int_, a[6].float_, a[7].float_)
        };
        let words_only = |kind: &str| (kind.to_owned(), "Words".to_owned(), String::new(), String::new(), 0, 0.0, UNKNOWN as f32);

        // Switched on: the device, without a number to compare.
        panel.listen(&h);
        h.set_state(&lamp, "on", dims(178.0).as_object().cloned().unwrap(), Context::new());
        assert_eq!(told(done(&[&lamp]), "Words").await, ("done".into(), "Words".into(), "light".into(), "Lamp".into(), 1, 70.0, UNKNOWN as f32));
        // Dimmed, and a new temperature: also what it was.
        panel.listen(&h);
        h.set_state(&lamp, "on", dims(102.0).as_object().cloned().unwrap(), Context::new());
        h.set_state(&heating, "heat", heat(22.0).as_object().cloned().unwrap(), Context::new());
        assert_eq!(told(done(&[&lamp]), "Words").await.6, 70.0);
        let t = told(done(&[&heating]), "Words").await;
        assert_eq!((t.2.as_str(), t.5, t.6), ("climate", 22.0, 20.5));
        // Nothing new to tell, several devices, one a panel does not show, a long reply: the words.
        panel.listen(&h);
        assert_eq!(told(done(&[&lamp]), "Words").await, words_only("done"));
        assert_eq!(told(done(&[&lamp, &heating]), "Words").await, words_only("done"));
        assert_eq!(told(done(&[&lock]), "Words").await, words_only("done"));
        h.set_state(&lamp, "off", dims(0.0).as_object().cloned().unwrap(), Context::new());
        assert_eq!(told(done(&[&lamp]), &"long ".repeat(30)).await.2, "");
        // The device answers a moment later.
        panel.listen(&h);
        let (hub, id, on) = (h.clone(), lamp.clone(), dims(255.0).as_object().cloned().unwrap());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            hub.set_state(&id, "on", on, Context::new());
        });
        assert_eq!(told(done(&[&lamp]), "Words").await.4, 1);

        for (code, kind) in [("no_intent_match", "unknown"), ("failed_to_handle", "failed")] {
            assert_eq!(told(json!({ "response_type": "error", "data": { "code": code } }), "Words").await, words_only(kind));
        }
        assert_eq!(told(json!({ "response_type": "query_answer", "data": {} }), "Words").await, words_only("answer"));
    }
}
