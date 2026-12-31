//! Local intent engine: offline Assist for common commands, no LLM. The languages it
//! understands are tables ([`lang`]); the caller's language is tried first, then the one the
//! sentence's letters suggest, then the rest. Everything after the pattern match (name
//! resolution, permission gate, service calls) is shared.
//!
//! [`handle`] returns `None` when the sentence is not understood or names
//! nothing that exists, so callers can fall back to the AI assistant.

pub mod ar;
pub mod en;
pub mod es;
pub mod he;
pub mod hi;
pub mod it;
pub mod ja;
pub mod lang;
#[cfg(test)]
mod langs_tests;
pub mod pl;
pub mod pt;
pub mod ro;
pub mod ru;
pub mod uk;
#[cfg(test)]
mod uk_tests;
pub mod zh;

use crate::core::services::is_on_state;
use crate::core::{Context, Hub, State, Target};
use lang::{fill, Kind, Lang, Want, LANGS};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;

/// What became of a request, for a face that shows it without reading the reply.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Outcome {
    /// Something to read: an answer, or a question back.
    #[default]
    Answer,
    Done,
    Failed,
    /// Nobody understood it, or what it names is not there.
    Unknown,
}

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
    #[serde(skip)]
    pub outcome: Outcome,
}

/// Domains a plain "turn on/off" applies to.
const ON_OFF_DOMAINS: &[&str] = &["light", "switch", "fan", "input_boolean", "media_player", "climate", "siren", "humidifier", "automation", "script"];
/// [`ON_OFF_DOMAINS`] and what opens and closes ([`Kind::OnOpen`]).
const ON_OFF_OPEN_DOMAINS: &[&str] =
    &["light", "switch", "fan", "input_boolean", "media_player", "climate", "siren", "humidifier", "automation", "script", "cover", "valve"];

/// Italian and other elided words before an apostrophe: "l'ingresso" is two words.
const ELIDED: &[&str] = &["l", "dell", "nell", "all", "dall", "sull", "un", "quest", "c", "d"];

/// One character as matched: plain Latin letters ("salón" = "salon", "włącz" = "wlacz"), "ё" as
/// "е", Arabic letter variants as one, ASCII digits for full-width and Devanagari ones, "ं" for
/// "ँ". `None`: dropped (vowel marks of Hebrew and Arabic, the Devanagari nukta: "दरवाज़ा" =
/// "दरवाजा", and zero-width joiners).
fn fold(c: char) -> Option<std::borrow::Cow<'static, str>> {
    use std::borrow::Cow;
    Some(match c {
        '\u{00c0}'..='\u{024f}' if c.is_alphabetic() => Cow::Borrowed(deunicode::deunicode_char(c).unwrap_or("")),
        'ё' => Cow::Borrowed("е"),
        'أ' | 'إ' | 'آ' | 'ٱ' => Cow::Borrowed("ا"),
        'ى' => Cow::Borrowed("ي"),
        'ة' => Cow::Borrowed("ه"),
        '\u{0640}'
        | '\u{064b}'..='\u{065f}'
        | '\u{0670}'
        | '\u{0591}'..='\u{05bd}'
        | '\u{05bf}'
        | '\u{05c1}'
        | '\u{05c2}'
        | '\u{05c4}'
        | '\u{05c5}'
        | '\u{05c7}'
        | '\u{05f3}'
        | '\u{05f4}'
        | '\u{093c}'
        | '\u{200c}'
        | '\u{200d}' => return None,
        'ँ' => Cow::Borrowed("ं"),
        '०'..='९' => Cow::Owned(char::from(b'0' + (c as u32 - '०' as u32) as u8).to_string()),
        '０'..='９' => Cow::Owned(char::from(b'0' + (c as u32 - '０' as u32) as u8).to_string()),
        '％' => Cow::Borrowed("%"),
        c => Cow::Owned(c.to_string()),
    })
}

/// Lowercase, fold letters ([`fold`]), drop apostrophes, turn punctuation into spaces (keeps `%`
/// and decimal points), map `°` to ` degrees`, collapse whitespace (none between Chinese or
/// Japanese characters), and remove polite openings and endings.
pub fn normalize(text: &str) -> String {
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    let mut out = String::with_capacity(chars.len());
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '\'' | '’' | '`' => {
                let word = out.rsplit(' ').next().unwrap_or("");
                if ELIDED.contains(&word) && chars.get(i + 1).is_some_and(|c| c.is_alphabetic()) {
                    out.push(' ');
                }
            }
            '°' => out.push_str(" degrees "),
            '%' | '％' => out.push_str(" %"),
            '.' if i > 0 && chars[i - 1].is_ascii_digit() && chars.get(i + 1).is_some_and(char::is_ascii_digit) => out.push('.'),
            // The virama is part of a Devanagari word ("बन्द"), though no letter.
            c if c.is_alphanumeric() || c == '\u{094d}' || fold(c).is_none() => out.extend(fold(c)),
            _ => out.push(' '),
        }
    }
    let words: Vec<&str> = out.split_whitespace().collect();
    let mut s = String::with_capacity(out.len());
    for (i, w) in words.iter().enumerate() {
        let glued = i > 0 && words[i - 1].ends_with(lang::is_cjk) && w.starts_with(lang::is_cjk);
        if i > 0 && !glued {
            s.push(' ');
        }
        s.push_str(w);
    }
    // Openings of any language, in any order ("alfred, por favor, …").
    for _ in 0..4 {
        let before = s.len();
        for p in LANGS.iter().flat_map(|l| l.prefixes) {
            if let Some(r) = s.strip_prefix(p) {
                s = r.trim_start().to_owned();
            }
        }
        for p in LANGS.iter().flat_map(|l| l.suffixes) {
            if let Some(r) = s.strip_suffix(p) {
                s = r.trim_end().to_owned();
            }
        }
        if s.len() == before {
            break;
        }
    }
    s
}

/// Words of `s`, each Chinese or Japanese character on its own ("厨房灯" → 厨 房 灯).
fn words(s: &str) -> Vec<String> {
    let mut out = vec![];
    for w in s.split(' ') {
        let mut cur = String::new();
        for c in w.chars() {
            if lang::is_cjk(c) {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                out.push(c.to_string());
            } else {
                cur.push(c);
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

/// Significant word roots, by the rules of `l` for words in its script and of the script's
/// default language for the others, so "лампа Philips" works.
fn tokens(l: &Lang, s: &str) -> Vec<String> {
    words(&lang::digits(&normalize(s), l))
        .into_iter()
        .filter_map(|t| {
            let own = t.chars().next().is_some_and(l.is_script);
            let tl = if own { l } else { lang::lang_of(&t) };
            (!l.stopwords.contains(&t.as_str()) && !tl.stopwords.contains(&t.as_str())).then(|| (tl.stem)(&t))
        })
        .collect()
}

/// Similarity of a spoken phrase to a name, 0..=1 (1 = same words), by the rules of the phrase's
/// language.
pub fn name_score(phrase: &str, name: &str) -> f64 {
    name_score_in(lang::lang_of(phrase), phrase, name)
}

fn name_score_in(l: &Lang, phrase: &str, name: &str) -> f64 {
    let p = tokens(l, phrase);
    let n = tokens(l, name);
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

fn area_named(hub: &Arc<Hub>, l: &Lang, phrase: &str) -> Option<crate::core::registry::Area> {
    hub.registry.areas().into_iter().find(|a| name_score_in(l, phrase, &a.name) >= 0.98 || tokens(l, phrase) == tokens(l, &a.id.replace('_', " ")))
}

fn visible(hub: &Arc<Hub>, s: &State) -> bool {
    hub.registry.entity(&s.entity_id).is_none_or(|e| !e.hidden && !e.disabled)
}

/// A light that lights a room: not the screen or the LED of a voice board ("turn off the
/// lights" must not switch off the panel one is talking to). Its own name still works.
fn room_light(hub: &Arc<Hub>, id: &str) -> bool {
    let device = hub.registry.entity(id).and_then(|e| e.device_id);
    !device.is_some_and(|d| hub.registry.entities_of_device(&d).iter().any(|e| domain_of(e) == "assist_satellite"))
}

/// Those of `ids` the speaker may control (a voice panel: its room). All of them when that
/// leaves none, so that the gate refuses with its reason.
fn allowed(hub: &Arc<Hub>, ids: Vec<String>) -> Vec<String> {
    let Some(actor) = ACTOR.try_with(|a| a.clone()).ok().flatten() else { return ids };
    let mine: Vec<String> = ids.iter().filter(|id| actor.who.can_control(hub, id, "turn_on")).cloned().collect();
    if mine.is_empty() {
        ids
    } else {
        mine
    }
}

/// The room all of `ids` are in.
fn common_area(hub: &Arc<Hub>, ids: &[String]) -> Option<crate::core::registry::Area> {
    let first = hub.registry.entity_area(ids.first()?)?;
    ids.iter().all(|id| hub.registry.entity_area(id).as_ref() == Some(&first)).then(|| hub.registry.area(&first)).flatten()
}

fn entities_in_area(hub: &Arc<Hub>, area_id: &str, domains: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = hub
        .registry
        .entities_in_area(area_id)
        .into_iter()
        .filter(|id| domains.iter().any(|d| id.starts_with(&format!("{d}."))))
        .filter(|id| hub.states.get(id).is_some_and(|s| visible(hub, &s)))
        .filter(|id| domain_of(id) != "light" || room_light(hub, id))
        .collect();
    v.sort();
    v
}

/// Names an entity can be called by.
fn names_of(hub: &Arc<Hub>, l: &Lang, s: &State) -> Vec<String> {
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
            if !tokens(l, &b).starts_with(&tokens(l, &area.name)) {
                n.push(format!("{} {b}", area.name));
            }
        }
    }
    n
}

fn resolve(hub: &Arc<Hub>, l: &Lang, phrase: &str, domains: &[&str]) -> Resolved {
    let phrase = phrase.trim();
    let lights_in = |area: &str| fill(l.replies.lights_in, &[("w", area)]);
    let mut scored: Vec<(f64, String, String)> = hub
        .states
        .all()
        .into_iter()
        .filter(|s| domains.contains(&s.domain()) && visible(hub, s))
        .filter_map(|s| {
            let score = names_of(hub, l, &s).iter().map(|n| name_score_in(l, phrase, n)).fold(0.0, f64::max);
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
        return one_or_ask(hub, ties.iter().map(|c| c.1.clone()).collect());
    }

    if domains.contains(&"light") {
        if let Some(c) = l.compiled().all_lights.captures(phrase) {
            return match c.name("a") {
                None => {
                    let all: Vec<String> = hub
                        .states
                        .domain("light")
                        .iter()
                        .filter(|s| visible(hub, s) && s.state != "unavailable" && room_light(hub, &s.entity_id))
                        .map(|s| s.entity_id.clone())
                        .collect();
                    let ids = allowed(hub, all.clone());
                    // Say which room when it is not the whole home.
                    let room = if ids.len() < all.len() { common_area(hub, &ids) } else { None };
                    found_or_none(ids, room.map_or_else(|| l.replies.all_lights.into(), |a| lights_in(&a.name)))
                }
                Some(a) => match area_named(hub, l, a.as_str()) {
                    Some(area) => found_or_none(entities_in_area(hub, &area.id, &["light"]), lights_in(&area.name)),
                    None => Resolved::NotFound,
                },
            };
        }
        if let Some(area) = l.compiled().area_lights.captures(phrase).and_then(|c| area_named(hub, l, &c["a"])) {
            return found_or_none(entities_in_area(hub, &area.id, &["light"]), lights_in(&area.name));
        }
    }
    if let Some(area) = area_named(hub, l, l.all_prefix.iter().find_map(|p| phrase.strip_prefix(p)).unwrap_or(phrase)) {
        // A bare area: its lights if it has any, else every matching entity.
        if domains.contains(&"light") {
            let lights = entities_in_area(hub, &area.id, &["light"]);
            if !lights.is_empty() {
                return Resolved::Found(lights, lights_in(&area.name));
            }
        }
        return found_or_none(entities_in_area(hub, &area.id, domains), area.name);
    }

    let Some(best) = scored.first() else { return Resolved::NotFound };
    let ties: Vec<String> = scored.iter().filter(|c| best.0 - c.0 < 0.0015).map(|c| c.1.clone()).collect();
    one_or_ask(hub, ties)
}

/// Equally good matches: the only one the speaker may control, or ask which.
fn one_or_ask(hub: &Arc<Hub>, ties: Vec<String>) -> Resolved {
    let mut ids = allowed(hub, ties);
    if ids.len() == 1 {
        let id = ids.remove(0);
        let name = friendly(hub, &id);
        Resolved::Found(vec![id], name)
    } else {
        Resolved::Ambiguous(ids)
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

/// "A", "A and B", "A, B and C" (`word` = " and " / " or ").
fn join_names(names: &[String], word: &str) -> String {
    match names {
        [] => String::new(),
        [a] => a.clone(),
        [rest @ .., last] => format!("{}{word}{last}", rest.join(", ")),
    }
}

fn result(intent: &str, reply: String, entities: Vec<String>, changed: Vec<String>) -> Option<IntentResult> {
    Some(IntentResult { reply, intent: intent.into(), entities, changed, msg: None, outcome: Outcome::Answer })
}

fn failed(intent: &str, reply: String, entities: Vec<String>) -> Option<IntentResult> {
    result(intent, reply, entities, vec![]).map(|r| IntentResult { outcome: Outcome::Failed, ..r })
}

fn clarify(hub: &Arc<Hub>, l: &Lang, ids: Vec<String>) -> Option<IntentResult> {
    let names: Vec<String> = ids.iter().take(3).map(|i| friendly(hub, i)).collect();
    result("clarify", fill(l.replies.which, &[("w", &join_names(&names, l.replies.or))]), ids, vec![])
}

/// Display value of a state ("20.6 °C", "open").
fn describe(s: &State, l: &Lang) -> String {
    let unit = s.attributes.get("unit_of_measurement").and_then(Value::as_str).filter(|u| !u.is_empty());
    let dc = s.attributes.get("device_class").and_then(Value::as_str).unwrap_or("");
    let st = s.state.as_str();
    let key = match (s.domain(), dc, st) {
        ("binary_sensor", "door" | "window" | "opening" | "garage_door", "on") => "open",
        ("binary_sensor", "door" | "window" | "opening" | "garage_door", "off") => "closed",
        ("binary_sensor", "motion" | "occupancy" | "presence", "on") => "motion",
        ("binary_sensor", "motion" | "occupancy" | "presence", "off") => "clear",
        _ => st,
    };
    let text = l.replies.states.iter().find(|(k, _)| *k == key).map(|(_, w)| *w).unwrap_or(key);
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

enum CallError {
    /// The permission gate said no.
    Denied(Refusal),
    Failed(String),
}

async fn call(hub: &Arc<Hub>, domain: &str, service: &str, ids: &[String], data: Value, ctx: &Context) -> Result<Vec<String>, CallError> {
    if let Ok(Err(e)) = GATE.try_with(|g| g(domain, service, ids)) {
        return Err(CallError::Denied(e));
    }
    let actor = ACTOR.try_with(|a| a.clone()).ok().flatten();
    let before = snapshot(hub, ids);
    hub.call_service_by(actor.as_ref(), domain, service, Target::entities(ids.iter().cloned()), data.as_object().cloned().unwrap_or_default(), ctx.clone())
        .await
        .map_err(|e| CallError::Failed(format!("{e:#}")))?;
    let after = snapshot(hub, ids);
    Ok(ids.iter().zip(before.iter().zip(after.iter())).filter(|(_, (b, a))| b != a).map(|(id, _)| id.clone()).collect())
}

/// What [`act`] calls and says.
struct Act<'a> {
    intent: &'a str,
    domain: &'a str,
    service: &'a str,
    data: Value,
    /// Reply template and its values next to `{w}`.
    reply: &'a str,
    vals: &'a [(&'a str, &'a str)],
}

/// Run a service and build the reply. `found` = entities and their label.
async fn act(hub: &Arc<Hub>, l: &Lang, ctx: &Context, (ids, label): (Vec<String>, String), a: Act<'_>) -> Option<IntentResult> {
    let what = if ids.len() == 1 { friendly(hub, &ids[0]) } else { label };
    let r = &l.replies;
    match call(hub, a.domain, a.service, &ids, a.data, ctx).await {
        Ok(changed) => {
            let mut vals = a.vals.to_vec();
            vals.push(("w", &what));
            result(a.intent, fill(a.reply, &vals), ids, changed).map(|r| IntentResult { outcome: Outcome::Done, ..r })
        }
        Err(CallError::Denied(Refusal { msg: Some(m), .. })) => {
            let reply = r.hub.iter().find(|(k, _)| *k == m.key).map(|(_, t)| (*t).to_owned()).unwrap_or_else(|| m.en());
            Some(IntentResult { reply, intent: a.intent.into(), entities: ids, changed: vec![], msg: Some(m), outcome: Outcome::Failed })
        }
        Err(CallError::Denied(e)) => failed(a.intent, fill(r.denied, &[("e", &e.text)]), ids),
        Err(CallError::Failed(e)) => failed(a.intent, fill(r.failed, &[("e", &e)]), ids),
    }
}

fn domain_of(id: &str) -> &str {
    id.split('.').next().unwrap_or("")
}

/// Keep the entities of the first one's domain.
fn same_domain(ids: Vec<String>) -> (String, Vec<String>) {
    let dom = domain_of(&ids[0]).to_owned();
    let ids = ids.into_iter().filter(|i| domain_of(i) == dom).collect();
    (dom, ids)
}

/// A parsed sentence: what it asks for, the target phrase and the number in it.
struct Parsed {
    lang: &'static Lang,
    kind: Kind,
    target: String,
    number: String,
}

/// Languages to try for `text`: the caller's (a language tag), then the one its letters suggest,
/// then the rest.
fn order(text: &str, caller: Option<&str>) -> Vec<&'static Lang> {
    let mut v: Vec<&'static Lang> = caller.and_then(lang::lang).into_iter().collect();
    v.push(lang::lang_of(text));
    v.extend(LANGS.iter().copied());
    let mut seen = HashSet::new();
    v.retain(|l| seen.insert(l.code));
    v
}

fn parse(text: &str, caller: Option<&str>) -> Option<Parsed> {
    let n = normalize(text);
    if n.is_empty() {
        return None;
    }
    for l in order(text, caller) {
        let t = lang::digits(&n, l);
        let Some((kind, c)) = l.compiled().patterns.iter().find_map(|(k, re)| re.captures(&t).map(|c| (*k, c))) else {
            continue;
        };
        let question = matches!(kind, Kind::LightsOn | Kind::TempIn | Kind::Is(_) | Kind::What);
        // A negated command is no command: a later language that shares the verb but not the
        // negation ("no" is Spanish, Portuguese says "não") must not run it either.
        if !question && t.split(' ').any(|w| l.negations.contains(&w)) {
            return None;
        }
        let group = |n: &str| c.name(n).map(|m| m.as_str().trim().to_owned()).unwrap_or_default();
        return Some(Parsed { lang: l, kind, target: group("t"), number: group("n") });
    }
    None
}

/// Understand and execute `text`. `None`: not understood (or names nothing
/// known) — fall back to the AI assistant. `language`: the caller's language tag, tried first.
pub async fn handle(hub: &Arc<Hub>, text: &str, ctx: Context, language: Option<&str>) -> Option<IntentResult> {
    let Parsed { lang: l, kind, target, number } = parse(text, language)?;
    let r = &l.replies;
    let ctx = &ctx;
    // Entities the target names, or leave: ask which one / not understood.
    macro_rules! find {
        ($domains:expr) => {
            match resolve(hub, l, &target, $domains) {
                Resolved::Found(ids, label) => (ids, label),
                Resolved::Ambiguous(ids) => return clarify(hub, l, ids),
                Resolved::NotFound => return None,
            }
        };
    }
    match kind {
        Kind::LightsOn => {
            let mut on: Vec<State> =
                hub.states.domain("light").into_iter().filter(|s| s.state == "on" && visible(hub, s) && room_light(hub, &s.entity_id)).collect();
            on.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
            let names: Vec<String> = on.iter().map(State::name).collect();
            let tpl = match names.len() {
                0 => r.no_lights_on,
                1 => r.one_light_on,
                _ => r.lights_on,
            };
            result("list_lights_on", fill(tpl, &[("w", &join_names(&names, r.and))]), on.into_iter().map(|s| s.entity_id).collect(), vec![])
        }
        Kind::TempIn => temperature_in(hub, l, &target),
        Kind::On | Kind::Off | Kind::Toggle => {
            let found = find!(ON_OFF_DOMAINS);
            let (service, reply) = match kind {
                Kind::On => ("turn_on", r.turned_on),
                Kind::Off => ("turn_off", r.turned_off),
                _ => ("toggle", r.toggled),
            };
            act(hub, l, ctx, found, Act { intent: service, domain: "homeassistant", service, data: json!({}), reply, vals: &[] }).await
        }
        Kind::Brightness => {
            // "set the blinds to 50 percent": no such light, but a position.
            let (ids, label) = match resolve(hub, l, &target, &["light"]) {
                Resolved::NotFound => find!(&["cover", "fan"]),
                Resolved::Found(ids, label) => (ids, label),
                Resolved::Ambiguous(ids) => return clarify(hub, l, ids),
            };
            set_number(hub, l, ctx, (ids, label), number.parse().ok()?).await
        }
        Kind::Degrees => {
            let found = find!(&["climate", "water_heater"]);
            set_number(hub, l, ctx, found, number.parse().ok()?).await
        }
        Kind::SetPlain => {
            let found = find!(&["climate", "water_heater", "light", "cover", "fan", "number", "input_number"]);
            set_number(hub, l, ctx, found, number.parse().ok()?).await
        }
        Kind::Open | Kind::Close => {
            let found = find!(&["cover", "valve"]);
            open_close(hub, l, ctx, found, kind == Kind::Open).await
        }
        Kind::OnOpen | Kind::OffClose => {
            let (ids, label) = find!(ON_OFF_OPEN_DOMAINS);
            let on = kind == Kind::OnOpen;
            if matches!(domain_of(&ids[0]), "cover" | "valve") {
                return open_close(hub, l, ctx, (ids, label), on).await;
            }
            let ids: Vec<String> = ids.into_iter().filter(|i| ON_OFF_DOMAINS.contains(&domain_of(i))).collect();
            let (service, reply) = if on { ("turn_on", r.turned_on) } else { ("turn_off", r.turned_off) };
            act(hub, l, ctx, (ids, label), Act { intent: service, domain: "homeassistant", service, data: json!({}), reply, vals: &[] }).await
        }
        Kind::Lock | Kind::Unlock => {
            let found = find!(&["lock"]);
            let (service, reply) = if kind == Kind::Lock { ("lock", r.locked) } else { ("unlock", r.unlocked) };
            act(hub, l, ctx, found, Act { intent: service, domain: "lock", service, data: json!({}), reply, vals: &[] }).await
        }
        Kind::Activate | Kind::ActivateScene | Kind::ActivateScript => {
            let domains: &[&str] = match kind {
                Kind::ActivateScene => &["scene"],
                Kind::ActivateScript => &["script"],
                _ => &["scene", "script"],
            };
            let (ids, label) = find!(domains);
            let ids = vec![ids[0].clone()];
            let dom = domain_of(&ids[0]).to_owned();
            act(hub, l, ctx, (ids, label), Act { intent: "activate", domain: &dom, service: "turn_on", data: json!({}), reply: r.activated, vals: &[] }).await
        }
        Kind::Is(want) => {
            let (ids, _) = find!(&all_domains(hub));
            let s = hub.states.get(&ids[0])?;
            let on = is_on_state(s.domain(), &s.state);
            let yes = match want {
                Want::On => on,
                Want::Off => !on && !s.is_unavailable(),
                Want::Open => matches!(s.state.as_str(), "open" | "opening" | "unlocked") || (s.domain() == "binary_sensor" && s.state == "on"),
                Want::Closed => matches!(s.state.as_str(), "closed" | "closing") || (s.domain() == "binary_sensor" && s.state == "off"),
                Want::Away => s.state == "not_home",
                Want::Home | Want::Locked | Want::Unlocked => s.state == want.word(),
            };
            let reply = fill(if yes { r.yes } else { r.no }, &[("w", &s.name()), ("s", &describe(&s, l))]);
            result("query_state", reply, vec![s.entity_id.clone()], vec![])
        }
        Kind::What => {
            let (ids, _) = find!(&all_domains(hub));
            let s = hub.states.get(&ids[0])?;
            result("get_state", fill(r.state, &[("w", &s.name()), ("s", &describe(&s, l))]), vec![s.entity_id.clone()], vec![])
        }
    }
}

/// Open or close covers or valves (those of the first one's domain).
async fn open_close(hub: &Arc<Hub>, l: &Lang, ctx: &Context, (ids, label): (Vec<String>, String), open: bool) -> Option<IntentResult> {
    let (dom, ids) = same_domain(ids);
    let service = match (dom.as_str(), open) {
        ("valve", true) => "open_valve",
        ("valve", false) => "close_valve",
        (_, true) => "open_cover",
        (_, false) => "close_cover",
    };
    let (intent, reply) = if open { ("open_cover", l.replies.opened) } else { ("close_cover", l.replies.closed) };
    act(hub, l, ctx, (ids, label), Act { intent, domain: &dom, service, data: json!({}), reply, vals: &[] }).await
}

/// "set … to N": brightness, target temperature, position, speed or value, by domain.
async fn set_number(hub: &Arc<Hub>, l: &Lang, ctx: &Context, (ids, label): (Vec<String>, String), v: f64) -> Option<IntentResult> {
    let r = &l.replies;
    let (dom, ids) = same_domain(ids);
    let pct = v.clamp(0.0, 100.0);
    let (intent, service, data) = match dom.as_str() {
        "climate" | "water_heater" => ("set_temperature", "set_temperature", json!({ "temperature": v })),
        "light" => ("set_brightness", "turn_on", json!({ "brightness_pct": pct })),
        "cover" => ("set_position", "set_cover_position", json!({ "position": pct })),
        "fan" => ("set_percentage", "set_percentage", json!({ "percentage": pct })),
        _ => ("set_value", "set_value", json!({ "value": v })),
    };
    let unit = || hub.states.get(&ids[0]).and_then(|s| s.attributes.get("unit_of_measurement").and_then(Value::as_str).map(str::to_owned));
    let (reply, n, unit) = match intent {
        "set_temperature" => (r.set_unit, v, unit().unwrap_or_else(|| r.degrees.into())),
        "set_value" => (r.set_value, v, String::new()),
        _ => (r.set_percent, pct, String::new()),
    };
    let n = crate::integrations::demo::fmt_num(n);
    act(hub, l, ctx, (ids, label), Act { intent, domain: &dom, service, data, reply, vals: &[("n", &n), ("u", &unit)] }).await
}

fn temperature_in(hub: &Arc<Hub>, l: &Lang, area: &str) -> Option<IntentResult> {
    let area = area_named(hub, l, area)?;
    let temps: Vec<(String, f64, String)> = hub
        .registry
        .entities_in_area(&area.id)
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
        return result("get_temperature", fill(l.replies.no_temperature, &[("w", &area.name)]), vec![], vec![]);
    }
    let avg = use_.iter().map(|x| x.1).sum::<f64>() / use_.len() as f64;
    let n = crate::integrations::demo::fmt_num((avg * 10.0).round() / 10.0);
    let reply = fill(l.replies.temperature, &[("w", &area.name), ("n", &n), ("u", &use_[0].2)]);
    result("get_temperature", reply, use_.iter().map(|x| x.0.clone()).collect(), vec![])
}

/// The answer to a sentence nothing understood: in the caller's language when there is a table
/// for it, else in the language the sentence's letters suggest.
/// A command that parsed but whose target matches nothing on this hub ("turn on the lights"
/// before any light is added): say what was missing instead of "didn't understand".
pub fn not_found(text: &str, language: Option<&str>) -> Option<String> {
    let p = parse(text, language)?;
    (!p.target.is_empty()).then(|| fill(p.lang.replies.not_found, &[("w", &p.target)]))
}

pub fn not_understood(text: &str, language: Option<&str>) -> &'static str {
    order(text, language)[0].replies.not_understood
}

/// Which intent a sentence would trigger, without a hub: `(intent, target
/// phrase)`. Used by the voice benchmark to compare transcripts with labels.
pub fn classify(text: &str) -> Option<(String, String)> {
    let Parsed { kind, target, number, .. } = parse(text, None)?;
    let (intent, target) = match kind {
        Kind::LightsOn => ("list_lights_on", String::new()),
        Kind::TempIn => ("get_temperature", target),
        Kind::On | Kind::OnOpen => ("turn_on", target),
        Kind::Off | Kind::OffClose => ("turn_off", target),
        Kind::Toggle => ("toggle", target),
        Kind::Brightness => ("set_brightness", format!("{target} {number}")),
        Kind::Degrees | Kind::SetPlain => ("set_value", format!("{target} {number}")),
        Kind::Open => ("open", target),
        Kind::Close => ("close", target),
        Kind::Lock => ("lock", target),
        Kind::Unlock => ("unlock", target),
        Kind::Activate | Kind::ActivateScene | Kind::ActivateScript => ("activate", target),
        Kind::Is(want) => ("query_state", format!("{target} {}", want.word())),
        Kind::What => ("get_state", target),
    };
    Some((intent.to_owned(), target))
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
        handle(h, t, Context::new(), None).await.unwrap_or_else(|| panic!("not understood: {t}"))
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
        assert_eq!(r.outcome, Outcome::Done);
        // Already on: done as well. A question gets an answer, a refusal is a failure.
        assert_eq!(ask(&h, "Turn on the floor lamp!").await.outcome, Outcome::Done);
        assert_eq!(ask(&h, "is the floor lamp on").await.outcome, Outcome::Answer);
        let no: Gate = Arc::new(|_, _, _| Err("no".into()));
        assert_eq!(scoped(no, None, ask(&h, "Turn on the floor lamp!")).await.outcome, Outcome::Failed);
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
        assert!(handle(&h, "turn on the jacuzzi", Context::new(), None).await.is_none());
        assert!(handle(&h, "sing me a song", Context::new(), None).await.is_none());
    }

    /// Through the real services: a voice panel switches off its own room and nothing else.
    #[tokio::test]
    async fn a_satellite_turns_off_its_room() {
        use crate::auth::{Actor, Principal};
        let (h, _d) = demo_hub().await;
        ask(&h, "turn on the lights").await;
        let room = h.registry.entity_area("light.floor_lamp");
        let who = Principal::satellite(&h, "assist_satellite.panel", room);
        let cfg = crate::ai::AiConfig { allow_control: true, ..Default::default() };
        let gate = crate::voice::gate_for(&h, &cfg, &crate::ai::Caller::user(who.clone()));
        let r = scoped(gate, Some(Arc::new(Actor::new(who))), handle(&h, "turn off the lights", Context::new(), None)).await.unwrap();
        let mut changed = r.changed.clone();
        changed.sort();
        assert_eq!(changed, ["light.ceiling_light", "light.floor_lamp"], "{}", r.reply);
        assert!(r.reply.contains("Living Room"), "{}", r.reply);
        assert_eq!(h.states.get("light.kitchen_spots").unwrap().state, "on");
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
        let r = GATE.scope(gate, handle(&h, "turn on the floor lamp", Context::new(), None)).await.unwrap();
        assert!(r.reply.contains("not allowed"), "{}", r.reply);
        assert!(r.changed.is_empty());
        assert_eq!(h.states.get("light.floor_lamp").unwrap().state, "off");
    }
}
