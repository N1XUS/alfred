//! Dashboard config checks shared by `PUT /api/dashboards/{id}` and the `save_dashboard` tool.
//! Built-in card types stay free-form (the UI ignores unknown fields); `custom:<tag>` cards
//! (docs/custom-cards.md) must name a valid custom element.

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
            }
            Some(_) => bail!("{here}: type must be a string"),
        }
        if let Some(nested) = obj.get("cards") {
            check_cards(&format!("{here}.cards"), nested, depth + 1)?;
        }
    }
    Ok(())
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
}
