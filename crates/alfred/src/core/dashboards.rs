//! Dashboard config checks shared by `PUT /api/dashboards/{id}`, the raw (YAML) editor and the `save_dashboard` tool
//! (docs/dashboards.md). Built-in card types stay free-form (the UI ignores unknown fields and shows an "unsupported
//! card" placeholder for unknown types, so pasted Home Assistant dashboards load); layout fields are checked: view
//! `type` / `max_columns`, `sections` (`column_span`), card `grid_options`, stack cards (`vertical-stack`,
//! `horizontal-stack`, `grid`) with their nested `cards` (depth capped), and `custom:<tag>` card names
//! (docs/custom-cards.md). The HA-style cards (history-graph, logbook, glance, picture-elements, media-control, iframe;
//! docs/dashboard-cards.md) get their required keys, bounds and URL schemes checked. Errors are hub messages whose `path` param addresses the bad value
//! (`views[1].sections[0].cards[2]`).

use crate::i18n::{self, Msg};
use anyhow::{anyhow, bail, Result};
use serde_json::{Map, Value};

/// Names the HTML spec reserves (they contain a hyphen but are not custom elements).
const RESERVED: &[&str] =
    &["annotation-xml", "color-profile", "font-face", "font-face-src", "font-face-uri", "font-face-format", "font-face-name", "missing-glyph"];

/// View layouts: `masonry` (default: cards flow), `sections` (a grid of sections on a 12-column grid), `panel` (the
/// first card, full width). HA's `sidebar` and `custom:` views render as masonry.
pub const VIEW_TYPES: &[&str] = &["masonry", "sections", "panel", "sidebar"];
/// Cards that hold other cards in `cards`.
pub const STACK_TYPES: &[&str] = &["vertical-stack", "horizontal-stack", "grid"];
/// How deep stack cards may nest.
pub const MAX_DEPTH: usize = 8;
/// Columns of a sections view's grid (`max_columns`) and of a section (`column_span`).
pub const MAX_SECTION_COLUMNS: u64 = 10;
/// A card's `grid_options.columns` (12-column section grid) and `grid_options.rows`; a `grid` card's `columns`.
pub const GRID_COLUMNS: u64 = 12;
pub const GRID_ROWS: u64 = 12;

/// A valid custom element name: lowercase ASCII, starts with a letter, holds a hyphen.
pub fn valid_custom_tag(tag: &str) -> bool {
    tag.len() <= 100
        && tag.starts_with(|c: char| c.is_ascii_lowercase())
        && tag.contains('-')
        && tag.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.' | '_'))
        && !RESERVED.contains(&tag)
}

fn bad(key: &'static str, path: &str) -> Msg {
    Msg::new(key).p("path", path)
}

fn fail(m: Msg) -> anyhow::Error {
    i18n::error(m)
}

/// The `path` of a validation error (`views[0].cards[1]`), when it has one.
pub fn error_path(e: &anyhow::Error) -> Option<String> {
    if let Some(p) = i18n::msg_of(e).and_then(|m| m.params.get("path")).and_then(Value::as_str) {
        return Some(p.to_owned());
    }
    // Plain errors start with the path too (`views[0].cards[1]: …`).
    let msg = e.to_string();
    let (p, _) = msg.split_once(": ")?;
    let ok = (p.starts_with("views[") || p.starts_with("cards[")) && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '[' | ']' | '.'));
    ok.then(|| p.to_owned())
}

/// Check a dashboard: views, sections and every card (recursively).
pub fn validate(d: &Value) -> Result<()> {
    let Some(obj) = d.as_object() else { return Err(fail(bad("dashboards.invalid.not_object", "dashboard"))) };
    if let Some(t) = obj.get("title") {
        if !t.is_string() && !t.is_null() {
            return Err(fail(bad("dashboards.invalid.text", "title")));
        }
    }
    if let Some(c) = obj.get("cards") {
        check_cards("cards", c, 0)?;
    }
    if let Some(views) = obj.get("views") {
        let Some(views) = views.as_array() else { return Err(fail(bad("dashboards.invalid.not_list", "views"))) };
        for (i, v) in views.iter().enumerate() {
            check_view(&format!("views[{i}]"), v)?;
        }
    }
    Ok(())
}

fn int_in(at: &str, v: &Value, min: u64, max: u64) -> Result<()> {
    match v.as_u64() {
        Some(n) if (min..=max).contains(&n) => Ok(()),
        _ => Err(fail(bad("dashboards.invalid.number_range", at).p("min", min).p("max", max))),
    }
}

fn check_view(at: &str, v: &Value) -> Result<()> {
    let Some(obj) = v.as_object() else { return Err(fail(bad("dashboards.invalid.not_object", at))) };
    if let Some(t) = obj.get("type") {
        let Some(t) = t.as_str() else { return Err(fail(bad("dashboards.invalid.type_text", &format!("{at}.type")))) };
        if !VIEW_TYPES.contains(&t) && !t.starts_with("custom:") {
            return Err(fail(bad("dashboards.invalid.view_type", &format!("{at}.type")).p("type", t)));
        }
    }
    if let Some(n) = obj.get("max_columns") {
        int_in(&format!("{at}.max_columns"), n, 1, MAX_SECTION_COLUMNS)?;
    }
    if let Some(c) = obj.get("cards") {
        check_cards(&format!("{at}.cards"), c, 0)?;
    }
    if let Some(sections) = obj.get("sections") {
        let at = format!("{at}.sections");
        let Some(sections) = sections.as_array() else { return Err(fail(bad("dashboards.invalid.not_list", &at))) };
        for (i, s) in sections.iter().enumerate() {
            let here = format!("{at}[{i}]");
            let Some(s) = s.as_object() else { return Err(fail(bad("dashboards.invalid.not_object", &here))) };
            if let Some(t) = s.get("type") {
                if !t.is_string() {
                    return Err(fail(bad("dashboards.invalid.type_text", &format!("{here}.type"))));
                }
            }
            if let Some(n) = s.get("column_span") {
                int_in(&format!("{here}.column_span"), n, 1, MAX_SECTION_COLUMNS)?;
            }
            if let Some(c) = s.get("cards") {
                check_cards(&format!("{here}.cards"), c, 0)?;
            }
        }
    }
    Ok(())
}

fn check_cards(at: &str, list: &Value, depth: usize) -> Result<()> {
    let Some(list) = list.as_array() else { return Err(fail(bad("dashboards.invalid.not_list", at))) };
    for (i, c) in list.iter().enumerate() {
        check_card(&format!("{at}[{i}]"), c, depth)?;
    }
    Ok(())
}

fn check_card(here: &str, c: &Value, depth: usize) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(fail(bad("dashboards.invalid.too_deep", here).p("max", MAX_DEPTH)));
    }
    let Some(obj) = c.as_object() else { return Err(fail(bad("dashboards.invalid.not_object", here))) };
    let kind = match obj.get("type") {
        None => "",
        Some(Value::String(t)) => t.as_str(),
        Some(_) => return Err(fail(bad("dashboards.invalid.type_text", &format!("{here}.type")))),
    };
    if let Some(tag) = kind.strip_prefix("custom:") {
        if !valid_custom_tag(tag) {
            return Err(fail(bad("dashboards.invalid.custom_tag", here).p("type", kind)));
        }
    }
    if !kind.is_empty() {
        check_ha_card(here, kind, obj)?;
    }
    if let Some(g) = obj.get("grid_options") {
        let at = format!("{here}.grid_options");
        let Some(g) = g.as_object() else { return Err(fail(bad("dashboards.invalid.not_object", &at))) };
        if let Some(n) = g.get("columns") {
            if n.as_str() != Some("full") && !n.as_u64().is_some_and(|n| (1..=GRID_COLUMNS).contains(&n)) {
                return Err(fail(bad("dashboards.invalid.grid_columns", &format!("{at}.columns"))));
            }
        }
        if let Some(n) = g.get("rows") {
            if n.as_str() != Some("auto") && !n.as_u64().is_some_and(|n| (1..=GRID_ROWS).contains(&n)) {
                return Err(fail(bad("dashboards.invalid.grid_rows", &format!("{at}.rows")).p("max", GRID_ROWS)));
            }
        }
    }
    if STACK_TYPES.contains(&kind) {
        if !obj.get("cards").is_some_and(Value::is_array) {
            return Err(fail(bad("dashboards.invalid.not_list", &format!("{here}.cards"))));
        }
        if kind == "grid" {
            if let Some(n) = obj.get("columns") {
                int_in(&format!("{here}.columns"), n, 1, GRID_COLUMNS)?;
            }
            if let Some(b) = obj.get("square") {
                if !b.is_boolean() {
                    return Err(fail(bad("dashboards.invalid.boolean", &format!("{here}.square"))));
                }
            }
        }
    }
    if let Some(nested) = obj.get("cards") {
        let at = format!("{here}.cards");
        let Some(list) = nested.as_array() else { return Err(fail(bad("dashboards.invalid.not_list", &at))) };
        for (i, c) in list.iter().enumerate() {
            check_card(&format!("{at}[{i}]"), c, depth + 1)?;
        }
    }
    // HA `conditional` card: one inner card.
    if let Some(inner) = obj.get("card") {
        if kind == "conditional" {
            check_card(&format!("{here}.card"), inner, depth + 1)?;
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ HA-style cards (docs/dashboard-cards.md)

type Obj = serde_json::Map<String, Value>;

/// A URL a card may load: a hub path (`/…`, not `//host`) or an absolute http(s) URL; no spaces or quotes.
pub fn safe_card_url(u: &str) -> bool {
    let u = u.trim();
    if u.is_empty() || u.len() > 2048 || u.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '<' | '>' | '\\')) {
        return false;
    }
    if let Some(rest) = u.strip_prefix('/') {
        return !rest.starts_with('/');
    }
    let lower = u.to_ascii_lowercase();
    ["http://", "https://"].iter().any(|p| lower.strip_prefix(p).is_some_and(|r| !r.is_empty() && !r.starts_with('/')))
}

fn entity_id_of(v: &Value) -> Option<&str> {
    match v {
        Value::String(s) => Some(s.as_str()),
        Value::Object(o) => o.get("entity").and_then(Value::as_str),
        _ => None,
    }
}

fn valid_entity_id(id: &str) -> bool {
    id.split_once('.').is_some_and(|(d, o)| !d.is_empty() && !o.is_empty()) && id.len() <= 255
}

/// `entities`: a list of entity ids or `{entity, …}` rows; `required` = at least one.
fn check_entities(here: &str, o: &Obj, required: bool) -> Result<()> {
    match o.get("entities") {
        None if required => bail!("{here}: entities required (a list of entity ids)"),
        None => Ok(()),
        Some(Value::Array(list)) => {
            if required && list.is_empty() {
                bail!("{here}: entities required (a list of entity ids)");
            }
            if list.len() > 100 {
                bail!("{here}: at most 100 entities");
            }
            for (i, e) in list.iter().enumerate() {
                if !entity_id_of(e).is_some_and(valid_entity_id) {
                    bail!("{here}.entities[{i}]: an entity id or {{entity, name?, icon?}}");
                }
            }
            Ok(())
        }
        Some(_) => bail!("{here}: entities must be a list"),
    }
}

/// Optional number `key` within `lo..=hi`.
fn check_range(here: &str, o: &Obj, key: &str, lo: f64, hi: f64) -> Result<()> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(v) => match v.as_f64() {
            Some(n) if (lo..=hi).contains(&n) => Ok(()),
            _ => bail!("{here}: {key} must be a number from {lo} to {hi}"),
        },
    }
}

fn check_bools(here: &str, o: &Obj, keys: &[&str]) -> Result<()> {
    for k in keys {
        if o.get(*k).is_some_and(|v| !v.is_boolean()) {
            bail!("{here}: {k} must be true or false");
        }
    }
    Ok(())
}

/// Optional entity id `key` in `domain`.
fn check_entity_in(here: &str, o: &Obj, key: &str, domain: &str, required: bool) -> Result<()> {
    match o.get(key) {
        None if !required => Ok(()),
        Some(Value::String(id)) if id.strip_prefix(domain).and_then(|r| r.strip_prefix('.')).is_some_and(|r| !r.is_empty()) => Ok(()),
        _ => bail!("{here}: {key} must be a {domain}.* entity id"),
    }
}

fn check_url(here: &str, o: &Obj, key: &str) -> Result<()> {
    match o.get(key) {
        None => Ok(()),
        Some(Value::String(u)) if safe_card_url(u) => Ok(()),
        _ => bail!("{here}: {key} must be a hub path (/…) or an http(s) URL"),
    }
}

/// `tap_action` / `hold_action`: HA shape, the actions the UI runs.
fn check_tap(here: &str, o: &Obj) -> Result<()> {
    for key in ["tap_action", "hold_action", "double_tap_action"] {
        let Some(a) = o.get(key) else { continue };
        let Some(a) = a.as_object() else { bail!("{here}: {key} must be an object") };
        match a.get("action").and_then(Value::as_str) {
            Some("more-info" | "toggle" | "none") => {}
            Some("perform-action" | "call-service") => {
                let svc = a.get("perform_action").or_else(|| a.get("service")).and_then(Value::as_str).unwrap_or("");
                let ok = svc.split_once('.').is_some_and(|(d, s)| {
                    !d.is_empty() && !s.is_empty() && (d.chars().chain(s.chars())).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                });
                if !ok {
                    bail!("{here}: {key}.perform_action must be a service like light.turn_on");
                }
            }
            _ => bail!("{here}: {key}.action must be more-info, toggle, perform-action or none"),
        }
    }
    Ok(())
}

const ELEMENT_TYPES: &[&str] = &["state-badge", "state-icon", "state-label", "icon", "image"];

/// A percentage position (`"40%"`, `"40"` or 40) within 0…100.
fn valid_percent(v: &Value) -> bool {
    let n = match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().trim_end_matches('%').trim().parse::<f64>().ok(),
        _ => None,
    };
    n.is_some_and(|n| (0.0..=100.0).contains(&n))
}

/// Checks for the HA-style card types (history-graph, logbook, glance, picture-elements, media-control, iframe).
/// Other types pass untouched.
fn check_ha_card(here: &str, kind: &str, o: &Obj) -> Result<()> {
    match kind {
        "history-graph" => {
            check_entities(here, o, true)?;
            check_range(here, o, "hours_to_show", 1.0, 720.0)
        }
        "logbook" => {
            check_entities(here, o, false)?;
            if let Some(t) = o.get("target") {
                let Some(t) = t.as_object() else { bail!("{here}: target must be {{entity_id?, area_id?, device_id?}}") };
                for k in ["entity_id", "area_id", "device_id"] {
                    match t.get(k) {
                        None | Some(Value::String(_)) => {}
                        Some(Value::Array(a)) if a.iter().all(Value::is_string) => {}
                        _ => bail!("{here}: target.{k} must be an id or a list of ids"),
                    }
                }
            }
            check_range(here, o, "hours_to_show", 1.0, 168.0)?;
            check_range(here, o, "max_items", 1.0, 100.0)
        }
        "glance" => {
            check_entities(here, o, true)?;
            check_range(here, o, "columns", 1.0, 12.0)?;
            check_bools(here, o, &["show_name", "show_icon", "show_state", "state_color"])?;
            for (i, e) in o.get("entities").and_then(Value::as_array).into_iter().flatten().enumerate() {
                if let Some(e) = e.as_object() {
                    check_tap(&format!("{here}.entities[{i}]"), e)?;
                }
            }
            check_tap(here, o)
        }
        "picture-elements" => {
            if !["image", "camera_image", "image_entity"].iter().any(|k| o.contains_key(*k)) {
                bail!("{here}: picture-elements needs image (hub path or http(s) URL), camera_image or image_entity");
            }
            check_url(here, o, "image")?;
            check_entity_in(here, o, "camera_image", "camera", false)?;
            check_entity_in(here, o, "image_entity", "image", false)?;
            let els = match o.get("elements") {
                None => return Ok(()),
                Some(Value::Array(a)) => a,
                Some(_) => bail!("{here}: elements must be a list"),
            };
            if els.len() > 100 {
                bail!("{here}: at most 100 elements");
            }
            for (i, e) in els.iter().enumerate() {
                let at = format!("{here}.elements[{i}]");
                let Some(e) = e.as_object() else { bail!("{at}: an element object") };
                let kind = e.get("type").and_then(Value::as_str).unwrap_or("");
                if !ELEMENT_TYPES.contains(&kind) {
                    bail!("{at}: type must be one of {}", ELEMENT_TYPES.join(", "));
                }
                let has_entity = e.get("entity").and_then(Value::as_str).is_some_and(valid_entity_id);
                match kind {
                    "icon" if !e.get("icon").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) => bail!("{at}: icon elements need icon"),
                    "image" => {
                        if !(e.contains_key("image") || e.contains_key("camera_image") || has_entity) {
                            bail!("{at}: image elements need image, camera_image or entity");
                        }
                        check_url(&at, e, "image")?;
                        check_entity_in(&at, e, "camera_image", "camera", false)?;
                    }
                    "state-badge" | "state-icon" | "state-label" if !has_entity => bail!("{at}: {kind} needs entity"),
                    _ => {}
                }
                if let Some(style) = e.get("style") {
                    let Some(style) = style.as_object() else { bail!("{at}: style must be an object") };
                    for k in ["left", "top"] {
                        if style.get(k).is_some_and(|v| !valid_percent(v)) {
                            bail!("{at}: style.{k} must be a percentage from 0% to 100%");
                        }
                    }
                }
                check_tap(&at, e)?;
            }
            Ok(())
        }
        "media-control" => check_entity_in(here, o, "entity", "media_player", true),
        "iframe" => {
            match o.get("url") {
                Some(Value::String(u)) if safe_card_url(u) => {}
                _ => bail!("{here}: iframe url required: an http(s) URL or a hub path (/…)"),
            }
            match o.get("aspect_ratio") {
                None | Some(Value::String(_)) => Ok(()),
                Some(Value::Number(n)) if n.as_f64().is_some_and(|n| n > 0.0) => Ok(()),
                _ => bail!("{here}: aspect_ratio must be like \"50%\" or \"16:9\""),
            }
        }
        _ => Ok(()),
    }
}

/// Shapes Home Assistant writes that mean the same here: a view's `panel: true` = `type: panel`.
pub fn import_ha(d: &mut Value) {
    if let Some(views) = d.get_mut("views").and_then(Value::as_array_mut) {
        for v in views.iter_mut().filter_map(Value::as_object_mut) {
            if v.get("panel") == Some(&Value::Bool(true)) && !v.contains_key("type") {
                v.remove("panel");
                v.insert("type".into(), Value::String("panel".into()));
            }
        }
    }
}

/// A YAML (or JSON: YAML is a superset) parse error with its 1-based position.
#[derive(Debug)]
pub struct YamlError {
    pub message: String,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

impl std::fmt::Display for YamlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for YamlError {}

/// Parse a raw dashboard config (YAML / JSON; anchors and `<<` merge keys applied).
pub fn from_yaml(text: &str) -> Result<Value> {
    let err = |e: serde_yaml_ng::Error| {
        let loc = e.location();
        anyhow::Error::new(YamlError { message: e.to_string(), line: loc.as_ref().map(|l| l.line()), column: loc.as_ref().map(|l| l.column()) })
    };
    let mut y: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).map_err(err)?;
    y.apply_merge().map_err(err)?;
    let v = serde_json::to_value(y).map_err(|e| anyhow::Error::new(YamlError { message: e.to_string(), line: None, column: None }))?;
    if !v.is_object() {
        return Err(fail(bad("dashboards.invalid.not_object", "dashboard")));
    }
    Ok(v)
}

/// Keys shown first / last in the raw editor (the rest alphabetically in between).
const KEYS_FIRST: &[&str] = &["id", "type", "title", "path", "icon", "max_columns", "column_span", "heading_style", "entity", "area_id", "entities", "content"];
const KEYS_LAST: &[&str] = &["grid_options", "badges", "visibility", "cards", "sections", "views"];

fn key_rank(k: &str) -> (usize, &str) {
    if let Some(i) = KEYS_FIRST.iter().position(|x| *x == k) {
        (i, "")
    } else if let Some(i) = KEYS_LAST.iter().position(|x| *x == k) {
        (KEYS_FIRST.len() + 1 + i, "")
    } else {
        (KEYS_FIRST.len(), k)
    }
}

fn yaml_of(v: &Value) -> serde_yaml_ng::Value {
    match v {
        Value::Null => serde_yaml_ng::Value::Null,
        Value::Bool(b) => serde_yaml_ng::Value::Bool(*b),
        Value::Number(n) => serde_yaml_ng::to_value(n).unwrap_or(serde_yaml_ng::Value::Null),
        Value::String(s) => serde_yaml_ng::Value::String(s.clone()),
        Value::Array(a) => serde_yaml_ng::Value::Sequence(a.iter().map(yaml_of).collect()),
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort_by(|a, b| key_rank(a).cmp(&key_rank(b)));
            let mut m = serde_yaml_ng::Mapping::new();
            for k in keys {
                m.insert(serde_yaml_ng::Value::String(k.clone()), yaml_of(&o[k]));
            }
            serde_yaml_ng::Value::Mapping(m)
        }
    }
}

/// A dashboard as YAML for the raw editor: `type` / `title` first, nested lists last.
/// A dashboard as a non-admin sees it: cards, badges, rows and elements naming an
/// entity the viewer cannot see are left out (their config would reveal it: camera
/// names, a hidden room's lock…); entity lists keep the visible ones.
pub fn for_viewer(d: &mut Value, can_view: &dyn Fn(&str) -> bool) {
    fn hidden(v: &Value, can_view: &dyn Fn(&str) -> bool) -> bool {
        let id_hidden = |s: &str| crate::core::split_entity_id(s).is_some() && !can_view(s);
        match v {
            Value::String(s) => id_hidden(s),
            Value::Object(o) => ["entity", "entity_id", "camera_image"].iter().any(|k| o.get(*k).and_then(Value::as_str).is_some_and(id_hidden)),
            _ => false,
        }
    }
    match d {
        Value::Array(a) => {
            a.retain(|x| !hidden(x, can_view));
            a.iter_mut().for_each(|x| for_viewer(x, can_view));
        }
        Value::Object(o) => o.values_mut().for_each(|x| for_viewer(x, can_view)),
        _ => {}
    }
}

pub fn to_yaml(d: &Value) -> String {
    serde_yaml_ng::to_string(&yaml_of(d)).unwrap_or_default()
}

/// The stored dashboard from a raw (YAML) save: HA shapes mapped, `id` from the URL, `title` kept from before when
/// missing (HA dashboards often have none).
pub fn from_raw(id: &str, text: &str, before: Option<&Value>) -> Result<Value> {
    let mut d = from_yaml(text)?;
    import_ha(&mut d);
    validate(&d)?;
    let o: &mut Map<String, Value> = d.as_object_mut().ok_or_else(|| anyhow!("dashboard: an object"))?;
    if !o.get("title").and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty()) {
        let t = before.and_then(|b| b.get("title")).and_then(Value::as_str).unwrap_or(id);
        o.insert("title".into(), Value::String(t.to_owned()));
    }
    if !o.contains_key("icon") {
        o.insert("icon".into(), before.and_then(|b| b.get("icon")).cloned().unwrap_or(Value::Null));
    }
    o.insert("id".into(), Value::String(id.to_owned()));
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn path_of(d: Value) -> String {
        let e = validate(&d).unwrap_err();
        error_path(&e).unwrap_or_else(|| panic!("no path in {e}"))
    }

    #[test]
    fn custom_cards_are_checked() {
        assert!(valid_custom_tag("my-card"));
        assert!(valid_custom_tag("mushroom-light-card"));
        assert!(!valid_custom_tag("mycard"));
        assert!(!valid_custom_tag("My-card"));
        assert!(!valid_custom_tag("1-card"));
        assert!(!valid_custom_tag("font-face"));
        assert!(!valid_custom_tag("my-card<script>"));
        let ok =
            json!({ "views": [{ "title": "Home", "cards": [{ "type": "tile", "entities": [] }, { "type": "custom:weather-card", "anything": { "x": 1 } }] }] });
        validate(&ok).unwrap();
        let bad = json!({ "views": [{ "cards": [{ "type": "custom:Weather" }] }] });
        assert!(validate(&bad).unwrap_err().to_string().contains("views[0].cards[0]"));
        let nested = json!({ "cards": [{ "type": "custom:stack-card", "cards": [{ "type": "custom:nope" }] }] });
        assert!(validate(&nested).is_err());
        assert!(validate(&json!({ "cards": [{ "type": 3 }] })).is_err());
        // Unknown built-in types and cards without a type stay accepted (older saves, HA pastes).
        validate(&json!({ "cards": [{ "type": "future_card" }, { "title": "x" }] })).unwrap();
    }

    #[test]
    fn sections_views_are_checked() {
        let ok = json!({ "views": [
            { "title": "A" },
            { "title": "B", "type": "sections", "max_columns": 3, "sections": [
                { "type": "grid", "column_span": 2, "cards": [
                    { "type": "heading", "title": "Living" },
                    { "type": "tile", "entities": ["light.a"], "grid_options": { "columns": 6, "rows": 2 } },
                    { "type": "widget", "entity": "light.a", "grid_options": { "columns": "full", "rows": "auto" } },
                ] },
                { "cards": [] },
            ] },
            { "title": "C", "type": "panel", "cards": [{ "type": "map" }] },
        ] });
        validate(&ok).unwrap();
        assert_eq!(path_of(json!({ "views": [{ "type": "nope" }] })), "views[0].type");
        assert_eq!(path_of(json!({ "views": [{ "type": "sections", "max_columns": 0 }] })), "views[0].max_columns");
        assert_eq!(path_of(json!({ "views": [{ "type": "sections", "max_columns": 11 }] })), "views[0].max_columns");
        assert_eq!(path_of(json!({ "views": [{}, { "sections": {} }] })), "views[1].sections");
        assert_eq!(path_of(json!({ "views": [{ "sections": [{ "column_span": 2.5 }] }] })), "views[0].sections[0].column_span");
        assert_eq!(
            path_of(json!({ "views": [{}, { "type": "sections", "sections": [{ "cards": [{}, {}, { "type": "custom:X" }] }] }] })),
            "views[1].sections[0].cards[2]"
        );
        let e = validate(&json!({ "views": [{}, { "sections": [{ "cards": [{}, {}, { "type": 1 }] }] }] })).unwrap_err();
        assert!(e.to_string().starts_with("views[1].sections[0].cards[2].type:"), "{e}");
    }

    #[test]
    fn grid_options_bounds() {
        let card = |g: Value| json!({ "views": [{ "type": "sections", "sections": [{ "cards": [{ "type": "tile", "grid_options": g }] }] }] });
        for ok in [json!({}), json!({ "columns": 1 }), json!({ "columns": 12 }), json!({ "columns": "full" }), json!({ "rows": 12 }), json!({ "rows": "auto" })]
        {
            validate(&card(ok)).unwrap();
        }
        for (bad, at) in [
            (json!({ "columns": 0 }), "columns"),
            (json!({ "columns": 13 }), "columns"),
            (json!({ "columns": "half" }), "columns"),
            (json!({ "columns": 6.5 }), "columns"),
            (json!({ "rows": 0 }), "rows"),
            (json!({ "rows": 13 }), "rows"),
            (json!({ "rows": "tall" }), "rows"),
        ] {
            assert_eq!(path_of(card(bad)), format!("views[0].sections[0].cards[0].grid_options.{at}"));
        }
        assert_eq!(path_of(card(json!(3))), "views[0].sections[0].cards[0].grid_options");
    }

    #[test]
    fn stack_cards_recurse_with_a_depth_cap() {
        let ok = json!({ "cards": [{ "type": "vertical-stack", "cards": [
            { "type": "horizontal-stack", "cards": [{ "type": "tile", "entities": [] }, { "type": "grid", "columns": 2, "square": true, "cards": [{ "type": "kpi" }] }] },
        ] }] });
        validate(&ok).unwrap();
        assert_eq!(path_of(json!({ "cards": [{ "type": "vertical-stack" }] })), "cards[0].cards");
        assert_eq!(path_of(json!({ "cards": [{ "type": "grid", "cards": [], "columns": 13 }] })), "cards[0].columns");
        assert_eq!(path_of(json!({ "cards": [{ "type": "grid", "cards": [], "square": "yes" }] })), "cards[0].square");
        assert_eq!(
            path_of(json!({ "cards": [{ "type": "vertical-stack", "cards": [{ "type": "grid", "cards": [{ "type": "custom:Bad" }] }] }] })),
            "cards[0].cards[0].cards[0]"
        );
        // Nest MAX_DEPTH stacks: fine; one more level: too deep.
        let nest = |levels: usize| {
            let mut c = json!({ "type": "tile" });
            for _ in 0..levels {
                c = json!({ "type": "vertical-stack", "cards": [c] });
            }
            json!({ "cards": [c] })
        };
        validate(&nest(MAX_DEPTH)).unwrap();
        let e = validate(&nest(MAX_DEPTH + 1)).unwrap_err();
        assert_eq!(i18n::msg_of(&e).unwrap().key, "dashboards.invalid.too_deep");
        assert!(error_path(&e).unwrap().starts_with("cards[0].cards[0]"));
        // A conditional's inner card is checked too.
        assert_eq!(path_of(json!({ "cards": [{ "type": "conditional", "card": { "type": "custom:Bad" } }] })), "cards[0].card");
    }

    #[test]
    fn raw_yaml_round_trip_and_ha_paste() {
        let d = json!({ "id": "home", "title": "Home", "icon": null, "views": [{ "title": "A", "type": "sections", "sections": [{ "cards": [{ "type": "heading", "title": "Hi" }] }] }] });
        let y = to_yaml(&d);
        assert!(y.starts_with("id: home\ntitle: Home\n"), "{y}");
        assert!(y.find("type: heading").unwrap() < y.find("title: Hi").unwrap(), "type before title: {y}");
        assert_eq!(from_raw("home", &y, None).unwrap(), d);
        // JSON is YAML.
        assert_eq!(from_raw("home", &d.to_string(), None).unwrap(), d);

        // A Home Assistant dashboard: no title, panel view, stacks, an unsupported card type, anchors.
        let ha = "views:\n  - title: Cams\n    panel: true\n    cards:\n      - type: picture-glance\n        entities: []\n  - title: Home\n    type: sections\n    max_columns: 4\n    sections:\n      - type: grid\n        cards:\n          - &tile\n            type: tile\n            entity: light.kitchen\n            grid_options:\n              columns: 6\n          - type: vertical-stack\n            cards:\n              - *tile\n              - type: custom:mushroom-light-card\n                entity: light.kitchen\n";
        let before = json!({ "title": "Mine", "icon": "mdi:home" });
        let d = from_raw("ha", ha, Some(&before)).unwrap();
        assert_eq!(d["title"], "Mine");
        assert_eq!(d["icon"], "mdi:home");
        assert_eq!(d["id"], "ha");
        assert_eq!(d["views"][0]["type"], "panel");
        assert!(d["views"][0].get("panel").is_none());
        assert_eq!(d["views"][0]["cards"][0]["type"], "picture-glance");
        assert_eq!(d["views"][1]["sections"][0]["cards"][1]["cards"][0]["entity"], "light.kitchen");

        // Parse errors carry the line.
        let e = from_raw("x", "views:\n  - title: A\n    cards: [\n", None).unwrap_err();
        let y = e.downcast_ref::<YamlError>().unwrap();
        assert!(y.line.is_some_and(|l| l >= 3), "{y:?}");
        // Validation errors carry the path.
        let e = from_raw("x", "views:\n  - type: sections\n    sections:\n      - cards:\n          - type: grid\n", None).unwrap_err();
        assert_eq!(error_path(&e).as_deref(), Some("views[0].sections[0].cards[0].cards"));
        assert!(from_raw("x", "- 1\n- 2\n", None).is_err());
    }

    #[test]
    fn card_urls() {
        assert!(safe_card_url("/api/image_proxy/image.plan?token=x"));
        assert!(safe_card_url("https://grafana.example/d/1?kiosk"));
        assert!(safe_card_url("HTTP://192.168.1.2:3000/"));
        assert!(!safe_card_url("//evil.example/x"));
        assert!(!safe_card_url("javascript:alert(1)"));
        assert!(!safe_card_url("data:text/html,<b>"));
        assert!(!safe_card_url("https://"));
        assert!(!safe_card_url("https:///x"));
        assert!(!safe_card_url("https://a.example/x y"));
        assert!(!safe_card_url("ftp://a.example/"));
        assert!(!safe_card_url(""));
    }

    fn card(c: Value) -> Result<()> {
        validate(&json!({ "views": [{ "title": "x", "cards": [c] }] }))
    }

    #[test]
    fn history_graph_and_logbook() {
        card(json!({ "type": "history-graph", "entities": ["sensor.t", { "entity": "light.a" }], "hours_to_show": 48 })).unwrap();
        assert!(card(json!({ "type": "history-graph" })).is_err());
        assert!(card(json!({ "type": "history-graph", "entities": [] })).is_err());
        assert!(card(json!({ "type": "history-graph", "entities": ["nodot"] })).is_err());
        assert!(card(json!({ "type": "history-graph", "entities": ["sensor.t"], "hours_to_show": 0 })).is_err());
        assert!(card(json!({ "type": "history-graph", "entities": ["sensor.t"], "hours_to_show": 9999 })).is_err());
        card(json!({ "type": "logbook" })).unwrap();
        card(json!({ "type": "logbook", "target": { "area_id": ["kitchen"], "device_id": "d1" }, "hours_to_show": 24, "max_items": 20 })).unwrap();
        assert!(card(json!({ "type": "logbook", "target": "kitchen" })).is_err());
        assert!(card(json!({ "type": "logbook", "target": { "area_id": 3 } })).is_err());
        assert!(card(json!({ "type": "logbook", "max_items": 500 })).is_err());
        assert!(card(json!({ "type": "logbook", "hours_to_show": 1000 })).is_err());
    }

    #[test]
    fn glance() {
        card(json!({ "type": "glance", "entities": ["light.a", { "entity": "switch.b", "tap_action": { "action": "toggle" } }], "columns": 4, "show_state": false })).unwrap();
        assert!(card(json!({ "type": "glance", "entities": [] })).is_err());
        assert!(card(json!({ "type": "glance", "entities": ["light.a"], "columns": 13 })).is_err());
        assert!(card(json!({ "type": "glance", "entities": ["light.a"], "show_name": "no" })).is_err());
        assert!(card(json!({ "type": "glance", "entities": [{ "entity": "light.a", "tap_action": { "action": "url" } }] })).is_err());
        assert!(card(json!({ "type": "glance", "entities": ["light.a"], "tap_action": { "action": "call-service", "service": "Bad" } })).is_err());
    }

    #[test]
    fn picture_elements() {
        let ok = json!({ "type": "picture-elements", "image": "/api/image_proxy/image.plan", "elements": [
            { "type": "state-badge", "entity": "sensor.t", "style": { "left": "20%", "top": 30 } },
            { "type": "state-label", "entity": "sensor.t", "suffix": " now" },
            { "type": "icon", "icon": "mdi:lightbulb", "tap_action": { "action": "perform-action", "perform_action": "light.toggle", "target": { "entity_id": "light.a" } } },
            { "type": "image", "camera_image": "camera.door", "style": { "left": "80%", "top": "80%", "width": "20%" } }
        ] });
        card(ok).unwrap();
        card(json!({ "type": "picture-elements", "camera_image": "camera.door" })).unwrap();
        card(json!({ "type": "picture-elements", "image_entity": "image.plan" })).unwrap();
        assert!(card(json!({ "type": "picture-elements", "elements": [] })).is_err());
        assert!(card(json!({ "type": "picture-elements", "image": "javascript:alert(1)" })).is_err());
        assert!(card(json!({ "type": "picture-elements", "camera_image": "light.a" })).is_err());
        let el = |e: Value| card(json!({ "type": "picture-elements", "image": "https://x.example/p.png", "elements": [e] }));
        assert!(el(json!({ "type": "conditional" })).is_err());
        assert!(el(json!({ "type": "state-icon" })).is_err());
        assert!(el(json!({ "type": "icon" })).is_err());
        assert!(el(json!({ "type": "image" })).is_err());
        assert!(el(json!({ "type": "image", "image": "data:image/png;base64,AA" })).is_err());
        assert!(el(json!({ "type": "state-badge", "entity": "sensor.t", "style": { "left": "120%" } })).is_err());
        assert!(el(json!({ "type": "state-badge", "entity": "sensor.t", "style": { "top": "calc(1px)" } })).is_err());
        assert!(el(json!({ "type": "state-badge", "entity": "sensor.t", "style": "left: 1%" })).is_err());
    }

    #[test]
    fn media_control_and_iframe() {
        card(json!({ "type": "media-control", "entity": "media_player.living" })).unwrap();
        assert!(card(json!({ "type": "media-control" })).is_err());
        assert!(card(json!({ "type": "media-control", "entity": "light.a" })).is_err());
        card(json!({ "type": "iframe", "url": "https://grafana.example/d/1", "aspect_ratio": "16:9" })).unwrap();
        card(json!({ "type": "iframe", "url": "/api/something" })).unwrap();
        assert!(card(json!({ "type": "iframe" })).is_err());
        assert!(card(json!({ "type": "iframe", "url": "javascript:alert(1)" })).is_err());
        assert!(card(json!({ "type": "iframe", "url": "file:///etc/passwd" })).is_err());
        assert!(card(json!({ "type": "iframe", "url": "https://x.example", "aspect_ratio": [] })).is_err());
        // Nested inside a stack-like card too.
        assert!(validate(&json!({ "cards": [{ "type": "vertical-stack", "cards": [{ "type": "iframe", "url": "data:x" }] }] })).is_err());
    }

    /// Raw YAML from the editor: alias bombs ("billion laughs") and deep nesting fail fast.
    #[test]
    fn yaml_alias_bombs_and_deep_nesting_are_refused() {
        let mut y = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x]\n");
        for i in 1..10 {
            let p = i - 1;
            y.push_str(&format!("a{i}: &a{i} [*a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}]\n"));
        }
        y.push_str("views: *a9\n");
        let t = std::time::Instant::now();
        assert!(from_yaml(&y).is_err());
        let deep = format!("views: {}{}", "[".repeat(10_000), "]".repeat(10_000));
        assert!(from_yaml(&deep).is_err());
        // Half a second alone. Expanding the aliases would take minutes; a busy machine does not.
        assert!(t.elapsed() < std::time::Duration::from_secs(20));
    }
}
