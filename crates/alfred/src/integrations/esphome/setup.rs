//! Adding a board: connect to it for real, then ask what Alfred should use it for.
//!
//! Steps: `user` (address + key, tested against the board) → `features` (a switch per ability the
//! board reports, and one room). The options flow shows `features` again for an added board.
//! An absent switch counts as on, so entries from before this flow keep working as they did.

use super::layout::{Layout, Wrong};
use super::{open, pairing, panel, proto::va_feature, Config, Info};
use crate::core::{slugify, Hub};
use crate::flows::{schema_with_defaults, sub_schema, FlowCtx, FlowResult};
use crate::i18n::Msg;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

/// The whole test: a board that answers takes well under a second.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// Marks a room that does not exist yet in the room list (area ids have no `:`).
const NEW_ROOM: &str = "new:";

/// Which abilities Alfred uses (entry options of the same names).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Use {
    pub presence: bool,
    pub voice: bool,
    pub bluetooth: bool,
    /// Device tiles on its touch screen.
    pub screen: bool,
    /// Everything else the board has: sensors, switches, lights…
    pub entities: bool,
}

impl Default for Use {
    fn default() -> Self {
        Self { presence: true, voice: true, bluetooth: true, screen: true, entities: true }
    }
}

/// What a board can do, from its own description.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Abilities {
    pub presence: bool,
    pub voice: bool,
    pub bluetooth: bool,
    pub screen: bool,
    pub entities: bool,
}

/// The movement score of a Wi-Fi sensing board (the same rule as `wifi_sensing`'s discovery).
fn is_movement(i: &Info) -> bool {
    matches!(i, Info::Sensor(_)) && (i.name().to_lowercase().contains("movement") || i.object_id().contains("movement"))
}

/// Entities that belong to movement detection: the score, its on/off twin, the calibration button.
pub(super) fn is_presence(i: &Info) -> bool {
    let name = i.name().to_lowercase();
    match i {
        Info::Sensor(_) => is_movement(i),
        Info::BinarySensor(_) => name.contains("motion"),
        Info::Button(_) => name.contains("recalibrate"),
        _ => false,
    }
}

impl Abilities {
    pub fn of(dev: &super::DeviceInfoResponse, list: &[Info], actions: &[super::ListEntitiesServicesResponse]) -> Self {
        let presence = list.iter().any(is_movement);
        let voice = va_feature::VOICE_ASSISTANT | va_feature::API_AUDIO;
        Self {
            presence,
            voice: dev.voice_assistant_feature_flags & voice == voice,
            bluetooth: dev.bluetooth_proxy_feature_flags & super::ble_proxy::feature::PASSIVE_SCAN != 0,
            screen: panel::Actions::of(actions).is_some(),
            entities: list.iter().any(|i| !(presence && is_presence(i))),
        }
    }
    /// Option names of what the board can do, in the order shown.
    fn names(self) -> Vec<&'static str> {
        [("presence", self.presence), ("screen", self.screen), ("voice", self.voice), ("bluetooth", self.bluetooth), ("entities", self.entities)]
            .into_iter()
            .filter_map(|(n, on)| on.then_some(n))
            .collect()
    }
}

/// The switches and the room.
fn feature_props() -> Map<String, Value> {
    let v = json!({
        "presence": { "type": "boolean", "title": "Detect movement in the room", "description": "Notices people moving by how they disturb Wi-Fi. Not someone sitting still.", "default": true },
        "screen": { "type": "boolean", "title": "Control the room from its screen", "description": "Anyone at the board can use these devices. Only those of its room, never locks or garage doors.", "default": true },
        "tiles": { "type": "array", "title": "Devices on the screen", "description": "Up to 12 from its room, in this order. Empty: Alfred picks them.", "format": "entities", "x-domains": panel::DOMAINS, "x-visible": { "screen": [true] } },
        "screen_wake": { "type": "boolean", "title": "Keep the screen on while someone is in the room", "description": "Needs a presence or motion sensor in the room. Otherwise the screen dims when nobody touches it.", "default": false, "x-visible": { "screen": [true] } },
        "layout": { "type": "object", "title": "Screen", "description": "Drag blocks to arrange them, drag a corner to resize. Only devices of its room.", "format": "panel-layout", "x-domains": panel::DOMAINS, "x-visible": { "screen": [true] } },
        "dim_after": { "type": "number", "title": "Dim after (minutes)", "description": "When nobody touches it.", "minimum": 0.2, "maximum": 1440, "default": 1, "x-visible": { "screen": [true] } },
        "dim_level": { "type": "integer", "title": "Brightness when dimmed (%)", "minimum": 1, "maximum": 100, "default": 6, "x-visible": { "screen": [true] } },
        "off_after": { "type": "number", "title": "Turn off after (minutes)", "description": "0: never. A touch turns it on again.", "minimum": 0, "maximum": 1440, "default": 0, "x-above": "dim_after", "x-visible": { "screen": [true] } },
        "voice": { "type": "boolean", "title": "Listen for voice commands", "description": "Uses the board's microphone. It controls only the devices of its room.", "default": true },
        "bluetooth": { "type": "boolean", "title": "Extend Bluetooth range", "description": "Passes on Bluetooth sensors near the board.", "default": true },
        "entities": { "type": "boolean", "title": "Use its other sensors and controls", "default": true },
        "area": { "type": "string", "title": "Room" }
    });
    v.as_object().cloned().unwrap_or_default()
}

/// The board a flow talks to, kept between the steps (`ctx.context.board`).
struct Board {
    mac: String,
    name: String,
    suggested_area: String,
    can: Abilities,
    /// Its screen can be arranged (firmware with blocks).
    arranged: bool,
    /// It has no key yet: Alfred gives it one when it is added.
    takes_key: bool,
    /// Runs Alfred's own firmware, which has no name of its own.
    nameless: bool,
}

impl Board {
    fn save(&self) -> Value {
        json!({ "mac": self.mac, "name": self.name, "area": self.suggested_area, "can": self.can.names(), "arranged": self.arranged, "takes_key": self.takes_key, "nameless": self.nameless })
    }
    fn load(ctx: &FlowCtx) -> Result<Self> {
        let b = ctx.context.get("board").ok_or_else(|| anyhow!("the board was not tested yet"))?;
        let s = |k: &str| b[k].as_str().unwrap_or_default().to_owned();
        let has = |n: &str| b["can"].as_array().is_some_and(|l| l.iter().any(|x| x == n));
        Ok(Self {
            mac: s("mac"),
            name: s("name"),
            suggested_area: s("area"),
            can: Abilities { presence: has("presence"), voice: has("voice"), bluetooth: has("bluetooth"), screen: has("screen"), entities: has("entities") },
            arranged: b["arranged"] == true,
            takes_key: b["takes_key"] == true,
            nameless: b["nameless"] == true,
        })
    }
    fn device_id(&self) -> String {
        format!("esphome_{}", slugify(&self.mac))
    }
}

/// The board at `cfg`, and its key if Alfred gave it one before and `cfg` has none.
async fn probe(hub: &Hub, cfg: &Config) -> Result<(Board, Option<String>)> {
    let work = async {
        let (opened, key) = match open(cfg).await {
            Err(e) if cfg.psk.is_none() && format!("{e:#}").contains("requires encryption") => pairing::open_known(hub, cfg).await.ok_or(e)?,
            r => (r?, None),
        };
        let super::Opened { dev, list, actions, .. } = opened;
        let name = [&dev.friendly_name, &dev.name, &cfg.host].into_iter().find(|n| !n.trim().is_empty()).cloned().unwrap_or_default();
        let board = Board {
            mac: super::board_mac(&dev, cfg),
            name,
            can: Abilities::of(&dev, &list, &actions),
            arranged: panel::Actions::of(&actions).is_some_and(|a| a.arranged()),
            takes_key: dev.takes_key,
            nameless: super::firmware::id_of(&dev).is_some(),
            suggested_area: dev.suggested_area,
        };
        Ok((board, key))
    };
    tokio::time::timeout(PROBE_TIMEOUT, work).await.map_err(|_| anyhow!("no answer"))?
}

/// The form field and message for a failed test.
fn explain(e: &anyhow::Error, host: &str) -> (&'static str, Msg) {
    let text = format!("{e:#}");
    let has = |s: &str| text.contains(s);
    if has("requires encryption") {
        ("encryption_key", Msg::new("flows.esphome.key_needed"))
    } else if has("base64") {
        ("encryption_key", Msg::new("flows.esphome.key_format"))
    } else if has("wrong encryption key") || has("handshake rejected") {
        ("encryption_key", Msg::new("flows.esphome.key_wrong"))
    } else if has("does not use encryption") {
        ("encryption_key", Msg::new("flows.esphome.key_not_used"))
    } else if has("invalid password") {
        ("password", Msg::new("flows.esphome.password_wrong"))
    } else {
        ("host", Msg::new("flows.esphome.unreachable").p("host", host.to_owned()).p("error", text))
    }
}

fn address_form(schema: &Value, values: &Map<String, Value>, old_login: bool) -> FlowResult {
    let mut keys = vec!["host".to_owned(), "port".into(), "encryption_key".into()];
    if old_login {
        keys.push("password".into());
    }
    let shown: Map<String, Value> =
        values.iter().filter(|(k, _)| !matches!(k.as_str(), "encryption_key" | "password")).map(|(k, v)| (k.clone(), v.clone())).collect();
    FlowResult::form("user", schema_with_defaults(&sub_schema(schema, &keys), &shown))
        .with_title_msg(Msg::new("flows.esphome.connect"))
        .with_msg(Msg::new("flows.esphome.user"))
        .steps(2)
}

/// "Did you erase it?", before a board that is already added gets a new key.
fn repair_form(name: &str) -> FlowResult {
    FlowResult::form("repair", json!({ "type": "object", "properties": {} }))
        .with_title_msg(Msg::new("flows.esphome.repair_title"))
        .with_msg(Msg::new("flows.esphome.repair").p("name", name.to_owned()))
        .last_step()
}

fn impostor(name: &str) -> FlowResult {
    FlowResult::abort("already_configured").with_msg(Msg::new("flows.esphome.impostor").p("name", name.to_owned()))
}

/// Switches for what the board can do, and the room. `now`: values of an added board.
fn features_form(hub: &Hub, board: &Board, step_id: &str, now: Option<&Map<String, Value>>) -> FlowResult {
    let mut props = Map::new();
    let all = feature_props();
    if board.nameless && now.is_none() {
        props.insert("name".into(), json!({ "type": "string", "title": "Name", "default": board.name }));
    }
    for n in board.can.names() {
        let mut p = all[n].clone();
        // A microphone is used only when asked for.
        let on = now.map_or(n != "voice", |o| o.get(n).and_then(Value::as_bool).unwrap_or(true));
        p["default"] = json!(on);
        props.insert(n.into(), p);
        // Which devices: once the board is added and its room is known.
        if let ("screen", Some(o)) = (n, now) {
            if board.arranged {
                let id = board.device_id();
                let mut p = all["layout"].clone();
                // Devices picked before there were layouts stay on the screen.
                let picked = tiles_of(o);
                let kept = o.get("layout").filter(|l| !l.is_null()).cloned();
                p["default"] = kept.or_else(|| (!picked.is_empty()).then(|| json!(panel::automatic_layout(hub, &id, &picked)))).unwrap_or(Value::Null);
                p["x-automatic"] = json!(panel::automatic_layout(hub, &id, &[]));
                props.insert("layout".into(), p);
            } else {
                let mut p = all["tiles"].clone();
                p["default"] = json!(tiles_of(o));
                props.insert("tiles".into(), p);
            }
            if board.arranged {
                for k in ["dim_after", "dim_level", "off_after"] {
                    let mut p = all[k].clone();
                    if let Some(v) = o.get(k).filter(|v| v.is_number()) {
                        p["default"] = v.clone();
                    }
                    props.insert(k.into(), p);
                }
            }
            let mut p = all["screen_wake"].clone();
            p["default"] = json!(o.get("screen_wake") == Some(&json!(true)));
            props.insert("screen_wake".into(), p);
        }
    }
    let device = hub.registry.device(&board.device_id());
    // By id: two rooms may have the same name.
    let mut rooms: Vec<(String, String)> = hub.registry.areas().into_iter().map(|a| (a.id, a.name)).collect();
    rooms.sort_by_key(|(_, n)| n.to_lowercase());
    let mut room = device.and_then(|d| d.area_id).filter(|a| rooms.iter().any(|(id, _)| id == a));
    if room.is_none() && now.is_none() && !board.suggested_area.is_empty() {
        let id = hub.registry.area_by_name(&board.suggested_area).map(|a| a.id).unwrap_or_else(|| {
            let id = format!("{NEW_ROOM}{}", board.suggested_area);
            rooms.insert(0, (id.clone(), board.suggested_area.clone()));
            id
        });
        room = Some(id);
    }
    if !rooms.is_empty() {
        let mut p = all["area"].clone();
        let (ids, names): (Vec<_>, Vec<_>) = rooms.into_iter().unzip();
        p["enum"] = json!(ids);
        p["enumNames"] = json!(names);
        if let Some(r) = room {
            p["default"] = json!(r);
        }
        props.insert("area".into(), p);
    }
    let msg = if board.can == Abilities::default() { "flows.esphome.nothing" } else { "flows.esphome.features" };
    FlowResult::form(step_id, json!({ "type": "object", "properties": props })).with_msg(Msg::new(msg).p("name", board.name.clone())).last_step()
}

/// The switches as entry options. An ability the board lacks is left out, so it is used once new
/// firmware brings it; except the microphone, which always waits for a yes.
fn chosen(board: &Board, input: &Map<String, Value>) -> Map<String, Value> {
    let can = board.can.names();
    let mut out: Map<String, Value> = can.iter().map(|n| ((*n).to_owned(), json!(input.get(*n) == Some(&json!(true))))).collect();
    out.entry("voice").or_insert(json!(false));
    if board.can.screen {
        out.insert("tiles".into(), json!(if board.arranged { vec![] } else { tiles_of(input) }));
        if board.arranged {
            out.extend(["layout", "dim_after", "dim_level", "off_after"].into_iter().filter_map(|k| Some((k.to_owned(), input.get(k)?.clone()))));
        }
        out.insert("screen_wake".into(), json!(input.get("screen_wake") == Some(&json!(true))));
    }
    out
}

/// The devices picked for the screen (a list, or text with commas).
pub(super) fn tiles_of(o: &Map<String, Value>) -> Vec<String> {
    let mut ids: Vec<String> = match o.get("tiles") {
        Some(Value::Array(l)) => l.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        Some(Value::String(s)) => s.split(',').map(|e| e.trim().to_owned()).collect(),
        _ => vec![],
    };
    let mut seen = std::collections::HashSet::new();
    ids.retain(|e| !e.is_empty() && seen.insert(e.clone()));
    ids
}

/// When the screen dims and goes off; `None`: off is not later than dim.
pub(super) fn screen_of(o: &Map<String, Value>) -> Option<panel::Screen> {
    let d = panel::Screen::default();
    let seconds = |k: &str, or: i32| o.get(k).and_then(Value::as_f64).filter(|m| m.is_finite()).map_or(or, |m| (m.clamp(0.0, 1440.0) * 60.0).round() as i32);
    let level = o.get("dim_level").and_then(Value::as_f64).map_or(d.dim_level, |l| l.clamp(1.0, 100.0).round() as i32);
    let s = panel::Screen { dim_after_s: seconds("dim_after", d.dim_after_s).max(5), dim_level: level, off_after_s: seconds("off_after", d.off_after_s) };
    (s.off_after_s == 0 || s.off_after_s > s.dim_after_s).then_some(s)
}

/// What is wrong with the screen's settings: the field and why.
fn screen_error(hub: &Hub, board: &Board, input: &Map<String, Value>, data: &Map<String, Value>) -> Option<(&'static str, Msg)> {
    let name = |e: &String| hub.states.get(e).and_then(|s| Some(s.attributes.get("friendly_name")?.as_str()?.to_owned())).unwrap_or_else(|| e.clone());
    let mut field = "tiles";
    let mut ids = tiles_of(data);
    if board.arranged {
        field = "layout";
        ids = match Layout::of(data.get("layout")) {
            Ok(l) => l.map(|l| l.entities()).unwrap_or_default(),
            Err(Wrong::NoDevice) => return Some((field, Msg::new("flows.esphome.layout_device"))),
            Err(Wrong::NoSlider(e)) => return Some((field, Msg::new("flows.esphome.layout_slider").p("name", name(&e)))),
            Err(Wrong::Shape) => return Some((field, Msg::new("flows.esphome.layout_wrong"))),
        };
        if screen_of(data).is_none() {
            return Some(("off_after", Msg::new("flows.esphome.off_before_dim")));
        }
    } else if ids.len() > panel::MAX_TILES {
        return Some((field, Msg::new("flows.esphome.tiles_many").p("max", panel::MAX_TILES.to_string())));
    }
    let wrong = panel::not_usable(hub, &board.device_id(), room_of(hub, input), &ids);
    (!wrong.is_empty()).then(|| (field, Msg::new("flows.esphome.tiles_room").p("names", wrong.iter().map(name).collect::<Vec<_>>().join(", "))))
}

/// Put a known board in the room `area` (none: no room). A new one gets it when it first connects.
fn set_room(hub: &Hub, board: &Board, area: Option<String>) {
    let id = board.device_id();
    let Some(device) = hub.registry.device(&id) else { return };
    if device.area_id == area {
        return;
    }
    hub.registry.update_device(&id, |d| d.area_id = area);
    if let Some(rt) = crate::integrations::wifi_sensing::runtime() {
        rt.follow_device_room(&id);
    }
}

/// Area id of the picked room; the one named in the firmware is created now.
fn room_of(hub: &Hub, input: &Map<String, Value>) -> Option<String> {
    let picked = input.get("area").and_then(Value::as_str)?;
    match picked.strip_prefix(NEW_ROOM) {
        Some(name) => Some(hub.registry.ensure_area(name).id),
        None => hub.registry.area(picked).map(|a| a.id),
    }
}

pub(super) async fn step(schema: &Value, ctx: &mut FlowCtx, step_id: &str, input: Option<Map<String, Value>>) -> Result<FlowResult> {
    match (step_id, input) {
        ("user", None) => Ok(address_form(schema, &ctx.discovery, false)),
        ("user", Some(input)) => {
            let old_login = input.contains_key("password");
            let host = input.get("host").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
            let cfg = match Config::from_options(&input) {
                Ok(c) => c,
                Err(e) if format!("{e:#}").contains("encryption key") => {
                    return Ok(address_form(schema, &input, old_login).with_error_msg("encryption_key", Msg::new("flows.esphome.key_format")))
                }
                Err(_) => return Ok(address_form(schema, &input, old_login).with_error_msg("host", Msg::new("flows.esphome.host_invalid"))),
            };
            let (board, key) = match probe(&ctx.hub, &cfg).await {
                Ok(b) => b,
                Err(e) => {
                    let (field, msg) = explain(&e, &host);
                    return Ok(address_form(schema, &input, old_login || field == "password").with_error_msg(field, msg));
                }
            };
            // One of ours, erased and installed again? Or something that says so: ask first.
            let before = ctx.existing.iter().find(|e| {
                let has = |k: &str| e.options.get(k).and_then(Value::as_str).filter(|v| !v.is_empty());
                board.takes_key && has("mac") == Some(board.mac.as_str()) && has("encryption_key").is_some()
            });
            if let Some(e) = before {
                let (id, title) = (e.entry_id.clone(), e.title.clone());
                if pairing::answers(&e.options, &board.mac).await {
                    return Ok(impostor(&title));
                }
                ctx.context.insert("board".into(), board.save());
                ctx.context.insert("connection".into(), Value::Object(input));
                ctx.context.insert("repair".into(), json!(id));
                return Ok(repair_form(&title));
            }
            if ctx.configured("host", &host) || ctx.configured("mac", &board.mac) {
                return Ok(FlowResult::abort("already_configured").with_msg(Msg::new("flows.esphome.already_configured").p("name", board.name)));
            }
            let form = features_form(&ctx.hub, &board, "features", None).with_title_msg(Msg::new("flows.esphome.what_for")).steps(2);
            ctx.context.insert("board".into(), board.save());
            let mut input = input;
            if let Some(k) = key {
                input.insert("encryption_key".into(), json!(k));
            }
            ctx.context.insert("connection".into(), Value::Object(input));
            Ok(form)
        }
        ("repair", input) => {
            let id = ctx.ctx_str("repair").ok_or_else(|| anyhow!("no board to pair"))?;
            let entry = ctx.existing.iter().find(|e| e.entry_id == id).cloned().ok_or_else(|| anyhow!("the entry was deleted"))?;
            if input.is_none() {
                return Ok(repair_form(&entry.title));
            }
            let board = Board::load(ctx)?;
            let mut data = ctx.context.get("connection").and_then(Value::as_object).cloned().ok_or_else(|| anyhow!("the address is missing"))?;
            if pairing::answers(&entry.options, &board.mac).await {
                return Ok(impostor(&entry.title));
            }
            match pairing::pair(&ctx.hub, &Config::from_options(&data)?, &board.mac).await {
                Ok(key) => {
                    data.retain(|k, _| matches!(k.as_str(), "host" | "port"));
                    data.insert("encryption_key".into(), json!(key));
                    let title = entry.title.clone();
                    // The result changes this entry instead of adding one.
                    ctx.entry = Some(entry);
                    Ok(FlowResult::create(title, data))
                }
                Err(e) => Ok(repair_form(&entry.title).with_error_msg("base", Msg::new("flows.esphome.pairing").p("error", format!("{e:#}")))),
            }
        }
        ("features", None) => Ok(features_form(&ctx.hub, &Board::load(ctx)?, "features", None).with_title_msg(Msg::new("flows.esphome.what_for")).steps(2)),
        ("features", Some(input)) => {
            let board = Board::load(ctx)?;
            let mut data = ctx.context.get("connection").and_then(Value::as_object).cloned().ok_or_else(|| anyhow!("the address is missing"))?;
            if board.takes_key && data.get("encryption_key").and_then(Value::as_str).is_none_or(str::is_empty) {
                match pairing::pair(&ctx.hub, &Config::from_options(&data)?, &board.mac).await {
                    Ok(key) => data.insert("encryption_key".into(), json!(key)),
                    Err(e) => {
                        let msg = Msg::new("flows.esphome.pairing").p("error", format!("{e:#}"));
                        return Ok(features_form(&ctx.hub, &board, "features", None)
                            .with_title_msg(Msg::new("flows.esphome.what_for"))
                            .steps(2)
                            .with_error_msg("base", msg));
                    }
                };
            }
            let name = input.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&board.name).to_owned();
            if board.nameless {
                data.insert("name".into(), json!(name));
            }
            data.extend(chosen(&board, &input));
            data.insert("mac".into(), json!(board.mac));
            // Always written: empty means "no room", not "the room named in the firmware".
            let room = room_of(&ctx.hub, &input);
            data.insert("area".into(), json!(room.clone().unwrap_or_default()));
            set_room(&ctx.hub, &board, room);
            Ok(FlowResult::create(name, data))
        }
        ("options", None) => {
            let entry = ctx.entry.clone().ok_or_else(|| anyhow!("no entry"))?;
            let cfg = Config::from_options(&entry.options)?;
            let (board, _) = match probe(&ctx.hub, &cfg).await {
                Ok(b) => b,
                Err(e) => return Ok(FlowResult::abort("cannot_connect").with_msg(explain(&e, &cfg.host).1)),
            };
            let form = features_form(&ctx.hub, &board, "options", Some(&entry.options));
            ctx.context.insert("board".into(), board.save());
            Ok(form)
        }
        ("options", Some(input)) => {
            let board = Board::load(ctx)?;
            let data = chosen(&board, &input);
            if data.get("screen") == Some(&json!(true)) {
                if let Some((field, msg)) = screen_error(&ctx.hub, &board, &input, &data) {
                    return Ok(features_form(&ctx.hub, &board, "options", Some(&input)).with_error_msg(field, msg));
                }
            }
            set_room(&ctx.hub, &board, room_of(&ctx.hub, &input));
            if data.get("presence") == Some(&json!(true)) {
                if let Some(rt) = crate::integrations::wifi_sensing::runtime() {
                    rt.allow_device(&board.device_id());
                }
            }
            let title = ctx.entry.as_ref().map_or_else(|| board.name.clone(), |e| e.title.clone());
            Ok(FlowResult::create(title, data))
        }
        (s, _) => bail!("unknown step '{s}'"),
    }
}

/// Entities of `device` that Alfred no longer uses: gone, not merely unavailable.
pub(super) fn drop_entities(hub: &Arc<Hub>, device: &str, keep: impl Fn(&str) -> bool) {
    for id in hub.registry.entities_of_device(device) {
        if hub.registry.entity(&id).is_some_and(|e| e.platform == "esphome") && !keep(&id) {
            hub.services.remove_owner(&id);
            hub.states.remove(&id, crate::core::Context::new());
            hub.registry.remove_entity(&id);
        }
    }
}
