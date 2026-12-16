//! Local intent engine: offline Assist for common English commands, no LLM.
//!
//! [`handle`] returns `None` when the sentence is not understood or names
//! nothing that exists, so callers can fall back to the AI assistant.

use crate::core::services::is_on_state;
use crate::core::{Context, Hub, State, Target};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IntentResult {
    pub reply: String,
    pub intent: String,
    /// Entities the intent resolved to (candidates for `clarify`).
    pub entities: Vec<String>,
    /// Entities whose state or attributes changed.
    pub changed: Vec<String>,
    /// `reply` is this hub message (translated by the UI; the spoken text is its English).
    #[serde(skip)]
    pub msg: Option<crate::i18n::Msg>,
}

/// Domains a plain "turn on/off" applies to.
const ON_OFF_DOMAINS: &[&str] = &["light", "switch", "fan", "input_boolean", "media_player", "climate", "siren", "humidifier", "automation", "script"];

/// Lowercase, drop apostrophes, turn punctuation into spaces (keeps `%` and
/// decimal points), map `°` to ` degrees`, collapse whitespace.
pub fn normalize(text: &str) -> String {
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    let mut out = String::with_capacity(chars.len());
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '\'' | '’' | '`' => {}
            '°' => out.push_str(" degrees "),
            '%' => out.push_str(" %"),
            '.' if i > 0 && chars[i - 1].is_ascii_digit() && chars.get(i + 1).is_some_and(char::is_ascii_digit) => out.push('.'),
            c if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    let mut s = out.split_whitespace().collect::<Vec<_>>().join(" ");
    for p in ["hey alfred ", "ok alfred ", "alfred ", "please ", "can you ", "could you ", "would you ", "please "] {
        if let Some(r) = s.strip_prefix(p) {
            s = r.to_owned();
        }
    }
    for p in [" please", " for me"] {
        if let Some(r) = s.strip_suffix(p) {
            s = r.to_owned();
        }
    }
    s
}

const STOPWORDS: &[&str] = &["the", "a", "an", "my", "our", "please"];

/// Stemmed significant tokens.
fn tokens(s: &str) -> Vec<String> {
    normalize(s)
        .split(' ')
        .filter(|t| !t.is_empty() && !STOPWORDS.contains(t))
        .map(|t| if t.len() > 3 && t.ends_with('s') && !t.ends_with("ss") { t[..t.len() - 1].to_owned() } else { t.to_owned() })
        .collect()
}

/// Similarity of a spoken phrase to a name, 0..=1 (1 = same words).
pub fn name_score(phrase: &str, name: &str) -> f64 {
    let p = tokens(phrase);
    let n = tokens(name);
    if p.is_empty() || n.is_empty() {
        return 0.0;
    }
    if p == n {
        return 1.0;
    }
    let ps: HashSet<&String> = p.iter().collect();
    let ns: HashSet<&String> = n.iter().collect();
    if ps == ns {
        return 0.98;
    }
    let inter = ps.intersection(&ns).count() as f64;
    if ps.is_subset(&ns) {
        // "ceiling" → "Ceiling Light"
        return 0.6 + 0.3 * ps.len() as f64 / ns.len() as f64;
    }
    if ns.is_subset(&ps) {
        // "the living room ceiling light thing" → "Ceiling Light"
        return 0.5 + 0.3 * ns.len() as f64 / ps.len() as f64;
    }
    let union = ps.union(&ns).count() as f64;
    let j = inter / union;
    if j >= 0.5 {
        0.3 + 0.3 * j
    } else {
        0.0
    }
}

#[derive(Debug, PartialEq)]
enum Resolved {
    /// Entities + label for replies.
    Found(Vec<String>, String),
    Ambiguous(Vec<String>),
    NotFound,
}

fn area_named(hub: &Arc<Hub>, phrase: &str) -> Option<crate::core::registry::Area> {
    hub.registry.areas().into_iter().find(|a| name_score(phrase, &a.name) >= 0.98 || tokens(phrase) == tokens(&a.id.replace('_', " ")))
}

fn visible(hub: &Arc<Hub>, s: &State) -> bool {
    hub.registry.entity(&s.entity_id).is_none_or(|e| !e.hidden && !e.disabled)
}

fn entities_in_area(hub: &Arc<Hub>, area_id: &str, domains: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = hub
        .registry
        .entities_in_area(area_id)
        .into_iter()
        .filter(|id| domains.iter().any(|d| id.starts_with(&format!("{d}."))))
        .filter(|id| hub.states.get(id).is_some_and(|s| visible(hub, &s)))
        .collect();
    v.sort();
    v
}

/// Names an entity can be called by.
fn names_of(hub: &Arc<Hub>, s: &State) -> Vec<String> {
    let mut n = vec![s.name(), s.object_id().replace('_', " ")];
    let entry = hub.registry.entity(&s.entity_id);
    if let Some(name) = entry.as_ref().and_then(|e| e.name.clone()) {
        n.push(name);
    }
    if let Some(e) = &entry {
        n.extend(e.aliases.iter().cloned());
    }
    if let Some(a) = s.attributes.get("aliases").and_then(Value::as_array) {
        n.extend(a.iter().filter_map(|x| x.as_str().map(str::to_owned)));
    }
    if let Some(area) = hub.registry.entity_area(&s.entity_id).and_then(|a| hub.registry.area(&a)) {
        let base: Vec<String> = n.clone();
        for b in base {
            if !tokens(&b).starts_with(&tokens(&area.name)) {
                n.push(format!("{} {b}", area.name));
            }
        }
    }
    n
}

fn resolve(hub: &Arc<Hub>, phrase: &str, domains: &[&str]) -> Resolved {
    static ALL_LIGHTS: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(?:all )?(?:of )?(?:the )?lights?(?: (?:in|on) (?:the )?(.+))?$").expect("regex"));
    static AREA_LIGHTS: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(?:all )?(?:of )?(?:the )?(.+?) lights?$").expect("regex"));
    let phrase = phrase.trim();
    let mut scored: Vec<(f64, String, String)> = hub
        .states
        .all()
        .into_iter()
        .filter(|s| domains.contains(&s.domain()) && visible(hub, s))
        .filter_map(|s| {
            let score = names_of(hub, &s).iter().map(|n| name_score(phrase, n)).fold(0.0, f64::max);
            // Prefer entities the registry knows about.
            // Unavailable entities (orphans, offline devices) only win when nothing live matches.
            let bonus = if hub.registry.entity(&s.entity_id).is_some() { 0.001 } else { 0.0 } - if s.state == "unavailable" { 0.1 } else { 0.0 };
            (score >= 0.5).then(|| (score + bonus, s.entity_id.clone(), s.name()))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    // An exact entity name beats group phrases ("Christmas Lights").
    if let Some(best) = scored.first().filter(|b| b.0 >= 0.98) {
        let ties: Vec<&(f64, String, String)> = scored.iter().filter(|c| c.0 >= 0.98 && (best.0 - c.0) < 0.0015).collect();
        return if ties.len() == 1 {
            Resolved::Found(vec![best.1.clone()], best.2.clone())
        } else {
            Resolved::Ambiguous(ties.iter().map(|c| c.1.clone()).collect())
        };
    }

    if domains.contains(&"light") {
        if let Some(c) = ALL_LIGHTS.captures(phrase) {
            return match c.get(1) {
                None => {
                    let ids: Vec<String> =
                        hub.states.domain("light").iter().filter(|s| visible(hub, s) && s.state != "unavailable").map(|s| s.entity_id.clone()).collect();
                    if ids.is_empty() {
                        Resolved::NotFound
                    } else {
                        Resolved::Found(ids, "all lights".into())
                    }
                }
                Some(a) => match area_named(hub, a.as_str()) {
                    Some(area) => found_or_none(entities_in_area(hub, &area.id, &["light"]), format!("the lights in {}", area.name)),
                    None => Resolved::NotFound,
                },
            };
        }
        if let Some(area) = AREA_LIGHTS.captures(phrase).and_then(|c| area_named(hub, &c[1])) {
            return found_or_none(entities_in_area(hub, &area.id, &["light"]), format!("the lights in {}", area.name));
        }
    }
    if let Some(area) = area_named(hub, phrase.strip_prefix("all ").unwrap_or(phrase)) {
        // A bare area: its lights if it has any, else every matching entity.
        if domains.contains(&"light") {
            let lights = entities_in_area(hub, &area.id, &["light"]);
            if !lights.is_empty() {
                return Resolved::Found(lights, format!("the lights in {}", area.name));
            }
        }
        return found_or_none(entities_in_area(hub, &area.id, domains), area.name);
    }

    let Some(best) = scored.first() else { return Resolved::NotFound };
    let ties: Vec<String> = scored.iter().filter(|c| best.0 - c.0 < 0.0015).map(|c| c.1.clone()).collect();
    if ties.len() == 1 {
        Resolved::Found(vec![best.1.clone()], best.2.clone())
    } else {
        Resolved::Ambiguous(ties)
    }
}

fn found_or_none(ids: Vec<String>, label: String) -> Resolved {
    if ids.is_empty() {
        Resolved::NotFound
    } else {
        Resolved::Found(ids, label)
    }
}

fn friendly(hub: &Arc<Hub>, id: &str) -> String {
    hub.states.get(id).map(|s| s.name()).unwrap_or_else(|| id.to_owned())
}

/// "A", "A and B", "A, B and C".
fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [a] => a.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn result(intent: &str, reply: String, entities: Vec<String>, changed: Vec<String>) -> Option<IntentResult> {
    Some(IntentResult { reply, intent: intent.into(), entities, changed, msg: None })
}

fn clarify(hub: &Arc<Hub>, ids: Vec<String>) -> Option<IntentResult> {
    let names: Vec<String> = ids.iter().take(3).map(|i| friendly(hub, i)).collect();
    let list = match names.as_slice() {
        [a, b] => format!("{a} or {b}"),
        [a, b, c] => format!("{a}, {b} or {c}"),
        _ => join_names(&names),
    };
    result("clarify", format!("Which one did you mean: {list}?"), ids, vec![])
}

/// Display value of a state ("20.6 °C", "open").
fn describe(s: &State) -> String {
    let unit = s.attributes.get("unit_of_measurement").and_then(Value::as_str).filter(|u| !u.is_empty());
    let dc = s.attributes.get("device_class").and_then(Value::as_str).unwrap_or("");
    let st = s.state.as_str();
    let text = match (s.domain(), dc, st) {
        ("binary_sensor", "door" | "window" | "opening" | "garage_door", "on") => "open",
        ("binary_sensor", "door" | "window" | "opening" | "garage_door", "off") => "closed",
        ("binary_sensor", "motion" | "occupancy" | "presence", "on") => "detecting motion",
        ("binary_sensor", "motion" | "occupancy" | "presence", "off") => "clear",
        (_, _, "not_home") => "away",
        (_, _, "above_horizon") => "above the horizon",
        (_, _, "below_horizon") => "below the horizon",
        _ => st,
    };
    match unit {
        Some(u) => format!("{text} {u}"),
        None => text.replace('_', " "),
    }
}

fn snapshot(hub: &Arc<Hub>, ids: &[String]) -> Vec<Option<(String, Map<String, Value>)>> {
    ids.iter().map(|i| hub.states.get(i).map(|s| (s.state, s.attributes))).collect()
}

/// Permission check for intent service calls: `(domain, service, entity ids)`
/// → `Err(reason)` to refuse. Voice pipelines run [`handle`] inside
/// [`GATE`]`.scope(…)` so spoken commands get the same gating as the AI tools.
pub type Gate = Arc<dyn Fn(&str, &str, &[String]) -> Result<(), Refusal> + Send + Sync>;

/// Why the gate refused: English reason, and a hub message to say instead when there is one.
#[derive(Debug, Clone)]
pub struct Refusal {
    pub text: String,
    pub msg: Option<crate::i18n::Msg>,
}

impl Refusal {
    pub fn msg(m: crate::i18n::Msg) -> Self {
        Refusal { text: m.en(), msg: Some(m) }
    }
}

impl From<String> for Refusal {
    fn from(text: String) -> Self {
        Refusal { text, msg: None }
    }
}

impl From<&str> for Refusal {
    fn from(text: &str) -> Self {
        Refusal { text: text.to_owned(), msg: None }
    }
}

tokio::task_local! {
    pub static GATE: Gate;
    /// Who is speaking / typing (#44): intent service calls, and the scripts and scenes they
    /// start, run as this caller ([`Hub::call_service_by`]). Unset: the hub (tests, tools).
    pub static ACTOR: Option<Arc<crate::auth::Actor>>;
}

/// Run `fut` (intent handling) with `gate` and as `actor` (see [`GATE`], [`ACTOR`]).
pub async fn scoped<F: std::future::Future>(gate: Gate, actor: Option<Arc<crate::auth::Actor>>, fut: F) -> F::Output {
    GATE.scope(gate, ACTOR.scope(actor, fut)).await
}

async fn call(hub: &Arc<Hub>, domain: &str, service: &str, ids: &[String], data: Value, ctx: &Context) -> Result<Vec<String>, Refusal> {
    if let Ok(Err(e)) = GATE.try_with(|g| g(domain, service, ids)) {
        return Err(e);
    }
    let actor = ACTOR.try_with(|a| a.clone()).ok().flatten();
    let before = snapshot(hub, ids);
    hub.call_service_by(actor.as_ref(), domain, service, Target::entities(ids.iter().cloned()), data.as_object().cloned().unwrap_or_default(), ctx.clone())
        .await
        .map_err(|e| Refusal::from(format!("{e:#}")))?;
    let after = snapshot(hub, ids);
    Ok(ids.iter().zip(before.iter().zip(after.iter())).filter(|(_, (b, a))| b != a).map(|(id, _)| id.clone()).collect())
}

/// Run a service and build the reply.
#[allow(clippy::too_many_arguments)]
async fn act(
    hub: &Arc<Hub>,
    intent: &str,
    domain: &str,
    service: &str,
    ids: Vec<String>,
    data: Value,
    ctx: &Context,
    done: impl FnOnce(&str) -> String,
    label: String,
) -> Option<IntentResult> {
    let what = if ids.len() == 1 { friendly(hub, &ids[0]) } else { label };
    match call(hub, domain, service, &ids, data, ctx).await {
        Ok(changed) => result(intent, done(&what), ids, changed),
        Err(Refusal { msg: Some(m), .. }) => Some(IntentResult { reply: m.en(), intent: intent.into(), entities: ids, changed: vec![], msg: Some(m) }),
        Err(e) => result(intent, format!("Sorry, I couldn't do that: {}", e.text), ids, vec![]),
    }
}

fn domain_of(id: &str) -> &str {
    id.split('.').next().unwrap_or("")
}

static RE_ON_OFF: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(?:turn|switch|put) (on|off) (?:the )?(.+)$").expect("regex"));
static RE_ON_OFF_SUFFIX: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(?:turn|switch|put) (?:the )?(.+) (on|off)$").expect("regex"));
static RE_TOGGLE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^toggle (?:the )?(.+)$").expect("regex"));
static RE_BRIGHTNESS_OF: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^(?:set|change|put) (?:the )?brightness (?:of|for) (?:the )?(.+?) to (\d+(?:\.\d+)?)(?: ?%| percent)?$").expect("regex"));
static RE_BRIGHTNESS: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^(?:set|dim|brighten|change|put) (?:the )?(.+?)(?: brightness)? to (\d+(?:\.\d+)?)(?: ?%| percent)$").expect("regex"));
static RE_DEGREES: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^(?:set|change|put|turn) (?:the )?(.+?) to (\d+(?:\.\d+)?) ?(?:degrees?|deg)(?: celsius| fahrenheit| c| f)?$").expect("regex"));
static RE_SET_PLAIN: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(?:set|change|put) (?:the )?(.+?) to (\d+(?:\.\d+)?)$").expect("regex"));
static RE_OPEN_CLOSE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(open|close|shut) (?:the )?(.+)$").expect("regex"));
static RE_LOCK: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(lock|unlock) (?:the )?(.+)$").expect("regex"));
static RE_ACTIVATE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(?:activate|run|start|trigger|execute) (?:the )?(.+?)(?: (scene|script))?$").expect("regex"));
static RE_TEMP_IN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(?:what is|whats|what s|how warm is it|how cold is it|hows) (?:the )?(?:temperature|temp) (?:in|of) (?:the )?(.+)$|^how (?:warm|cold) is (?:it in )?(?:the )?(.+)$").expect("regex")
});
static RE_LIGHTS_ON: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^(?:which|what) lights are (?:on|turned on|still on)$|^are (?:there )?any lights (?:on|still on)$").expect("regex"));
static RE_IS: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(?:is|are) (?:the )?(.+?) (on|off|open|closed|locked|unlocked|home|away)$").expect("regex"));
static RE_WHAT: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(?:what is|whats|what s|what are|how is|hows|tell me) (?:the )?(?:state of (?:the )?|status of (?:the )?|value of (?:the )?)?(.+)$")
        .expect("regex")
});

/// Understand and execute `text`. `None`: not understood (or names nothing
/// known) — fall back to the AI assistant.
pub async fn handle(hub: &Arc<Hub>, text: &str, ctx: Context) -> Option<IntentResult> {
    let t = normalize(text);
    if t.is_empty() {
        return None;
    }

    if RE_LIGHTS_ON.is_match(&t) {
        let mut on: Vec<State> = hub.states.domain("light").into_iter().filter(|s| s.state == "on" && visible(hub, s)).collect();
        on.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
        let names: Vec<String> = on.iter().map(State::name).collect();
        let reply = match names.len() {
            0 => "No lights are on.".to_owned(),
            1 => format!("{} is on.", names[0]),
            _ => format!("{} are on.", join_names(&names)),
        };
        return result("list_lights_on", reply, on.into_iter().map(|s| s.entity_id).collect(), vec![]);
    }

    if let Some(c) = RE_TEMP_IN.captures(&t) {
        let area_phrase = c.get(1).or_else(|| c.get(2))?.as_str();
        let area = area_named(hub, area_phrase)?;
        let ids = hub.registry.entities_in_area(&area.id);
        let temps: Vec<(String, f64, String)> = ids
            .iter()
            .filter_map(|id| hub.states.get(id))
            .filter_map(|s| {
                let unit = s.attributes.get("unit_of_measurement").and_then(Value::as_str).unwrap_or("°C").to_owned();
                match s.domain() {
                    "sensor" if s.attributes.get("device_class").and_then(Value::as_str) == Some("temperature") => {
                        s.as_f64().map(|v| (s.entity_id.clone(), v, unit))
                    }
                    "climate" => s.attr_f64("current_temperature").map(|v| (s.entity_id.clone(), v, unit)),
                    _ => None,
                }
            })
            .collect();
        // Prefer dedicated sensors over thermostat readings.
        let sensors: Vec<&(String, f64, String)> = temps.iter().filter(|x| x.0.starts_with("sensor.")).collect();
        let use_: Vec<&(String, f64, String)> = if sensors.is_empty() { temps.iter().collect() } else { sensors };
        if use_.is_empty() {
            return result("get_temperature", format!("I don't know the temperature in {}.", area.name), vec![], vec![]);
        }
        let avg = use_.iter().map(|x| x.1).sum::<f64>() / use_.len() as f64;
        let avg = (avg * 10.0).round() / 10.0;
        return result(
            "get_temperature",
            format!("The temperature in {} is {} {}.", area.name, crate::integrations::demo::fmt_num(avg), use_[0].2),
            use_.iter().map(|x| x.0.clone()).collect(),
            vec![],
        );
    }

    let on_off = RE_ON_OFF
        .captures(&t)
        .map(|c| (c[1].to_owned(), c[2].to_owned()))
        .or_else(|| RE_ON_OFF_SUFFIX.captures(&t).map(|c| (c[2].to_owned(), c[1].to_owned())));
    if let Some((which, target)) = on_off {
        let service = if which == "on" { "turn_on" } else { "turn_off" };
        return match resolve(hub, &target, ON_OFF_DOMAINS) {
            Resolved::Found(ids, label) => act(hub, service, "homeassistant", service, ids, json!({}), &ctx, |w| format!("Turned {which} {w}."), label).await,
            Resolved::Ambiguous(ids) => clarify(hub, ids),
            Resolved::NotFound => None,
        };
    }
    if let Some(c) = RE_TOGGLE.captures(&t) {
        return match resolve(hub, &c[1], ON_OFF_DOMAINS) {
            Resolved::Found(ids, label) => act(hub, "toggle", "homeassistant", "toggle", ids, json!({}), &ctx, |w| format!("Toggled {w}."), label).await,
            Resolved::Ambiguous(ids) => clarify(hub, ids),
            Resolved::NotFound => None,
        };
    }

    let brightness = RE_BRIGHTNESS_OF.captures(&t).or_else(|| RE_BRIGHTNESS.captures(&t));
    if let Some(c) = brightness {
        let pct: f64 = c[2].parse().ok()?;
        let pct = pct.clamp(0.0, 100.0);
        return match resolve(hub, &c[1], &["light"]) {
            Resolved::Found(ids, label) => {
                let p = crate::integrations::demo::fmt_num(pct);
                act(hub, "set_brightness", "light", "turn_on", ids, json!({ "brightness_pct": pct }), &ctx, |w| format!("Set {w} to {p}%."), label).await
            }
            Resolved::Ambiguous(ids) => clarify(hub, ids),
            Resolved::NotFound => None,
        };
    }

    let degrees = RE_DEGREES
        .captures(&t)
        .map(|c| (c[1].to_owned(), c[2].to_owned(), true))
        .or_else(|| RE_SET_PLAIN.captures(&t).map(|c| (c[1].to_owned(), c[2].to_owned(), false)));
    if let Some((target, value, explicit_degrees)) = degrees {
        let v: f64 = value.parse().ok()?;
        let domains: &[&str] =
            if explicit_degrees { &["climate", "water_heater"] } else { &["climate", "water_heater", "light", "cover", "fan", "number", "input_number"] };
        let (ids, label) = match resolve(hub, &target, domains) {
            Resolved::Found(ids, label) => (ids, label),
            Resolved::Ambiguous(ids) => return clarify(hub, ids),
            Resolved::NotFound => return None,
        };
        let n = crate::integrations::demo::fmt_num(v);
        let dom = domain_of(&ids[0]).to_owned();
        let ids: Vec<String> = ids.into_iter().filter(|i| domain_of(i) == dom).collect();
        return match dom.as_str() {
            "climate" | "water_heater" => {
                let unit = hub
                    .states
                    .get(&ids[0])
                    .and_then(|s| s.attributes.get("unit_of_measurement").and_then(Value::as_str).map(str::to_owned))
                    .unwrap_or_else(|| "degrees".into());
                act(hub, "set_temperature", &dom, "set_temperature", ids, json!({ "temperature": v }), &ctx, |w| format!("Set {w} to {n} {unit}."), label).await
            }
            "light" => {
                act(
                    hub,
                    "set_brightness",
                    "light",
                    "turn_on",
                    ids,
                    json!({ "brightness_pct": v.clamp(0.0, 100.0) }),
                    &ctx,
                    |w| format!("Set {w} to {n}%."),
                    label,
                )
                .await
            }
            "cover" => {
                act(
                    hub,
                    "set_position",
                    "cover",
                    "set_cover_position",
                    ids,
                    json!({ "position": v.clamp(0.0, 100.0) }),
                    &ctx,
                    |w| format!("Set {w} to {n}%."),
                    label,
                )
                .await
            }
            "fan" => {
                act(
                    hub,
                    "set_percentage",
                    "fan",
                    "set_percentage",
                    ids,
                    json!({ "percentage": v.clamp(0.0, 100.0) }),
                    &ctx,
                    |w| format!("Set {w} to {n}%."),
                    label,
                )
                .await
            }
            _ => act(hub, "set_value", &dom, "set_value", ids, json!({ "value": v }), &ctx, |w| format!("Set {w} to {n}."), label).await,
        };
    }

    if let Some(c) = RE_OPEN_CLOSE.captures(&t) {
        let open = &c[1] == "open";
        return match resolve(hub, &c[2], &["cover", "valve"]) {
            Resolved::Found(ids, label) => {
                let dom = domain_of(&ids[0]).to_owned();
                let ids: Vec<String> = ids.into_iter().filter(|i| domain_of(i) == dom).collect();
                let svc = match (dom.as_str(), open) {
                    ("valve", true) => "open_valve",
                    ("valve", false) => "close_valve",
                    (_, true) => "open_cover",
                    (_, false) => "close_cover",
                };
                let verb = if open { "Opened" } else { "Closed" };
                act(hub, if open { "open_cover" } else { "close_cover" }, &dom, svc, ids, json!({}), &ctx, |w| format!("{verb} {w}."), label).await
            }
            Resolved::Ambiguous(ids) => clarify(hub, ids),
            Resolved::NotFound => None,
        };
    }

    if let Some(c) = RE_LOCK.captures(&t) {
        let svc = c[1].to_owned();
        return match resolve(hub, &c[2], &["lock"]) {
            Resolved::Found(ids, label) => {
                let verb = if svc == "lock" { "Locked" } else { "Unlocked" };
                act(hub, &svc, "lock", &svc, ids, json!({}), &ctx, |w| format!("{verb} {w}."), label).await
            }
            Resolved::Ambiguous(ids) => clarify(hub, ids),
            Resolved::NotFound => None,
        };
    }

    if let Some(c) = RE_ACTIVATE.captures(&t) {
        let domains: &[&str] = match c.get(2).map(|m| m.as_str()) {
            Some("scene") => &["scene"],
            Some("script") => &["script"],
            _ => &["scene", "script"],
        };
        return match resolve(hub, &c[1], domains) {
            Resolved::Found(ids, label) => {
                let ids = vec![ids[0].clone()];
                let dom = domain_of(&ids[0]).to_owned();
                act(hub, "activate", &dom, "turn_on", ids, json!({}), &ctx, |w| format!("Activated {w}."), label).await
            }
            Resolved::Ambiguous(ids) => clarify(hub, ids),
            Resolved::NotFound => None,
        };
    }

    if let Some(c) = RE_IS.captures(&t) {
        let want = c[2].to_owned();
        let (ids, _) = match resolve(hub, &c[1], &all_domains(hub)) {
            Resolved::Found(ids, label) => (ids, label),
            Resolved::Ambiguous(ids) => return clarify(hub, ids),
            Resolved::NotFound => return None,
        };
        let s = hub.states.get(&ids[0])?;
        let on = is_on_state(s.domain(), &s.state);
        let yes = match want.as_str() {
            "on" => on,
            "off" => !on && !s.is_unavailable(),
            "open" => matches!(s.state.as_str(), "open" | "opening" | "unlocked") || (s.domain() == "binary_sensor" && s.state == "on"),
            "closed" => matches!(s.state.as_str(), "closed" | "closing") || (s.domain() == "binary_sensor" && s.state == "off"),
            "home" => s.state == "home",
            "away" => s.state == "not_home",
            w => s.state == w,
        };
        let reply = format!("{}, {} is {}.", if yes { "Yes" } else { "No" }, s.name(), describe(&s));
        return result("query_state", reply, vec![s.entity_id.clone()], vec![]);
    }

    if let Some(c) = RE_WHAT.captures(&t) {
        let (ids, _) = match resolve(hub, &c[1], &all_domains(hub)) {
            Resolved::Found(ids, label) => (ids, label),
            Resolved::Ambiguous(ids) => return clarify(hub, ids),
            Resolved::NotFound => return None,
        };
        let s = hub.states.get(&ids[0])?;
        return result("get_state", format!("{} is {}.", s.name(), describe(&s)), vec![s.entity_id.clone()], vec![]);
    }
    None
}

/// Which intent a sentence would trigger, without a hub: `(intent, target
/// phrase)`. Used by the voice benchmark to compare transcripts with labels.
pub fn classify(text: &str) -> Option<(String, String)> {
    let t = normalize(text);
    if t.is_empty() {
        return None;
    }
    let r = |i: &str, s: &str| Some((i.to_owned(), s.trim().to_owned()));
    if RE_LIGHTS_ON.is_match(&t) {
        return r("list_lights_on", "");
    }
    if let Some(c) = RE_TEMP_IN.captures(&t) {
        return r("get_temperature", c.get(1).or_else(|| c.get(2))?.as_str());
    }
    if let Some(c) = RE_ON_OFF.captures(&t) {
        return r(&format!("turn_{}", &c[1]), &c[2]);
    }
    if let Some(c) = RE_ON_OFF_SUFFIX.captures(&t) {
        return r(&format!("turn_{}", &c[2]), &c[1]);
    }
    if let Some(c) = RE_TOGGLE.captures(&t) {
        return r("toggle", &c[1]);
    }
    if let Some(c) = RE_BRIGHTNESS_OF.captures(&t).or_else(|| RE_BRIGHTNESS.captures(&t)) {
        return r("set_brightness", &format!("{} {}", &c[1], &c[2]));
    }
    if let Some(c) = RE_DEGREES.captures(&t).or_else(|| RE_SET_PLAIN.captures(&t)) {
        return r("set_value", &format!("{} {}", &c[1], &c[2]));
    }
    if let Some(c) = RE_OPEN_CLOSE.captures(&t) {
        return r(if &c[1] == "open" { "open" } else { "close" }, &c[2]);
    }
    if let Some(c) = RE_LOCK.captures(&t) {
        return r(&c[1], &c[2]);
    }
    if let Some(c) = RE_ACTIVATE.captures(&t) {
        return r("activate", &c[1]);
    }
    if let Some(c) = RE_IS.captures(&t) {
        return r("query_state", &format!("{} {}", &c[1], &c[2]));
    }
    if let Some(c) = RE_WHAT.captures(&t) {
        return r("get_state", &c[1]);
    }
    None
}

fn all_domains(hub: &Arc<Hub>) -> Vec<&'static str> {
    // Static list keeps lifetimes simple; covers everything with a state.
    let _ = hub;
    vec![
        "light",
        "switch",
        "fan",
        "cover",
        "climate",
        "lock",
        "media_player",
        "sensor",
        "binary_sensor",
        "button",
        "number",
        "select",
        "input_boolean",
        "input_number",
        "input_select",
        "input_text",
        "counter",
        "person",
        "device_tracker",
        "sun",
        "weather",
        "zone",
        "scene",
        "script",
        "automation",
        "valve",
        "vacuum",
        "siren",
        "humidifier",
        "water_heater",
        "alarm_control_panel",
        "camera",
        "lawn_mower",
        "event",
        "image",
        "calendar",
        "notify",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::Storage;
    use crate::integrations::demo::{virtual_owner, Demo};
    use crate::integrations::{ConfigEntry, Integration, SetupCtx};

    async fn demo_hub() -> (Arc<Hub>, tempfile::TempDir) {
        let (s, d) = Storage::temp();
        let hub = Hub::new(s, d.path().to_owned()).unwrap();
        let entry = ConfigEntry { entry_id: "demo".into(), domain: "demo".into(), title: "Demo".into(), options: Default::default(), enabled: true };
        let mut ctx = SetupCtx::new(hub.clone(), entry);
        Demo.setup(&mut ctx).await.unwrap();
        // A scene and a second "lamp" for ambiguity.
        let id = hub.register_entity("test", Some("scene_movie"), "scene", "Movie Night", None, Some("Living Room"), Some(virtual_owner("test")));
        hub.set_state(&id, "unknown", json!({"friendly_name": "Movie Night"}).as_object().cloned().unwrap(), Context::new());
        let id = hub.register_entity("test", Some("desk_lamp"), "light", "Desk Lamp", None, Some("Office"), Some(virtual_owner("test")));
        hub.set_state(&id, "off", json!({"friendly_name": "Desk Lamp", "aliases": ["study light"]}).as_object().cloned().unwrap(), Context::new());
        (hub, d)
    }

    async fn ask(h: &Arc<Hub>, t: &str) -> IntentResult {
        handle(h, t, Context::new()).await.unwrap_or_else(|| panic!("not understood: {t}"))
    }

    #[test]
    fn normalizes_and_scores() {
        assert_eq!(normalize("Hey Alfred, what's the Temperature in the Living-Room?"), "whats the temperature in the living room");
        assert_eq!(normalize("Set it to 21.5°C please"), "set it to 21.5 degrees c");
        assert_eq!(normalize("dim to 40%"), "dim to 40 %");
        assert_eq!(name_score("the ceiling lights", "Ceiling Light"), 1.0);
        assert!(name_score("ceiling", "Ceiling Light") > 0.6);
        assert_eq!(name_score("garage", "Ceiling Light"), 0.0);
    }

    #[tokio::test]
    async fn on_off_by_name_area_and_all() {
        let (h, _d) = demo_hub().await;
        let r = ask(&h, "Turn on the floor lamp!").await;
        assert_eq!(
            (r.intent.as_str(), r.entities.clone(), r.changed.clone()),
            ("turn_on", vec!["light.floor_lamp".to_owned()], vec!["light.floor_lamp".to_owned()])
        );
        assert_eq!(r.reply, "Turned on Floor Lamp.");
        assert_eq!(h.states.get("light.floor_lamp").unwrap().state, "on");

        let r = ask(&h, "switch off all lights in the living room").await;
        assert_eq!(r.entities, vec!["light.ceiling_light", "light.floor_lamp"]);
        assert_eq!(h.states.get("light.ceiling_light").unwrap().state, "off");
        assert_eq!(h.states.get("light.kitchen_spots").unwrap().state, "off");

        let r = ask(&h, "turn the kitchen lights on").await;
        assert_eq!(r.entities, vec!["light.kitchen_spots"]);
        // Kitchen also has a switch (coffee machine): "lights" excludes it.
        let r = ask(&h, "turn off all lights in the kitchen").await;
        assert_eq!(r.entities, vec!["light.kitchen_spots"]);
        assert_eq!(h.states.get("switch.coffee_machine").unwrap().state, "off");
        ask(&h, "turn on the kitchen lights").await;
        assert_eq!(h.states.get("light.kitchen_spots").unwrap().state, "on");

        let r = ask(&h, "turn off the lights").await;
        assert_eq!(r.entities.len(), 6, "every demo light");
        assert!(h.states.domain("light").iter().all(|s| s.state == "off"));

        let r = ask(&h, "turn on coffee machine").await;
        assert_eq!(r.changed, vec!["switch.coffee_machine"]);
        // alias + registry
        let r = ask(&h, "turn on the study light").await;
        assert_eq!(r.entities, vec!["light.desk_lamp"]);
        assert!(handle(&h, "turn on the jacuzzi", Context::new()).await.is_none());
        assert!(handle(&h, "sing me a song", Context::new()).await.is_none());
    }

    #[tokio::test]
    async fn unavailable_orphan_does_not_capture_generic_phrase() {
        let (h, _d) = demo_hub().await;
        // An orphaned entity literally named "Light" (left over from a removed integration).
        h.set_state("light.light", "unavailable", json!({"friendly_name": "Light"}).as_object().cloned().unwrap(), Context::new());
        let r = ask(&h, "turn on the light").await;
        assert!(!r.entities.contains(&"light.light".to_owned()), "orphan picked: {:?}", r.entities);
        assert!(!r.entities.is_empty());
        assert!(r.entities.iter().all(|e| h.states.get(e).unwrap().state == "on"), "{:?}", r.entities);
    }

    #[tokio::test]
    async fn ambiguity_asks_which() {
        let (h, _d) = demo_hub().await;
        let r = ask(&h, "turn on the lamp").await;
        assert_eq!(r.intent, "clarify");
        let mut e = r.entities.clone();
        e.sort();
        assert_eq!(e, vec!["light.desk_lamp", "light.floor_lamp"]);
        assert!(r.reply.starts_with("Which one did you mean:") && r.reply.contains("Desk Lamp") && r.reply.contains(" or "), "{}", r.reply);
        assert!(r.changed.is_empty());
        assert_eq!(h.states.get("light.floor_lamp").unwrap().state, "off");
        // Two entities with exactly the same name.
        let id = h.register_entity("test", Some("bedside2"), "light", "Bedside", None, Some("Guest Room"), Some(virtual_owner("test")));
        h.set_state(&id, "off", json!({"friendly_name": "Bedside"}).as_object().cloned().unwrap(), Context::new());
        let r = ask(&h, "turn on bedside").await;
        assert_eq!(r.intent, "clarify");
        assert_eq!(r.entities.len(), 2);
        // ...but the area-qualified name is unique.
        let r = ask(&h, "turn on the guest room bedside").await;
        assert_eq!(r.entities, vec![id]);
    }

    #[tokio::test]
    async fn brightness_temperature_covers_locks_scenes() {
        let (h, _d) = demo_hub().await;
        let r = ask(&h, "set the bedside brightness to 40%").await;
        assert_eq!(r.intent, "set_brightness");
        assert_eq!(h.states.get("light.bedside").unwrap().attributes["brightness"], 102);
        ask(&h, "dim the living room lights to 10 percent").await;
        assert_eq!(h.states.get("light.ceiling_light").unwrap().attributes["brightness"], 26);

        let r = ask(&h, "set the thermostat to 19.5 degrees").await;
        assert_eq!((r.intent.as_str(), r.reply.as_str()), ("set_temperature", "Set Thermostat to 19.5 °C."));
        assert_eq!(h.states.get("climate.thermostat").unwrap().attributes["temperature"], 19.5);

        let r = ask(&h, "open the garage door").await;
        assert_eq!(r.changed, vec!["cover.garage_door"]);
        assert_eq!(h.states.get("cover.garage_door").unwrap().state, "open");
        ask(&h, "close the blinds").await;
        assert_eq!(h.states.get("cover.living_room_blinds").unwrap().state, "closed");

        ask(&h, "unlock the front door").await;
        assert_eq!(h.states.get("lock.front_door").unwrap().state, "unlocked");
        let r = ask(&h, "is the front door locked").await;
        assert_eq!(r.reply, "No, Front Door is unlocked.");

        let r = ask(&h, "activate movie night").await;
        assert_eq!((r.intent.as_str(), r.changed.clone()), ("activate", vec!["scene.movie_night".to_owned()]));
    }

    #[tokio::test]
    async fn questions() {
        let (h, _d) = demo_hub().await;
        let r = ask(&h, "What's the living room temperature?").await;
        assert_eq!(r.reply, "Living Room Temperature is 20.6 °C.");
        let r = ask(&h, "what's the temperature in the kitchen").await;
        assert_eq!(r.reply, "I don't know the temperature in Kitchen.");
        let r = ask(&h, "how warm is it in the living room").await;
        assert_eq!(r.reply, "The temperature in Living Room is 20.6 °C.");
        let r = ask(&h, "is the ceiling light on").await;
        assert_eq!(r.reply, "Yes, Ceiling Light is on.");
        let r = ask(&h, "which lights are on?").await;
        assert_eq!((r.intent.as_str(), r.reply.as_str()), ("list_lights_on", "Ceiling Light is on."));
        ask(&h, "turn on kitchen spots").await;
        assert_eq!(ask(&h, "which lights are on").await.reply, "Ceiling Light and Kitchen Spots are on.");
        assert_eq!(ask(&h, "is the back door open").await.reply, "No, Back Door is closed.");
    }

    #[test]
    fn classify_without_hub() {
        assert_eq!(classify("Turn on the kitchen lights"), Some(("turn_on".into(), "kitchen lights".into())));
        assert_eq!(classify("switch the fan off"), Some(("turn_off".into(), "fan".into())));
        assert_eq!(classify("set the desk lamp to 50 percent").map(|c| c.0), Some("set_brightness".into()));
        assert_eq!(classify("what's the temperature in the living room").map(|c| c.0), Some("get_temperature".into()));
        assert_eq!(classify("sing me a song"), None);
    }

    #[tokio::test]
    async fn gate_refuses_inside_scope() {
        let (h, _d) = demo_hub().await;
        let gate: Gate = Arc::new(|d: &str, s: &str, _ids: &[String]| if d == "homeassistant" && s == "turn_on" { Err("not allowed".into()) } else { Ok(()) });
        let r = GATE.scope(gate, handle(&h, "turn on the floor lamp", Context::new())).await.unwrap();
        assert!(r.reply.contains("not allowed"), "{}", r.reply);
        assert!(r.changed.is_empty());
        assert_eq!(h.states.get("light.floor_lamp").unwrap().state, "off");
    }
}
