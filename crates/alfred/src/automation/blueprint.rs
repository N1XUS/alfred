//! Home Assistant compatible blueprints.
//!
//! A blueprint is an automation (or script) YAML document with a `blueprint:` header
//! that declares inputs (optionally grouped in sections) with selectors and defaults.
//! The body references inputs with the `!input name` YAML tag anywhere: triggers,
//! conditions, actions, variables, trigger_variables… Automations and scripts use one
//! with `use_blueprint: {path, input}`; the engine instantiates them at load time.
//!
//! Safety: YAML is size capped and parsed with a node budget (alias expansion counts,
//! so "billion laughs" documents abort early). Inputs are substituted as plain values,
//! never evaluated; templates in the body run later through the sandboxed template
//! engine like any other automation. URL import goes through [`fetch`], which only
//! speaks https, refuses private/loopback/link-local addresses (resolved, so DNS cannot
//! point it at the LAN) unless the admin config allows them, and caps size and time.

use super::model::{parse_duration, parse_time, parse_trigger, validate_actions, validate_condition, Automation, Script};
use crate::core::{slugify, Hub};
use anyhow::{anyhow, bail, Context as _, Result};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::de::{DeserializeSeed, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;

/// Max size of a blueprint document.
pub const MAX_YAML: usize = 256 * 1024;
/// Max YAML nodes after alias expansion.
pub const MAX_NODES: usize = 50_000;
/// Max size of a fetched page (forum topics carry HTML around the YAML).
pub const MAX_FETCH: usize = 1024 * 1024;
const FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

const K_BP: &str = "blueprints/";

pub const DOMAINS: [&str; 2] = ["automation", "script"];

// ------------------------------------------------------------------ YAML (bounded)

/// Deserialize seed that rebuilds a `serde_yaml_ng::Value` (tags included) while
/// spending one unit of `budget` per node; aliases are replayed by the parser, so
/// expansion is counted too.
struct Bounded<'a>(&'a Cell<usize>);

impl Bounded<'_> {
    fn spend<E: serde::de::Error>(&self) -> Result<(), E> {
        let left = self.0.get();
        if left == 0 {
            return Err(E::custom(format!("YAML too large (more than {MAX_NODES} nodes after expanding aliases)")));
        }
        self.0.set(left - 1);
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for Bounded<'_> {
    type Value = serde_yaml_ng::Value;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Bounded<'_> {
    type Value = serde_yaml_ng::Value;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("any YAML value")
    }
    fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
        self.spend()?;
        Ok(serde_yaml_ng::Value::Bool(v))
    }
    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
        self.spend()?;
        Ok(serde_yaml_ng::Value::Number(v.into()))
    }
    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
        self.spend()?;
        Ok(serde_yaml_ng::Value::Number(v.into()))
    }
    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
        self.spend()?;
        Ok(serde_yaml_ng::Value::Number(v.into()))
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        self.spend()?;
        Ok(serde_yaml_ng::Value::String(v.to_owned()))
    }
    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
        self.spend()?;
        Ok(serde_yaml_ng::Value::String(v))
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        self.spend()?;
        Ok(serde_yaml_ng::Value::Null)
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        self.visit_unit()
    }
    fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        Bounded(self.0).deserialize(d)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        self.spend()?;
        let mut out = Vec::new();
        while let Some(v) = seq.next_element_seed(Bounded(self.0))? {
            out.push(v);
        }
        Ok(serde_yaml_ng::Value::Sequence(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        self.spend()?;
        let mut out = serde_yaml_ng::Mapping::new();
        while let Some(k) = map.next_key_seed(Bounded(self.0))? {
            let v = map.next_value_seed(Bounded(self.0))?;
            out.insert(k, v);
        }
        Ok(serde_yaml_ng::Value::Mapping(out))
    }
    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Self::Value, A::Error> {
        self.spend()?;
        let (tag, contents): (String, _) = data.variant()?;
        let value = contents.newtype_variant_seed(Bounded(self.0))?;
        Ok(serde_yaml_ng::Value::Tagged(Box::new(serde_yaml_ng::value::TaggedValue { tag: serde_yaml_ng::value::Tag::new(tag), value })))
    }
}

/// Parse YAML with the size and node limits.
pub fn parse_yaml(text: &str) -> Result<serde_yaml_ng::Value> {
    if text.len() > MAX_YAML {
        bail!("YAML too large ({} KiB, max {} KiB)", text.len() / 1024, MAX_YAML / 1024);
    }
    if text.trim().is_empty() {
        return Ok(serde_yaml_ng::Value::Null);
    }
    let budget = Cell::new(MAX_NODES);
    let de = serde_yaml_ng::Deserializer::from_str(text);
    Bounded(&budget).deserialize(de).map_err(|e| anyhow!("invalid YAML: {e}"))
}

fn tag_name(t: &serde_yaml_ng::value::TaggedValue) -> String {
    t.tag.to_string().trim_start_matches('!').to_owned()
}

fn yaml_key(k: &serde_yaml_ng::Value) -> String {
    match k {
        serde_yaml_ng::Value::String(s) => s.clone(),
        serde_yaml_ng::Value::Bool(b) => b.to_string(),
        serde_yaml_ng::Value::Number(n) => n.to_string(),
        serde_yaml_ng::Value::Null => "null".into(),
        other => serde_yaml_ng::to_string(other).unwrap_or_default().trim().to_owned(),
    }
}

fn num_json(n: &serde_yaml_ng::Number) -> Value {
    n.as_i64()
        .map(|i| json!(i))
        .or_else(|| n.as_u64().map(|u| json!(u)))
        .or_else(|| n.as_f64().and_then(|f| serde_json::Number::from_f64(f).map(Value::Number)))
        .unwrap_or(Value::Null)
}

/// YAML → JSON, replacing every `!input name` with the resolved input value.
/// Any other tag is an error (blueprints must be self contained).
pub fn substitute(v: &serde_yaml_ng::Value, inputs: &Map<String, Value>) -> Result<Value> {
    use serde_yaml_ng::Value as Y;
    Ok(match v {
        Y::Null => Value::Null,
        Y::Bool(b) => json!(b),
        Y::Number(n) => num_json(n),
        Y::String(s) => json!(s),
        Y::Sequence(s) => Value::Array(s.iter().map(|x| substitute(x, inputs)).collect::<Result<_>>()?),
        Y::Mapping(m) => {
            let mut o = Map::new();
            for (k, x) in m {
                o.insert(yaml_key(k), substitute(x, inputs)?);
            }
            Value::Object(o)
        }
        Y::Tagged(t) => match tag_name(t).as_str() {
            "input" => {
                let name = t.value.as_str().ok_or_else(|| anyhow!("!input needs an input name"))?;
                inputs.get(name).cloned().ok_or_else(|| anyhow!("unknown input '{name}'"))?
            }
            other => bail!("YAML tag !{other} is not supported in blueprints"),
        },
    })
}

/// Plain YAML → JSON (tags kept as their literal value). For metadata only.
fn to_json(v: &serde_yaml_ng::Value) -> Value {
    substitute(v, &Map::new()).unwrap_or_else(|_| match v {
        serde_yaml_ng::Value::Tagged(t) => to_json(&t.value),
        serde_yaml_ng::Value::Mapping(m) => Value::Object(m.iter().map(|(k, x)| (yaml_key(k), to_json(x))).collect()),
        serde_yaml_ng::Value::Sequence(s) => Value::Array(s.iter().map(to_json).collect()),
        _ => Value::Null,
    })
}

/// Every `!input` name referenced in a YAML tree.
fn referenced_inputs(v: &serde_yaml_ng::Value, out: &mut Vec<String>) {
    match v {
        serde_yaml_ng::Value::Sequence(s) => s.iter().for_each(|x| referenced_inputs(x, out)),
        serde_yaml_ng::Value::Mapping(m) => m.iter().for_each(|(_, x)| referenced_inputs(x, out)),
        serde_yaml_ng::Value::Tagged(t) if tag_name(t) == "input" => {
            if let Some(n) = t.value.as_str() {
                if !out.iter().any(|x| x == n) {
                    out.push(n.to_owned());
                }
            }
        }
        _ => {}
    }
}

// ------------------------------------------------------------------ model

#[derive(Debug, Clone, Serialize)]
pub struct Input {
    /// Key used by `!input`.
    pub key: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Present ⇒ optional.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// `{selector_type: {options}}`, or null for a free-form value.
    pub selector: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    pub required: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct InputSection {
    pub key: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub collapsed: bool,
}

#[derive(Debug, Clone)]
pub struct Blueprint {
    pub domain: String,
    pub path: String,
    pub name: String,
    pub description: String,
    pub author: Option<String>,
    pub min_version: Option<String>,
    pub source_url: Option<String>,
    pub inputs: Vec<Input>,
    pub sections: Vec<InputSection>,
    /// Document without the `blueprint:` header (still tagged).
    pub body: serde_yaml_ng::Mapping,
    pub yaml: String,
    pub builtin: bool,
    pub imported_at: Option<DateTime<Utc>>,
}

/// What is persisted: the original YAML (tags intact) plus provenance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredBlueprint {
    pub domain: String,
    pub path: String,
    pub yaml: String,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub imported_at: Option<DateTime<Utc>>,
}

/// `use_blueprint:` of an automation or script.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct UseBlueprint {
    pub path: String,
    #[serde(default)]
    pub input: Map<String, Value>,
}

impl Blueprint {
    pub fn summary(&self) -> Value {
        json!({
            "domain": self.domain,
            "path": self.path,
            "name": self.name,
            "description": self.description,
            "author": self.author,
            "min_version": self.min_version,
            "source_url": self.source_url,
            "builtin": self.builtin,
            "imported_at": self.imported_at,
            "input_count": self.inputs.len(),
        })
    }

    pub fn details(&self) -> Value {
        let mut v = self.summary();
        v["inputs"] = json!(self.inputs);
        v["sections"] = json!(self.sections);
        v["yaml"] = json!(self.yaml);
        v
    }

    pub fn input(&self, key: &str) -> Option<&Input> {
        self.inputs.iter().find(|i| i.key == key)
    }
}

fn str_of(m: &Map<String, Value>, k: &str) -> Option<String> {
    m.get(k).and_then(|v| match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

/// Validate a blueprint path: relative, `a-z0-9_.-` segments, `.yaml`/`.yml`.
pub fn check_path(path: &str) -> Result<()> {
    let ok_seg = |s: &str| !s.is_empty() && s != "." && s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if path.len() > 200 || !path.split('/').all(ok_seg) || !(path.ends_with(".yaml") || path.ends_with(".yml")) {
        bail!("invalid blueprint path '{path}' (expected e.g. author/name.yaml)");
    }
    Ok(())
}

/// Parse a blueprint document.
pub fn parse(text: &str, path: &str) -> Result<Blueprint> {
    check_path(path)?;
    let doc = parse_yaml(text)?;
    let serde_yaml_ng::Value::Mapping(mut body) = doc else { bail!("a blueprint must be a YAML mapping") };
    let header = body.remove("blueprint").ok_or_else(|| anyhow!("not a blueprint: missing the 'blueprint:' section"))?;
    let serde_yaml_ng::Value::Mapping(header) = header else { bail!("'blueprint:' must be a mapping") };
    let input_yaml = header.get("input").cloned();
    let meta = match to_json(&serde_yaml_ng::Value::Mapping(header)) {
        Value::Object(o) => o,
        _ => Map::new(),
    };
    let name = str_of(&meta, "name").filter(|s| !s.trim().is_empty()).ok_or_else(|| anyhow!("blueprint needs a name"))?;
    let domain = str_of(&meta, "domain").ok_or_else(|| anyhow!("blueprint needs a domain"))?;
    if !DOMAINS.contains(&domain.as_str()) {
        bail!("unsupported blueprint domain '{domain}' (automation or script)");
    }
    let mut inputs = vec![];
    let mut sections = vec![];
    if let Some(serde_yaml_ng::Value::Mapping(m)) = input_yaml {
        for (k, v) in m {
            let key = yaml_key(&k);
            let def = match to_json(&v) {
                Value::Object(o) => o,
                Value::Null => Map::new(),
                _ => bail!("input '{key}' must be a mapping"),
            };
            // Section (HA 2024.6+): a mapping with its own `input:` mapping.
            if let Some(Value::Object(sub)) = def.get("input") {
                sections.push(InputSection {
                    key: key.clone(),
                    name: str_of(&def, "name").unwrap_or_else(|| key.clone()),
                    icon: str_of(&def, "icon"),
                    description: str_of(&def, "description").unwrap_or_default(),
                    collapsed: def.get("collapsed").and_then(Value::as_bool).unwrap_or(false),
                });
                for (ik, iv) in sub {
                    inputs.push(make_input(ik, iv, Some(&key))?);
                }
            } else {
                inputs.push(make_input(&key, &Value::Object(def), None)?);
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    for i in &inputs {
        if !seen.insert(i.key.as_str()) {
            bail!("input '{}' is declared twice", i.key);
        }
    }
    let mut used = vec![];
    referenced_inputs(&serde_yaml_ng::Value::Mapping(body.clone()), &mut used);
    if let Some(missing) = used.iter().find(|u| !inputs.iter().any(|i| &i.key == *u)) {
        bail!("!input {missing} is used but not declared under blueprint.input");
    }
    match domain.as_str() {
        "automation" => {
            if !["trigger", "triggers"].iter().any(|k| body.contains_key(*k)) {
                bail!("automation blueprint needs triggers");
            }
        }
        _ => {
            if !body.contains_key("sequence") {
                bail!("script blueprint needs a sequence");
            }
        }
    }
    Ok(Blueprint {
        domain,
        path: path.to_owned(),
        name,
        description: str_of(&meta, "description").unwrap_or_default(),
        author: str_of(&meta, "author"),
        min_version: meta
            .get("homeassistant")
            .and_then(|h| h.get("min_version"))
            .and_then(|v| v.as_str().map(str::to_owned).or_else(|| v.as_f64().map(|f| f.to_string()))),
        source_url: str_of(&meta, "source_url").and_then(|u| web_url(&u)),
        inputs,
        sections,
        body,
        yaml: text.to_owned(),
        builtin: false,
        imported_at: None,
    })
}

fn make_input(key: &str, v: &Value, section: Option<&str>) -> Result<Input> {
    let empty = Map::new();
    let o = match v {
        Value::Object(o) => o,
        Value::Null => &empty,
        _ => bail!("input '{key}' must be a mapping"),
    };
    let default = o.get("default").cloned();
    Ok(Input {
        key: key.to_owned(),
        name: str_of(o, "name").unwrap_or_else(|| key.to_owned()),
        description: str_of(o, "description").unwrap_or_default(),
        required: default.is_none(),
        default,
        selector: o.get("selector").cloned().unwrap_or(Value::Null),
        section: section.map(str::to_owned),
    })
}

// ------------------------------------------------------------------ selectors

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

fn str_or_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect(),
        _ => vec![],
    }
}

/// Entity filters of an entity selector: legacy top-level `domain`/`device_class`
/// plus the `filter:` list (any filter may match).
fn entity_filters(opts: &Map<String, Value>) -> Vec<(Vec<String>, Vec<String>)> {
    let mut out = vec![];
    let top = (str_or_list(opts.get("domain")), str_or_list(opts.get("device_class")));
    if !top.0.is_empty() || !top.1.is_empty() {
        out.push(top);
    }
    let filters: Vec<Value> = match opts.get("filter") {
        Some(Value::Array(a)) => a.clone(),
        Some(o @ Value::Object(_)) => vec![o.clone()],
        _ => vec![],
    };
    for f in filters {
        let d = str_or_list(f.get("domain"));
        let c = str_or_list(f.get("device_class"));
        if !d.is_empty() || !c.is_empty() {
            out.push((d, c));
        }
    }
    out
}

fn check_entity(hub: Option<&Hub>, id: &str, filters: &[(Vec<String>, Vec<String>)]) -> Result<()> {
    let Some((domain, _)) = id.split_once('.') else { bail!("'{id}' is not an entity id") };
    if filters.is_empty() {
        return Ok(());
    }
    let class = hub.and_then(|h| h.states.get(id)).and_then(|s| s.attributes.get("device_class").and_then(Value::as_str).map(str::to_owned));
    let ok = filters.iter().any(|(doms, classes)| {
        (doms.is_empty() || doms.iter().any(|d| d == domain))
            // Unknown entity / no device_class yet: accept (it may not have loaded).
            && (classes.is_empty() || class.as_ref().is_none_or(|c| classes.contains(c)))
    });
    if !ok {
        let doms: Vec<&str> = filters.iter().flat_map(|(d, _)| d.iter().map(String::as_str)).collect();
        let classes: Vec<&str> = filters.iter().flat_map(|(_, c)| c.iter().map(String::as_str)).collect();
        bail!(
            "{id} does not match the selector (domain {}{})",
            if doms.is_empty() { "any".into() } else { doms.join("/") },
            if classes.is_empty() { String::new() } else { format!(", device_class {}", classes.join("/")) }
        );
    }
    Ok(())
}

fn many(v: &Value, multiple: bool) -> Result<Vec<Value>> {
    match v {
        Value::Array(a) if multiple => Ok(a.clone()),
        Value::Array(_) => bail!("expected a single value, got a list"),
        other => Ok(vec![other.clone()]),
    }
}

fn as_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Validate one input value against its selector (`{type: options}`).
/// Templates (strings with `{{`) are accepted where HA accepts them.
pub fn validate_selector(hub: Option<&Hub>, selector: &Value, v: &Value) -> Result<()> {
    let Some((kind, opts)) = selector.as_object().and_then(|o| o.iter().next()) else { return Ok(()) };
    let empty = Map::new();
    let opts = opts.as_object().unwrap_or(&empty);
    let multiple = opts.get("multiple").and_then(Value::as_bool).unwrap_or(false);
    match kind.as_str() {
        "entity" => {
            let filters = entity_filters(opts);
            let ids: Vec<Value> = match v {
                // Comma separated strings are accepted for multiple.
                Value::String(s) if multiple => s.split(',').map(|x| json!(x.trim())).collect(),
                other => many(other, multiple)?,
            };
            for id in ids {
                let id = id.as_str().ok_or_else(|| anyhow!("entity ids must be strings"))?;
                check_entity(hub, id, &filters)?;
            }
        }
        "device" | "area" | "floor" | "label" | "zone" | "config_entry" => {
            for x in many(v, multiple)? {
                if !x.is_string() {
                    bail!("expected a {kind} id");
                }
            }
        }
        "number" => {
            let n = as_number(v).ok_or_else(|| anyhow!("expected a number"))?;
            if let Some(min) = opts.get("min").and_then(as_number) {
                if n < min {
                    bail!("{n} is below the minimum {min}");
                }
            }
            if let Some(max) = opts.get("max").and_then(as_number) {
                if n > max {
                    bail!("{n} is above the maximum {max}");
                }
            }
        }
        "boolean" => {
            if !v.is_boolean() {
                bail!("expected true or false");
            }
        }
        "text" | "icon" | "color_temp" | "theme" | "language" | "conversation_agent" | "assist_pipeline" | "backup_location" => {
            if !(v.is_string() || v.is_number() || (multiple && v.is_array())) {
                bail!("expected text");
            }
        }
        "template" => {
            if !v.is_string() {
                bail!("expected a template string");
            }
        }
        "select" => {
            let options: Vec<String> = opts
                .get("options")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|o| {
                            o.as_str().map(str::to_owned).or_else(|| o.get("value").map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let custom = opts.get("custom_value").and_then(Value::as_bool).unwrap_or(false);
            for x in many(v, multiple)? {
                let s = x.as_str().map(str::to_owned).unwrap_or_else(|| x.to_string());
                if !custom && !options.is_empty() && !options.contains(&s) {
                    bail!("'{s}' is not one of {}", options.join(", "));
                }
            }
        }
        "time" => {
            let s = v.as_str().ok_or_else(|| anyhow!("expected a time (HH:MM:SS)"))?;
            parse_time(s)?;
        }
        "duration" => {
            parse_duration(v)?;
        }
        "date" | "datetime" => {
            if !v.is_string() {
                bail!("expected a {kind} string");
            }
        }
        "action" => {
            let list = match v {
                Value::Array(a) => a.clone(),
                Value::Null => vec![],
                o => vec![o.clone()],
            };
            validate_actions(&list, "action")?;
        }
        "trigger" => {
            for (i, t) in super::model::as_list(v).iter().enumerate() {
                parse_trigger(t).map_err(|e| anyhow!("trigger {}: {e}", i + 1))?;
            }
        }
        "condition" => {
            for (i, c) in super::model::as_list(v).iter().enumerate() {
                validate_condition(c).map_err(|e| anyhow!("condition {}: {e}", i + 1))?;
            }
        }
        "target" => {
            let o = v.as_object().ok_or_else(|| anyhow!("expected a target (entity_id / device_id / area_id)"))?;
            if let Some(k) = o.keys().find(|k| !matches!(k.as_str(), "entity_id" | "device_id" | "area_id" | "floor_id" | "label_id")) {
                bail!("unexpected target key '{k}'");
            }
            let filters = opts.get("entity").and_then(Value::as_object).map(entity_filters).unwrap_or_default();
            for id in crate::core::value_to_list(o.get("entity_id").unwrap_or(&Value::Null)) {
                check_entity(hub, &id, &filters)?;
            }
        }
        // object, state, attribute, color_rgb, location, media, … : any shape.
        _ => {}
    }
    Ok(())
}

/// Resolve the inputs of an instantiation: provided values, defaults, required check,
/// selector validation. Errors list every problem.
pub fn resolve_inputs(hub: Option<&Hub>, bp: &Blueprint, provided: &Map<String, Value>) -> Result<Map<String, Value>> {
    let mut out = Map::new();
    let mut errors = vec![];
    for i in &bp.inputs {
        match provided.get(&i.key).filter(|v| !is_empty(v)) {
            Some(v) => {
                if let Err(e) = validate_selector(hub, &i.selector, v) {
                    errors.push(format!("{}: {e:#}", i.name));
                }
                out.insert(i.key.clone(), v.clone());
            }
            None => match &i.default {
                Some(d) => {
                    out.insert(i.key.clone(), d.clone());
                }
                None => errors.push(format!("{}: required", i.name)),
            },
        }
    }
    if let Some(unknown) = provided.keys().find(|k| bp.input(k).is_none()) {
        errors.push(format!("unknown input '{unknown}'"));
    }
    if !errors.is_empty() {
        bail!("blueprint {}: {}", bp.path, errors.join("; "));
    }
    Ok(out)
}

/// Body with inputs substituted, as a JSON object.
fn render_body(hub: Option<&Hub>, bp: &Blueprint, provided: &Map<String, Value>) -> Result<Map<String, Value>> {
    let inputs = resolve_inputs(hub, bp, provided)?;
    match substitute(&serde_yaml_ng::Value::Mapping(bp.body.clone()), &inputs)? {
        Value::Object(o) => Ok(o),
        _ => bail!("blueprint body must be a mapping"),
    }
}

/// Build the effective automation: blueprint body + the automation's own id,
/// alias, description, enabled flag and `use_blueprint`.
pub fn instantiate_automation(hub: Option<&Hub>, bp: &Blueprint, a: &Automation) -> Result<Automation> {
    if bp.domain != "automation" {
        bail!("{} is a {} blueprint, not an automation blueprint", bp.path, bp.domain);
    }
    let use_bp = a.use_blueprint.clone().ok_or_else(|| anyhow!("not a blueprint automation"))?;
    let mut body = render_body(hub, bp, &use_bp.input)?;
    for k in ["id", "alias", "enabled", "last_triggered", "use_blueprint", "recovery"] {
        body.remove(k);
    }
    if body.get("description").is_some_and(|d| !d.is_string()) {
        body.remove("description");
    }
    let mut out: Automation = serde_json::from_value(Value::Object(body)).context("blueprint body")?;
    out.id = a.id.clone();
    out.alias = a.alias.clone();
    if !a.description.is_empty() {
        out.description = a.description.clone();
    }
    out.enabled = a.enabled;
    out.last_triggered = a.last_triggered;
    out.recovery = a.recovery;
    out.use_blueprint = Some(use_bp);
    Ok(out)
}

/// Same for scripts. Blueprint `variables:` become a leading `variables` step.
pub fn instantiate_script(hub: Option<&Hub>, bp: &Blueprint, s: &Script) -> Result<Script> {
    if bp.domain != "script" {
        bail!("{} is a {} blueprint, not a script blueprint", bp.path, bp.domain);
    }
    let use_bp = s.use_blueprint.clone().ok_or_else(|| anyhow!("not a blueprint script"))?;
    let mut body = render_body(hub, bp, &use_bp.input)?;
    let vars = body.remove("variables");
    for k in ["id", "alias", "use_blueprint"] {
        body.remove(k);
    }
    let mut out: Script = serde_json::from_value(Value::Object(body)).context("blueprint body")?;
    if let Some(Value::Object(v)) = vars {
        if !v.is_empty() {
            out.sequence.insert(0, json!({ "variables": v }));
        }
    }
    out.id = s.id.clone();
    out.alias = s.alias.clone();
    if !s.description.is_empty() {
        out.description = s.description.clone();
    }
    if s.icon.is_some() {
        out.icon = s.icon.clone();
    }
    out.use_blueprint = Some(use_bp);
    Ok(out)
}

// ------------------------------------------------------------------ built-ins

const BUILTINS: &[(&str, &str, &str)] = &[
    ("automation", "homeassistant/motion_light.yaml", include_str!("blueprints/motion_light.yaml")),
    ("automation", "homeassistant/notify_leaving_zone.yaml", include_str!("blueprints/notify_leaving_zone.yaml")),
    ("automation", "alfred/low_battery_notify.yaml", include_str!("blueprints/low_battery_notify.yaml")),
    ("script", "alfred/announce.yaml", include_str!("blueprints/announce.yaml")),
];

// ------------------------------------------------------------------ store

pub struct BlueprintStore {
    hub: Arc<Hub>,
    cache: Mutex<HashMap<(String, String), Arc<Blueprint>>>,
}

fn key(domain: &str, path: &str) -> String {
    format!("{K_BP}{domain}/{path}")
}

impl BlueprintStore {
    pub fn new(hub: Arc<Hub>) -> Self {
        Self { hub, cache: Mutex::new(HashMap::new()) }
    }

    fn builtin(domain: &str, path: &str) -> Option<Blueprint> {
        BUILTINS.iter().find(|(d, p, _)| *d == domain && *p == path).map(|(_, p, y)| {
            let mut bp = parse(y, p).expect("built-in blueprint parses");
            bp.builtin = true;
            bp
        })
    }

    pub fn is_builtin(domain: &str, path: &str) -> bool {
        BUILTINS.iter().any(|(d, p, _)| *d == domain && *p == path)
    }

    pub fn get(&self, domain: &str, path: &str) -> Option<Arc<Blueprint>> {
        let k = (domain.to_owned(), path.to_owned());
        if let Some(bp) = self.cache.lock().get(&k) {
            return Some(bp.clone());
        }
        let bp = match self.hub.storage.get::<StoredBlueprint>(&key(domain, path)).ok().flatten() {
            Some(s) => match parse(&s.yaml, &s.path) {
                Ok(mut bp) => {
                    bp.source_url = s.source_url.and_then(|u| web_url(&u)).or(bp.source_url);
                    bp.imported_at = s.imported_at;
                    bp
                }
                Err(e) => {
                    tracing::warn!("blueprint {domain}/{path}: {e:#}");
                    return None;
                }
            },
            None => Self::builtin(domain, path)?,
        };
        let bp = Arc::new(bp);
        self.cache.lock().insert(k, bp.clone());
        Some(bp)
    }

    pub fn list(&self, domain: Option<&str>) -> Vec<Arc<Blueprint>> {
        let mut out: Vec<Arc<Blueprint>> = vec![];
        let stored: Vec<(String, StoredBlueprint)> = self.hub.storage.scan(K_BP).unwrap_or_default();
        for (_, s) in stored {
            if domain.is_none_or(|d| d == s.domain) {
                if let Some(bp) = self.get(&s.domain, &s.path) {
                    out.push(bp);
                }
            }
        }
        for (d, p, _) in BUILTINS {
            if domain.is_none_or(|x| x == *d) && !out.iter().any(|b| b.domain == *d && b.path == *p) {
                if let Some(bp) = self.get(d, p) {
                    out.push(bp);
                }
            }
        }
        out.sort_by(|a, b| (&a.domain, a.name.to_lowercase()).cmp(&(&b.domain, b.name.to_lowercase())));
        out
    }

    /// Store a (parsed) blueprint. Built-in paths can be overridden only with `overwrite`.
    pub fn save(&self, bp: &Blueprint, overwrite: bool) -> Result<Arc<Blueprint>> {
        let exists = self.hub.storage.get::<StoredBlueprint>(&key(&bp.domain, &bp.path))?.is_some() || Self::is_builtin(&bp.domain, &bp.path);
        if exists && !overwrite {
            bail!("a blueprint already exists at {}/{} (re-import with overwrite to replace it)", bp.domain, bp.path);
        }
        let stored = StoredBlueprint {
            domain: bp.domain.clone(),
            path: bp.path.clone(),
            yaml: bp.yaml.clone(),
            source_url: bp.source_url.clone(),
            imported_at: Some(Utc::now()),
        };
        self.hub.storage.set(&key(&bp.domain, &bp.path), &stored)?;
        self.cache.lock().remove(&(bp.domain.clone(), bp.path.clone()));
        self.get(&bp.domain, &bp.path).ok_or_else(|| anyhow!("blueprint vanished after save"))
    }

    /// Remove a stored blueprint (a built-in one reverts to the shipped version).
    pub fn delete(&self, domain: &str, path: &str) -> Result<bool> {
        let existed = self.hub.storage.delete(&key(domain, path))?;
        self.cache.lock().remove(&(domain.to_owned(), path.to_owned()));
        Ok(existed)
    }
}

// ------------------------------------------------------------------ URL import

/// Where an import URL is really fetched from, and how to read the response.
#[derive(Debug, PartialEq)]
pub struct ImportSource {
    pub fetch_url: String,
    /// Discourse topic JSON: YAML sits in a code block of the first post.
    pub forum: bool,
    /// Suggested storage path.
    pub path: String,
}

/// `u` when it is an http(s) link (what the UI may open), else nothing: a stored or
/// YAML-provided `source_url` like `javascript:…` is dropped.
pub fn web_url(u: &str) -> Option<String> {
    let p = url::Url::parse(u.trim()).ok()?;
    (matches!(p.scheme(), "http" | "https") && p.host_str().is_some_and(|h| !h.is_empty())).then(|| p.to_string())
}

/// Hosts the assistant may import blueprints from without a person's confirmation (the
/// sources the UI and docs point to). Any other https host is fetched by the assistant only
/// after someone approves it: a URL path can carry data out.
pub const KNOWN_BLUEPRINT_HOSTS: &[&str] =
    &["github.com", "raw.githubusercontent.com", "gist.github.com", "gist.githubusercontent.com", "community.home-assistant.io"];

/// Is the URL fetched from a [`KNOWN_BLUEPRINT_HOSTS`] host (after the import mapping)?
pub fn known_blueprint_source(u: &str) -> bool {
    import_source(u)
        .ok()
        .and_then(|s| url::Url::parse(&s.fetch_url).ok())
        .and_then(|f| f.host_str().map(str::to_ascii_lowercase))
        .is_some_and(|h| KNOWN_BLUEPRINT_HOSTS.contains(&h.as_str()))
}

fn file_name(path: &str) -> String {
    let f = path.rsplit('/').next().unwrap_or("blueprint");
    let f = f.trim_end_matches(".yaml").trim_end_matches(".yml");
    format!("{}.yaml", slugify(if f.is_empty() { "blueprint" } else { f }))
}

/// Map a user-facing URL to the raw document: GitHub blob → raw, gist → raw,
/// community forum topic → its JSON, my.home-assistant.io redirect → its target.
pub fn import_source(u: &str) -> Result<ImportSource> {
    let mut url = url::Url::parse(u.trim()).with_context(|| format!("invalid URL {u}"))?;
    if url.scheme() != "https" {
        bail!("blueprint URLs must use https");
    }
    // A blueprint is a file: the query string and fragment are never sent (only the
    // my.home-assistant.io link keeps its `blueprint_url` parameter, read below).
    let my_link = url.host_str().is_some_and(|h| h.eq_ignore_ascii_case("my.home-assistant.io"));
    url.set_fragment(None);
    if !my_link {
        url.set_query(None);
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let segs: Vec<&str> = url.path_segments().map(|s| s.filter(|x| !x.is_empty()).collect()).unwrap_or_default();
    match host.as_str() {
        "my.home-assistant.io" => {
            let target = url
                .query_pairs()
                .find(|(k, _)| k == "blueprint_url")
                .map(|(_, v)| v.into_owned())
                .ok_or_else(|| anyhow!("my.home-assistant.io link without blueprint_url"))?;
            if target.contains("my.home-assistant.io") {
                bail!("nested my.home-assistant.io link");
            }
            import_source(&target)
        }
        "github.com" if segs.len() >= 5 && segs[2] == "blob" => Ok(ImportSource {
            fetch_url: format!("https://raw.githubusercontent.com/{}/{}/{}", segs[0], segs[1], segs[3..].join("/")),
            forum: false,
            path: format!("{}/{}", slugify(segs[0]), file_name(segs[segs.len() - 1])),
        }),
        "raw.githubusercontent.com" if segs.len() >= 4 => {
            Ok(ImportSource { fetch_url: url.to_string(), forum: false, path: format!("{}/{}", slugify(segs[0]), file_name(segs[segs.len() - 1])) })
        }
        "gist.github.com" if segs.len() >= 2 => Ok(ImportSource {
            fetch_url: format!("https://gist.githubusercontent.com/{}/{}/raw", segs[0], segs[1]),
            forum: false,
            path: format!("{}/{}.yaml", slugify(segs[0]), slugify(segs[1])),
        }),
        "community.home-assistant.io" => {
            // /t/<slug>/<id>[/<post>] or /t/<id>
            if segs.first() != Some(&"t") || segs.len() < 2 {
                bail!("expected a community topic URL (https://community.home-assistant.io/t/<slug>/<id>)");
            }
            let (slug, id) = match segs.get(2) {
                Some(id) if id.chars().all(|c| c.is_ascii_digit()) => (segs[1], *id),
                _ if segs[1].chars().all(|c| c.is_ascii_digit()) => ("topic", segs[1]),
                _ => bail!("community URL without a topic id"),
            };
            Ok(ImportSource {
                fetch_url: format!("https://community.home-assistant.io/t/{id}.json"),
                forum: true,
                path: format!("community/{}.yaml", slugify(slug)),
            })
        }
        _ => {
            let last = segs.last().copied().unwrap_or("blueprint");
            Ok(ImportSource { fetch_url: url.to_string(), forum: false, path: format!("{}/{}", slugify(&host), file_name(last)) })
        }
    }
}

/// First `<code>` block in a Discourse topic's first post that is a blueprint.
pub fn extract_forum_yaml(topic_json: &str) -> Result<String> {
    let v: Value = serde_json::from_str(topic_json).context("forum topic is not JSON")?;
    let cooked = v.pointer("/post_stream/posts/0/cooked").and_then(Value::as_str).ok_or_else(|| anyhow!("forum topic has no first post"))?;
    let mut rest = cooked;
    while let Some(start) = rest.find("<code") {
        let after = &rest[start..];
        let Some(open_end) = after.find('>') else { break };
        let body = &after[open_end + 1..];
        let Some(close) = body.find("</code>") else { break };
        let text = crate::util::xml_unescape(&body[..close]);
        if text.contains("blueprint:") && parse_yaml(&text).ok().is_some_and(|y| y.get("blueprint").is_some()) {
            return Ok(text);
        }
        rest = &body[close..];
    }
    bail!("no blueprint YAML code block found in the topic's first post")
}

/// Globally routable address (no loopback, private, link-local, CGNAT, multicast,
/// documentation, unique-local, …).
pub fn is_public_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] & 0xfe) == 18)
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            // 6to4 (2002::/16) embeds an IPv4 address: judge that one.
            if s[0] == 0x2002 {
                let [a, b] = s[1].to_be_bytes();
                let [c, d] = s[2].to_be_bytes();
                return is_public_ip(IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d)));
            }
            // Site-local (fec0::/10, deprecated but routed by some stacks) and Teredo (2001::/32).
            if (s[0] & 0xffc0) == 0xfec0 || (s[0] == 0x2001 && s[1] == 0) {
                return false;
            }
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[0] == 0x2001 && s[1] == 0x0db8)
                || s[0] == 0x0064
                || s[0] == 0x0100)
        }
    }
}

/// Scheme + literal-IP check applied to the URL and every redirect hop.
fn check_fetch_url(url: &url::Url, allow_private: bool) -> Result<()> {
    if url.scheme() != "https" {
        bail!("{url}: only https is allowed");
    }
    let blocked_ip = |ip: std::net::IpAddr| !allow_private && !is_public_ip(ip);
    match url.host() {
        Some(url::Host::Ipv4(ip)) if blocked_ip(ip.into()) => bail!("{url}: private or local addresses are not allowed"),
        Some(url::Host::Ipv6(ip)) if blocked_ip(ip.into()) => bail!("{url}: private or local addresses are not allowed"),
        Some(url::Host::Domain(d))
            if !allow_private && (d == "localhost" || d.ends_with(".localhost") || d.ends_with(".local") || d.ends_with(".internal")) =>
        {
            bail!("{url}: local host names are not allowed")
        }
        None => bail!("{url}: missing host"),
        _ => Ok(()),
    }
}

/// DNS resolver that drops non-public addresses, so the connection can only go
/// where the check said (no DNS rebinding to the LAN).
struct GuardedResolver {
    allow_private: bool,
}

impl reqwest::dns::Resolve for GuardedResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let allow = self.allow_private;
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let ok: Vec<std::net::SocketAddr> = addrs.into_iter().filter(|a| allow || is_public_ip(a.ip())).collect();
            if ok.is_empty() {
                return Err(format!("{host} resolves only to private or local addresses (blocked)").into());
            }
            Ok(Box::new(ok.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// GET with https-only, SSRF guard, redirect re-checks, timeout and size cap.
pub async fn fetch(u: &str, allow_private: bool) -> Result<String> {
    let url = url::Url::parse(u).with_context(|| format!("invalid URL {u}"))?;
    check_fetch_url(&url, allow_private)?;
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            attempt.error("too many redirects")
        } else if let Err(e) = check_fetch_url(attempt.url(), allow_private) {
            attempt.error(e.to_string())
        } else {
            attempt.follow()
        }
    });
    let client = reqwest::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(policy)
        .no_proxy()
        .dns_resolver(Arc::new(GuardedResolver { allow_private }))
        .build()?;
    let mut resp = client.get(url.clone()).header("user-agent", concat!("alfred/", env!("CARGO_PKG_VERSION"))).send().await?.error_for_status()?;
    if resp.content_length().is_some_and(|l| l as usize > MAX_FETCH) {
        bail!("{url}: response too large");
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        buf.extend_from_slice(&chunk);
        if buf.len() > MAX_FETCH {
            bail!("{url}: response too large");
        }
    }
    String::from_utf8(buf).map_err(|_| anyhow!("{url}: response is not UTF-8 text"))
}

/// Fetch and parse a blueprint from a URL. `path` overrides the suggested path.
pub async fn fetch_blueprint(u: &str, path: Option<&str>, allow_private: bool) -> Result<Blueprint> {
    let src = import_source(u)?;
    let body = fetch(&src.fetch_url, allow_private).await?;
    let yaml = if src.forum { extract_forum_yaml(&body)? } else { body };
    let path = path.map(str::to_owned).unwrap_or(src.path);
    let mut bp = parse(&yaml, &path)?;
    if bp.source_url.is_none() {
        bp.source_url = web_url(u);
    }
    Ok(bp)
}

/// Default path for pasted YAML: `<author or custom>/<name>.yaml`.
pub fn suggested_path(bp_name: &str, author: Option<&str>) -> String {
    let dir = author.map(slugify).filter(|a| !a.is_empty()).unwrap_or_else(|| "custom".into());
    format!("{dir}/{}.yaml", slugify(bp_name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::Storage;

    /// Shape of HA's official automation/blueprints/motion_light.yaml.
    pub const HA_MOTION_LIGHT: &str = r#"
blueprint:
  name: Motion-activated Light
  description: Turn on a light when motion is detected.
  domain: automation
  source_url: https://github.com/home-assistant/core/blob/dev/homeassistant/components/automation/blueprints/motion_light.yaml
  author: Home Assistant
  input:
    motion_entity:
      name: Motion Sensor
      selector:
        entity:
          filter:
            - device_class: occupancy
              domain: binary_sensor
            - device_class: motion
              domain: binary_sensor
    light_target:
      name: Light
      selector:
        target:
          entity:
            domain: light
    no_motion_wait:
      name: Wait time
      description: Time to leave the light on after last motion is detected.
      default: 120
      selector:
        number:
          min: 0
          max: 3600
          unit_of_measurement: seconds

# If motion is detected within the delay,
# we restart the script.
mode: restart
max_exceeded: silent

triggers:
  trigger: state
  entity_id: !input motion_entity
  from: "off"
  to: "on"

actions:
  - alias: "Turn on the light"
    action: light.turn_on
    target: !input light_target
  - alias: "Wait until there is no motion from device"
    wait_for_trigger:
      trigger: state
      entity_id: !input motion_entity
      from: "on"
      to: "off"
  - alias: "Wait the number of seconds that has been set"
    delay: !input no_motion_wait
  - alias: "Turn off the light"
    action: light.turn_off
    target: !input light_target
"#;

    /// Shape of HA's official automation/blueprints/notify_leaving_zone.yaml.
    pub const HA_NOTIFY_LEAVING_ZONE: &str = r#"
blueprint:
  name: Zone Notification
  description: Send a notification to a device when a person leaves a specific zone.
  domain: automation
  source_url: https://github.com/home-assistant/core/blob/dev/homeassistant/components/automation/blueprints/notify_leaving_zone.yaml
  author: Home Assistant
  input:
    person_entity:
      name: Person
      selector:
        entity:
          filter:
            domain: person
    zone_entity:
      name: Zone
      selector:
        entity:
          filter:
            domain: zone
    notify_device:
      name: Device to notify
      description: Device needs to run the official Home Assistant app to receive notifications.
      selector:
        device:
          filter:
            integration: mobile_app

triggers:
  trigger: state
  entity_id: !input person_entity

variables:
  zone_entity: !input zone_entity
  # This is the state of the person when it's in this zone.
  zone_state: "{{ states[zone_entity].name }}"
  person_entity: !input person_entity
  person_name: "{{ states[person_entity].name }}"

conditions:
  condition: template
  value_template: "{{ zone_entity == 'zone.home' and trigger.from_state.state == 'home' and trigger.to_state.state != 'home' or trigger.from_state.state == zone_state and trigger.to_state.state != zone_state }}"

actions:
  - alias: "Notify that a person has left the zone"
    domain: mobile_app
    type: notify
    device_id: !input notify_device
    message: "{{ person_name }} has left {{ zone_state }}"
"#;

    fn auto_using(path: &str, input: Value) -> Automation {
        serde_json::from_value(json!({ "id": "a1", "alias": "Hall light", "use_blueprint": { "path": path, "input": input } })).unwrap()
    }

    #[test]
    fn parses_official_motion_light() {
        let bp = parse(HA_MOTION_LIGHT, "homeassistant/motion_light.yaml").unwrap();
        assert_eq!(bp.name, "Motion-activated Light");
        assert_eq!(bp.domain, "automation");
        assert_eq!(bp.author.as_deref(), Some("Home Assistant"));
        assert_eq!(bp.inputs.len(), 3);
        let wait = bp.input("no_motion_wait").unwrap();
        assert!(!wait.required);
        assert_eq!(wait.default, Some(json!(120)));
        assert!(bp.input("motion_entity").unwrap().required);

        let a = auto_using("homeassistant/motion_light.yaml", json!({ "motion_entity": "binary_sensor.hall", "light_target": { "entity_id": "light.hall" } }));
        let out = instantiate_automation(None, &bp, &a).unwrap();
        assert_eq!(out.id, "a1");
        assert_eq!(out.alias, "Hall light");
        assert_eq!(out.mode, super::super::model::Mode::Restart);
        assert_eq!(out.triggers[0]["entity_id"], "binary_sensor.hall");
        assert_eq!(out.actions[0]["target"], json!({ "entity_id": "light.hall" }));
        assert_eq!(out.actions[1]["wait_for_trigger"]["entity_id"], "binary_sensor.hall");
        assert_eq!(out.actions[2]["delay"], 120, "default used");
        super::super::model::validate(&out).unwrap();
    }

    #[test]
    fn parses_official_notify_leaving_zone() {
        let bp = parse(HA_NOTIFY_LEAVING_ZONE, "homeassistant/notify_leaving_zone.yaml").unwrap();
        let a = auto_using(
            "homeassistant/notify_leaving_zone.yaml",
            json!({ "person_entity": "person.anna", "zone_entity": "zone.work", "notify_device": "dev123" }),
        );
        let out = instantiate_automation(None, &bp, &a).unwrap();
        // !input inside variables, referenced from templates.
        assert_eq!(out.variables["zone_entity"], "zone.work");
        assert_eq!(out.variables["person_name"], "{{ states[person_entity].name }}");
        assert_eq!(out.actions[0]["device_id"], "dev123");
        assert_eq!(out.conditions.len(), 1);
        super::super::model::validate(&out).unwrap();
        // Wrong domain is rejected by the entity filter.
        let bad = auto_using("x.yaml", json!({ "person_entity": "light.x", "zone_entity": "zone.work", "notify_device": "d" }));
        let e = instantiate_automation(None, &bp, &bad).unwrap_err().to_string();
        assert!(e.contains("Person") && e.contains("person"), "{e}");
    }

    #[test]
    fn required_inputs_and_unknown_inputs() {
        let bp = parse(HA_MOTION_LIGHT, "homeassistant/motion_light.yaml").unwrap();
        let e = instantiate_automation(None, &bp, &auto_using("p.yaml", json!({ "light_target": { "entity_id": "light.a" } }))).unwrap_err().to_string();
        assert!(e.contains("Motion Sensor: required"), "{e}");
        let e = instantiate_automation(
            None,
            &bp,
            &auto_using("p.yaml", json!({ "motion_entity": "binary_sensor.a", "light_target": { "entity_id": "light.a" }, "nope": 1 })),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("unknown input 'nope'"), "{e}");
        let e = instantiate_automation(
            None,
            &bp,
            &auto_using("p.yaml", json!({ "motion_entity": "binary_sensor.a", "light_target": { "entity_id": "switch.a" } })),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("switch.a"), "{e}");
        let e = instantiate_automation(
            None,
            &bp,
            &auto_using("p.yaml", json!({ "motion_entity": "binary_sensor.a", "light_target": { "entity_id": "light.a" }, "no_motion_wait": 99999 })),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("maximum"), "{e}");
    }

    #[test]
    fn input_substitution_everywhere_and_sections() {
        let y = r#"
blueprint:
  name: Everything
  domain: automation
  homeassistant:
    min_version: 2024.6.0
  input:
    main:
      name: Main
      icon: mdi:cog
      collapsed: true
      input:
        sensor:
          selector: { entity: { domain: sensor } }
        threshold:
          default: 10
          selector: { number: { min: 0, max: 100, step: 0.5, mode: slider } }
    extra_actions:
      default: []
      selector: { action: {} }
    extra_conditions:
      default: []
      selector: { condition: {} }
    when:
      default: "07:30:00"
      selector: { time: {} }
trigger_variables:
  s: !input sensor
triggers:
  - trigger: numeric_state
    entity_id: !input sensor
    above: !input threshold
  - trigger: time
    at: !input when
conditions: !input extra_conditions
variables:
  limit: !input threshold
  msg: "{{ states(s) }} over {{ limit }}"
actions:
  - choose:
      - conditions:
          - condition: numeric_state
            entity_id: !input sensor
            above: !input threshold
        sequence: !input extra_actions
"#;
        let bp = parse(y, "me/everything.yaml").unwrap();
        assert_eq!(bp.sections.len(), 1);
        assert!(bp.sections[0].collapsed);
        assert_eq!(bp.input("sensor").unwrap().section.as_deref(), Some("main"));
        assert_eq!(bp.min_version.as_deref(), Some("2024.6.0"));
        let a = auto_using(
            "me/everything.yaml",
            json!({ "sensor": "sensor.t", "threshold": 30, "extra_actions": [{ "action": "light.turn_on", "target": { "entity_id": "light.a" } }], "extra_conditions": [{ "condition": "state", "entity_id": "sun.sun", "state": "below_horizon" }] }),
        );
        let out = instantiate_automation(None, &bp, &a).unwrap();
        assert_eq!(out.trigger_variables["s"], "sensor.t");
        assert_eq!(out.triggers[0]["above"], 30);
        assert_eq!(out.triggers[1]["at"], "07:30:00");
        assert_eq!(out.conditions[0]["condition"], "state");
        assert_eq!(out.variables["limit"], 30);
        assert_eq!(out.actions[0]["choose"][0]["sequence"][0]["action"], "light.turn_on");
        super::super::model::validate(&out).unwrap();
        // Action selector input is validated as actions.
        let bad = auto_using("me/everything.yaml", json!({ "sensor": "sensor.t", "extra_actions": [{ "bogus": 1 }] }));
        assert!(instantiate_automation(None, &bp, &bad).unwrap_err().to_string().contains("unknown action"));
    }

    #[test]
    fn rejects_bad_documents() {
        assert!(parse("alias: x\ntriggers: []", "a/b.yaml").unwrap_err().to_string().contains("blueprint"));
        assert!(parse("blueprint: {name: x, domain: automation}\ntriggers: []\nactions: [{delay: !input nope}]", "a/b.yaml")
            .unwrap_err()
            .to_string()
            .contains("nope"));
        assert!(parse("blueprint: {name: x, domain: light}\n", "a/b.yaml").unwrap_err().to_string().contains("domain"));
        assert!(parse("blueprint: {name: x, domain: automation}\ntriggers: []\nactions: [{delay: !secret x}]", "a/b.yaml").is_ok(), "tag only fails on use");
        assert!(check_path("../etc/passwd.yaml").is_err());
        assert!(check_path("a/b.txt").is_err());
        assert!(check_path("homeassistant/motion_light.yaml").is_ok());
    }

    #[test]
    fn yaml_bomb_is_rejected() {
        let bomb = r#"
a: &a ["x","x","x","x","x","x","x","x","x","x"]
b: &b [*a,*a,*a,*a,*a,*a,*a,*a,*a,*a]
c: &c [*b,*b,*b,*b,*b,*b,*b,*b,*b,*b]
d: &d [*c,*c,*c,*c,*c,*c,*c,*c,*c,*c]
e: &e [*d,*d,*d,*d,*d,*d,*d,*d,*d,*d]
f: &f [*e,*e,*e,*e,*e,*e,*e,*e,*e,*e]
g: &g [*f,*f,*f,*f,*f,*f,*f,*f,*f,*f]
h: &h [*g,*g,*g,*g,*g,*g,*g,*g,*g,*g]
"#;
        let e = parse_yaml(bomb).unwrap_err().to_string();
        assert!(e.contains("too large") || e.contains("repetition"), "{e}");
        let big = "a: ".to_owned() + &"x".repeat(MAX_YAML + 1);
        assert!(parse_yaml(&big).unwrap_err().to_string().contains("too large"));
        // Small, legitimate aliases still work.
        let v = parse_yaml("base: &b {x: 1}\nother: *b\n").unwrap();
        assert_eq!(v["other"]["x"], serde_yaml_ng::Value::Number(1.into()));
    }

    #[test]
    fn selectors() {
        let ok = |s: Value, v: Value| validate_selector(None, &s, &v);
        assert!(ok(json!({"entity": {"domain": "light", "multiple": true}}), json!(["light.a", "light.b"])).is_ok());
        assert!(ok(json!({"entity": {"domain": "light"}}), json!(["light.a"])).is_err());
        assert!(ok(json!({"entity": {"filter": [{"domain": ["light", "switch"]}]}}), json!("switch.x")).is_ok());
        assert!(ok(json!({"entity": {}}), json!("nodot")).is_err());
        assert!(ok(json!({"number": {"min": 0, "max": 10, "step": 1}}), json!("5")).is_ok());
        assert!(ok(json!({"number": {"min": 0}}), json!(-1)).is_err());
        assert!(ok(json!({"boolean": {}}), json!("yes")).is_err());
        assert!(ok(json!({"select": {"options": ["a", {"label": "B", "value": "b"}]}}), json!("b")).is_ok());
        assert!(ok(json!({"select": {"options": ["a"]}}), json!("c")).is_err());
        assert!(ok(json!({"select": {"options": ["a"], "custom_value": true}}), json!("c")).is_ok());
        assert!(ok(json!({"time": {}}), json!("07:00")).is_ok());
        assert!(ok(json!({"time": {}}), json!("25:00")).is_err());
        assert!(ok(json!({"duration": {}}), json!({"hours": 1, "minutes": 5})).is_ok());
        assert!(ok(json!({"trigger": {}}), json!([{"trigger": "state", "entity_id": "a.b"}])).is_ok());
        assert!(ok(json!({"trigger": {}}), json!([{"trigger": "nope"}])).is_err());
        assert!(ok(json!({"condition": {}}), json!([{"condition": "nope"}])).is_err());
        assert!(ok(json!({"target": {"entity": {"domain": "light"}}}), json!({"area_id": "kitchen"})).is_ok());
        assert!(ok(json!({"target": {}}), json!({"bogus": 1})).is_err());
        assert!(ok(json!({"text": {"multiline": true}}), json!("hi")).is_ok());
        assert!(ok(json!({"template": {}}), json!("{{ 1 }}")).is_ok());
        assert!(ok(json!({"object": {}}), json!({"any": [1]})).is_ok());
        assert!(ok(json!({"device": {"multiple": true}}), json!(["a", "b"])).is_ok());
        assert!(ok(json!({"area": {}}), json!(5)).is_err());
    }

    #[test]
    fn device_class_checked_when_known() {
        let (st, _d) = Storage::temp();
        let hub = Hub::new(st, std::env::temp_dir()).unwrap();
        let mut attrs = Map::new();
        attrs.insert("device_class".into(), json!("door"));
        hub.set_state("binary_sensor.door", "off", attrs, crate::core::Context::new());
        let sel = json!({"entity": {"filter": [{"domain": "binary_sensor", "device_class": "motion"}]}});
        assert!(validate_selector(Some(&hub), &sel, &json!("binary_sensor.door")).is_err());
        assert!(validate_selector(Some(&hub), &sel, &json!("binary_sensor.unknown")).is_ok());
    }

    #[test]
    fn builtins_parse_and_store_roundtrip() {
        for (d, p, y) in BUILTINS {
            let bp = parse(y, p).unwrap_or_else(|e| panic!("{p}: {e:#}"));
            assert_eq!(&bp.domain, d);
        }
        let (st, _d) = Storage::temp();
        let hub = Hub::new(st, std::env::temp_dir()).unwrap();
        let store = BlueprintStore::new(hub);
        assert_eq!(store.list(None).len(), BUILTINS.len());
        assert!(store.get("automation", "homeassistant/motion_light.yaml").unwrap().builtin);
        let custom = parse(HA_NOTIFY_LEAVING_ZONE, "me/zone.yaml").unwrap();
        store.save(&custom, false).unwrap();
        assert!(store.save(&custom, false).is_err(), "no silent overwrite");
        store.save(&custom, true).unwrap();
        assert_eq!(store.list(Some("automation")).len(), BUILTINS.iter().filter(|b| b.0 == "automation").count() + 1);
        assert!(store.delete("automation", "me/zone.yaml").unwrap());
        assert!(store.get("automation", "me/zone.yaml").is_none());
    }

    #[test]
    fn url_mapping() {
        let s = import_source("https://github.com/home-assistant/core/blob/dev/homeassistant/components/automation/blueprints/motion_light.yaml").unwrap();
        assert_eq!(s.fetch_url, "https://raw.githubusercontent.com/home-assistant/core/dev/homeassistant/components/automation/blueprints/motion_light.yaml");
        assert_eq!(s.path, "home_assistant/motion_light.yaml");
        let s = import_source("https://community.home-assistant.io/t/motion-light-with-override/123456").unwrap();
        assert_eq!(s.fetch_url, "https://community.home-assistant.io/t/123456.json");
        assert!(s.forum);
        assert_eq!(s.path, "community/motion_light_with_override.yaml");
        let s = import_source("https://my.home-assistant.io/redirect/blueprint_import/?blueprint_url=https%3A%2F%2Fgist.github.com%2Fbob%2Fabc123").unwrap();
        assert_eq!(s.fetch_url, "https://gist.githubusercontent.com/bob/abc123/raw");
        assert!(import_source("http://github.com/a/b/blob/main/x.yaml").is_err());
        assert!(import_source("file:///etc/passwd").is_err());
    }

    #[test]
    fn import_urls_never_send_query_or_fragment() {
        let s = import_source("https://example.com/bp/zone.yaml?home=secret-data&x=1#frag").unwrap();
        assert_eq!(s.fetch_url, "https://example.com/bp/zone.yaml");
        let s = import_source("https://raw.githubusercontent.com/a/b/main/x.yaml?token=abc").unwrap();
        assert_eq!(s.fetch_url, "https://raw.githubusercontent.com/a/b/main/x.yaml");
        let s = import_source("https://user:pw@example.com/x.yaml").unwrap();
        assert_eq!(s.fetch_url, "https://example.com/x.yaml");
        // The nested my-link target is cleaned too.
        let s = import_source("https://my.home-assistant.io/redirect/blueprint_import/?blueprint_url=https%3A%2F%2Fexample.com%2Fa.yaml%3Fq%3D1").unwrap();
        assert_eq!(s.fetch_url, "https://example.com/a.yaml");
    }

    #[test]
    fn known_hosts_and_web_links() {
        assert!(known_blueprint_source("https://github.com/home-assistant/core/blob/dev/x/motion_light.yaml"));
        assert!(known_blueprint_source("https://gist.github.com/bob/abc123"));
        assert!(known_blueprint_source("https://community.home-assistant.io/t/x/123"));
        assert!(known_blueprint_source("https://my.home-assistant.io/redirect/blueprint_import/?blueprint_url=https%3A%2F%2Fgist.github.com%2Fbob%2Fabc123"));
        assert!(!known_blueprint_source("https://attacker.example/collect/secret.yaml"));
        assert!(!known_blueprint_source("https://github.com.attacker.example/x.yaml"));
        assert!(!known_blueprint_source("https://my.home-assistant.io/redirect/blueprint_import/?blueprint_url=https%3A%2F%2Fattacker.example%2Fa"));
        assert_eq!(web_url("https://github.com/x").as_deref(), Some("https://github.com/x"));
        assert_eq!(web_url("javascript:alert(1)"), None);
        assert_eq!(web_url("data:text/html,x"), None);
        let yaml = "blueprint:\n  name: X\n  domain: automation\n  source_url: \"javascript:alert(1)\"\ntriggers: []\nactions: []\n";
        assert_eq!(parse(yaml, "me/x.yaml").unwrap().source_url, None);
    }

    #[test]
    fn forum_extraction() {
        let cooked = format!(
            "<p>Here:</p><pre><code class=\"lang-yaml\">{}</code></pre>",
"blueprint:\n  name: Fancy &amp; nice\n  domain: automation\n  input:\n    e: {}\ntriggers:\n  - trigger: state\n    entity_id: !input e\n    to: &quot;on&quot;\n"
        );
        let topic = json!({ "post_stream": { "posts": [{ "cooked": cooked }] } }).to_string();
        let y = extract_forum_yaml(&topic).unwrap();
        assert!(y.contains("Fancy & nice") && y.contains("to: \"on\""), "{y}");
        assert!(extract_forum_yaml(&json!({ "post_stream": { "posts": [{ "cooked": "<p>no code</p>" }] } }).to_string()).is_err());
    }

    #[test]
    fn ssrf_guard() {
        use std::net::IpAddr;
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "192.168.1.1",
            "172.16.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.0.1",
            "2002:c0a8:0101::1",
            "2002:7f00:0001::",
            "fec0::1",
            "2001:0:4136:e378::1",
            "64:ff9b::7f00:1",
        ] {
            assert!(!is_public_ip(ip.parse::<IpAddr>().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "140.82.112.3", "2606:4700::1111", "2002:0101:0101::1"] {
            assert!(is_public_ip(ip.parse::<IpAddr>().unwrap()), "{ip}");
        }
        let u = |s: &str| url::Url::parse(s).unwrap();
        assert!(check_fetch_url(&u("https://127.0.0.1/x.yaml"), false).is_err());
        assert!(check_fetch_url(&u("https://[::1]/x.yaml"), false).is_err());
        assert!(check_fetch_url(&u("https://169.254.169.254/latest"), false).is_err());
        assert!(check_fetch_url(&u("https://localhost/x"), false).is_err());
        assert!(check_fetch_url(&u("http://example.com/x"), false).is_err());
        assert!(check_fetch_url(&u("https://example.com/x"), false).is_ok());
        assert!(check_fetch_url(&u("https://192.168.1.2/x"), true).is_ok(), "admin opt-in");
    }

    #[tokio::test]
    async fn fetch_refuses_hosts_resolving_to_loopback() {
        // `localhost.` style names are caught by the name check; a name that resolves to
        // loopback is caught by the resolver (no network needed: resolves locally).
        let e = fetch("https://localhost/x.yaml", false).await.unwrap_err().to_string();
        assert!(e.contains("not allowed"), "{e}");
        use reqwest::dns::Resolve;
        let name: reqwest::dns::Name = "localhost".parse().unwrap();
        let blocked = GuardedResolver { allow_private: false }.resolve(name).await;
        assert!(blocked.is_err(), "loopback-only name refused by the resolver");
        let name: reqwest::dns::Name = "localhost".parse().unwrap();
        assert!(GuardedResolver { allow_private: true }.resolve(name).await.is_ok(), "admin opt-in");
    }
}
