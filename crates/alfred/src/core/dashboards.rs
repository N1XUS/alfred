//! Dashboard config checks shared by `PUT /api/dashboards/{id}` and the `save_dashboard` tool.
//! Built-in card types stay free-form (the UI ignores unknown fields); `custom:<tag>` cards
//! (docs/custom-cards.md) must name a valid custom element. The HA-style cards (history-graph, logbook,
//! glance, picture-elements, media-control, iframe; docs/dashboard-cards.md) get their required keys, bounds
//! and URL schemes checked.

use anyhow::{bail, Result};
use serde_json::Value;

/// Names the HTML spec reserves (they contain a hyphen but are not custom elements).
const RESERVED: &[&str] = &["annotation-xml", "color-profile", "font-face", "font-face-src", "font-face-uri", "font-face-format", "font-face-name", "missing-glyph"];

/// A valid custom element name: lowercase ASCII, starts with a letter, holds a hyphen.
pub fn valid_custom_tag(tag: &str) -> bool {
    tag.len() <= 100
        && tag.starts_with(|c: char| c.is_ascii_lowercase())
        && tag.contains('-')
        && tag.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.' | '_'))
        && !RESERVED.contains(&tag)
}

/// Check every card of a dashboard (top-level `cards`, each view's `cards`, nested `cards` of stack-like cards).
pub fn validate(d: &Value) -> Result<()> {
    if !d.is_object() {
        bail!("dashboard: an object");
    }
    let mut cards = Vec::new();
    if let Some(c) = d.get("cards") {
        cards.push(("cards".to_owned(), c));
    }
    if let Some(views) = d.get("views") {
        let Some(views) = views.as_array() else { bail!("views: a list") };
        for (i, v) in views.iter().enumerate() {
            if let Some(c) = v.get("cards") {
                cards.push((format!("views[{i}].cards"), c));
            }
        }
    }
    for (at, list) in cards {
        check_cards(&at, list, 0)?;
    }
    Ok(())
}

fn check_cards(at: &str, list: &Value, depth: usize) -> Result<()> {
    if depth > 8 {
        bail!("{at}: cards nested too deep");
    }
    let Some(list) = list.as_array() else { bail!("{at}: a list of cards") };
    for (i, c) in list.iter().enumerate() {
        let here = format!("{at}[{i}]");
        let Some(obj) = c.as_object() else { bail!("{here}: a card object") };
        match obj.get("type") {
            None => {}
            Some(Value::String(t)) => {
                if let Some(tag) = t.strip_prefix("custom:") {
                    if !valid_custom_tag(tag) {
                        bail!("{here}: \"{t}\" is not a custom card type (custom:<element-name>, lowercase with a hyphen, e.g. custom:my-card)");
                    }
                }
                check_ha_card(&here, t, obj)?;
            }
            Some(_) => bail!("{here}: type must be a string"),
        }
        if let Some(nested) = obj.get("cards") {
            check_cards(&format!("{here}.cards"), nested, depth + 1)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn custom_cards_are_checked() {
        assert!(valid_custom_tag("my-card"));
        assert!(valid_custom_tag("mushroom-light-card"));
        assert!(!valid_custom_tag("mycard"));
        assert!(!valid_custom_tag("My-card"));
        assert!(!valid_custom_tag("1-card"));
        assert!(!valid_custom_tag("font-face"));
        assert!(!valid_custom_tag("my-card<script>"));
        let ok = json!({ "views": [{ "title": "Home", "cards": [{ "type": "tile", "entities": [] }, { "type": "custom:weather-card", "anything": { "x": 1 } }] }] });
        validate(&ok).unwrap();
        let bad = json!({ "views": [{ "cards": [{ "type": "custom:Weather" }] }] });
        assert!(validate(&bad).unwrap_err().to_string().contains("views[0].cards[0]"));
        let nested = json!({ "cards": [{ "type": "custom:stack-card", "cards": [{ "type": "custom:nope" }] }] });
        assert!(validate(&nested).is_err());
        assert!(validate(&json!({ "cards": [{ "type": 3 }] })).is_err());
        // Unknown built-in types and cards without a type stay accepted (older saves).
        validate(&json!({ "cards": [{ "type": "future_card" }, { "title": "x" }] })).unwrap();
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
}
