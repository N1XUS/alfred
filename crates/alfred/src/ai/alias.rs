//! Stand-in names toward cloud AI providers (#8): with "Hide names" on, every request that leaves
//! the house says "light 3", "room 2" and "person 1" (`light.light_3`, `room_2`) instead of the
//! owner's names and ids, and every answer is turned back before anyone sees or runs it. Models at
//! home always get the real names.
//!
//! The swap is plain text replacement over the provider-native messages, so the conversation kept
//! by the hub stays in real names and the stand-ins only exist on the wire. Thinking blocks are
//! left alone both ways (their signature covers the text); they stay in stand-in names. Of the
//! system prompt only the owner's household notes are swapped: the fixed instructions stay as
//! written (an area with the id "garage" must not turn "garage doors" into "room_3 doors").

use crate::core::Hub;
use regex::Regex;
use serde_json::Value;

/// Keys of message and content blocks whose strings are never names: ids, base64 payloads,
/// signatures, block types, tool names. Tool arguments (`input`) are swapped whole.
const SKIP_KEYS: &[&str] = &["id", "tool_use_id", "tool_call_id", "type", "role", "name", "media_type", "data", "url", "signature", "image_url"];

pub struct Aliases {
    /// Real → stand-in and back, longest first so "Kitchen light 2" wins over "Kitchen light".
    out: Swap,
    back: Swap,
}

struct Swap {
    re: Option<Regex>,
    to: std::collections::HashMap<String, String>,
}

impl Swap {
    fn new(mut pairs: Vec<(String, String)>) -> Self {
        pairs.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()).then_with(|| a.0.cmp(&b.0)));
        pairs.dedup_by(|a, b| a.0 == b.0);
        let re =
            (!pairs.is_empty()).then(|| Regex::new(&pairs.iter().map(|(f, _)| regex::escape(f)).collect::<Vec<_>>().join("|")).expect("escaped alternation"));
        Self { re, to: pairs.into_iter().collect() }
    }

    fn apply(&self, s: &str) -> Option<String> {
        let re = self.re.as_ref()?;
        let mut out = String::new();
        let mut last = 0;
        for m in re.find_iter(s) {
            // Whole words only: "Lamp" is not swapped inside "Lamplight", nor `light.hall` inside `light.hall_2`.
            let word = |c: char| c.is_alphanumeric() || c == '_';
            if s[..m.start()].chars().next_back().is_some_and(word) || s[m.end()..].chars().next().is_some_and(word) {
                continue;
            }
            out.push_str(&s[last..m.start()]);
            out.push_str(&self.to[m.as_str()]);
            last = m.end();
        }
        (last > 0).then(|| {
            out.push_str(&s[last..]);
            out
        })
    }

    fn walk(&self, v: &mut Value, blocks: bool) {
        match v {
            Value::String(s) => {
                if let Some(n) = self.apply(s) {
                    *s = n;
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|x| self.walk(x, blocks)),
            Value::Object(o) if blocks => {
                if matches!(o.get("type").and_then(Value::as_str), Some("thinking" | "redacted_thinking")) {
                    return;
                }
                for (k, x) in o.iter_mut() {
                    if !SKIP_KEYS.contains(&k.as_str()) {
                        self.walk(x, k != "input");
                    }
                }
            }
            Value::Object(o) => o.values_mut().for_each(|x| self.walk(x, false)),
            _ => {}
        }
    }
}

/// Names shorter than this stay as they are: swapping "TV" or "AC" would also hit ordinary words.
const MIN_CHARS: usize = 3;

impl Aliases {
    /// Stand-ins for every entity, area and device name and id, numbered in id order so they stay
    /// the same from one request to the next while nothing is added.
    pub fn of(hub: &Hub) -> Self {
        let mut pairs: Vec<(String, String)> = vec![];
        let mut add = |real: &str, alias: String| {
            if real.trim().chars().count() >= MIN_CHARS && real != alias {
                pairs.push((real.trim().to_owned(), alias));
            }
        };
        let mut states = hub.states.all();
        states.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
        let mut count = std::collections::HashMap::<String, usize>::new();
        for s in &states {
            let domain = s.domain().to_owned();
            let n = count.entry(domain.clone()).or_default();
            *n += 1;
            let word = domain.replace('_', " ");
            add(&s.entity_id, format!("{domain}.{domain}_{n}"));
            add(&s.name(), format!("{word} {n}"));
            if let Some(e) = hub.registry.entity(&s.entity_id) {
                for a in &e.aliases {
                    add(a, format!("{word} {n}"));
                }
            }
        }
        let mut areas = hub.registry.areas();
        areas.sort_by(|a, b| a.id.cmp(&b.id));
        for (i, a) in areas.iter().enumerate() {
            add(&a.id, format!("room_{}", i + 1));
            add(&a.name, format!("room {}", i + 1));
        }
        let mut devices = hub.registry.devices();
        devices.sort_by(|a, b| a.id.cmp(&b.id));
        for (i, d) in devices.iter().enumerate() {
            add(&d.name, format!("device {}", i + 1));
            if let Some(n) = &d.name_by_user {
                add(n, format!("device {}", i + 1));
            }
        }
        // Back: each stand-in to the first real name it stands for (the entity's own name, not an alias).
        let mut back: Vec<(String, String)> = vec![];
        for (real, alias) in &pairs {
            if !back.iter().any(|(a, _)| a == alias) {
                back.push((alias.clone(), real.clone()));
            }
        }
        // The home's name only one way: "home" in an answer is the word, not the name.
        let home = hub.core_config().location_name;
        if home.trim().chars().count() >= MIN_CHARS && !home.trim().eq_ignore_ascii_case("home") {
            pairs.push((home.trim().to_owned(), "home".into()));
        }
        Self { out: Swap::new(pairs), back: Swap::new(back) }
    }

    /// Real names → stand-ins in provider-native messages.
    pub fn hide(&self, v: &mut Value) {
        self.out.walk(v, true);
    }

    /// The system prompt with only the owner's notes swapped (see the module docs).
    pub fn hide_system(&self, system: &str) -> String {
        match system.find(super::NOTES_HEADER) {
            Some(i) => format!("{}{}", &system[..i], self.hide_str(&system[i..])),
            None => system.to_owned(),
        }
    }

    pub fn hide_str(&self, s: &str) -> String {
        self.out.apply(s).unwrap_or_else(|| s.to_owned())
    }

    /// Stand-ins → real names in provider-native messages.
    pub fn reveal(&self, v: &mut Value) {
        self.back.walk(v, true);
    }

    /// Stand-ins → real names in tool arguments.
    pub fn reveal_input(&self, v: &mut Value) {
        self.back.walk(v, false);
    }

    pub fn reveal_str(&self, s: &str) -> String {
        self.back.apply(s).unwrap_or_else(|| s.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn aliases(pairs: &[(&str, &str)]) -> Aliases {
        let pairs: Vec<(String, String)> = pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let back = pairs.iter().map(|(a, b)| (b.clone(), a.clone())).collect();
        Aliases { out: Swap::new(pairs), back: Swap::new(back) }
    }

    #[test]
    fn swaps_whole_names_longest_first_and_back() {
        let a = aliases(&[("Kitchen light", "light 1"), ("Kitchen light 2", "light 2"), ("light.kitchen", "light.light_1"), ("Lamp", "light 3")]);
        let s = "Turn off Kitchen light 2 and Kitchen light (light.kitchen), not light.kitchen_extra or Lamplight; Lamp.";
        let hidden = a.hide_str(s);
        assert_eq!(hidden, "Turn off light 2 and light 1 (light.light_1), not light.kitchen_extra or Lamplight; light 3.");
        assert_eq!(a.reveal_str(&hidden), s);
    }

    #[test]
    fn leaves_ids_signatures_and_thinking_alone() {
        let a = aliases(&[("Kitchen light", "light 1"), ("light.kitchen", "light.light_1")]);
        let mut v = json!([
            { "role": "user", "content": "Is Kitchen light on?" },
            { "role": "assistant", "content": [
                { "type": "thinking", "thinking": "Kitchen light", "signature": "Kitchen light" },
                { "type": "tool_use", "id": "light.kitchen", "name": "light.kitchen", "input": { "entity_id": "light.kitchen" } },
            ] },
            { "role": "user", "content": [{ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "Kitchen light" } }] },
        ]);
        a.hide(&mut v);
        assert_eq!(v[0]["content"], "Is light 1 on?");
        assert_eq!(v[1]["content"][0]["thinking"], "Kitchen light");
        assert_eq!((&v[1]["content"][1]["id"], &v[1]["content"][1]["name"]), (&json!("light.kitchen"), &json!("light.kitchen")));
        assert_eq!(v[1]["content"][1]["input"]["entity_id"], "light.light_1");
        assert_eq!(v[2]["content"][0]["source"]["data"], "Kitchen light");
        a.reveal(&mut v);
        assert_eq!(v[1]["content"][1]["input"]["entity_id"], "light.kitchen");
        // Arguments are data through and through: an "id" there is an area, not a block id.
        let mut input = json!({ "id": "light 1", "type": "light 1" });
        a.reveal_input(&mut input);
        assert_eq!(input, json!({ "id": "Kitchen light", "type": "Kitchen light" }));
    }
}
