//! Daily brief: what Alfred did on its own, why, and a one-tap undo.
//!
//! Listens to the bus. An automation run (`automation_triggered`, context = run) owns every service call made
//! in that context or its children, and every state change those calls cause (same context, or on a targeted
//! entity within [`LINK_S`] seconds). Each run that changed something becomes an [`Entry`] with the states
//! before, so it can be undone. Heating / schedule adjustments are only counted; the heating line in the brief
//! comes from the heating runtime's status (today's cost and saving).
//!
//! Agents too: the built-in assistant and MCP clients announce their actions (`agent_action`, see [`announce`]);
//! everything one chat message changed becomes one entry ("You asked: …"). Only the person who asked sees their
//! words; others see who asked.
//!
//! Feedback: undoing an entry, or changing an entity back by hand within [`REVERT_MIN`] minutes, counts
//! against that automation. Two or more in a week puts it under `attention` ("Pause it" / "Keep it").
//!
//! Evening summary: once a day at `brief/evening.at` (default 20:00, hub time zone) one short message — what Alfred
//! did today, the heating line, the first open question — goes to `notify.notify` (the app and every configured
//! target) or one chosen `notify.*` service. Only when there is something to say; counts and automation names only,
//! never what someone typed in chat.
//!
//! kv: `brief/log` (7 days, at most [`MAX_ENTRIES`]), `brief/seen` (user → last look), `brief/keep`
//! (automation → attention dismissed until).

use crate::automation::engine::apply_scene_states;
use crate::automation::Engine;
use crate::core::{bus, slugify, Context, Event, Hub, State, Target, EVENT_AGENT_ACTION, EVENT_AUTOMATION_TRIGGERED, EVENT_CALL_SERVICE, EVENT_STATE_CHANGED};
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Weak};
use text::{list, Text};

const K_LOG: &str = "brief/log";
const K_SEEN: &str = "brief/seen";
const K_KEEP: &str = "brief/keep";
const K_EVENING: &str = "brief/evening";
/// A summary missed by more than this (hub was off) is skipped, not sent late at night.
const EVENING_LATE_H: i64 = 3;
const KEEP_DAYS: i64 = 7;
const MAX_ENTRIES: usize = 300;
/// A state change this soon after an automation's call on that entity belongs to the run.
const LINK_S: i64 = 20;
/// Changing an entity back by hand this soon counts as overriding the automation.
const REVERT_MIN: i64 = 30;
/// Overrides in a week that make an automation worth asking about.
const ATTENTION_AT: usize = 2;
/// Attributes kept for undo (same as scene snapshots).
const UNDO_ATTRS: [&str; 8] = ["brightness", "color_temp_kelvin", "rgb_color", "percentage", "current_position", "temperature", "hvac_mode", "volume_level"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Change {
    pub entity_id: String,
    pub name: String,
    /// State before the run (scene format: `{state, brightness?, …}`), for undo.
    pub before: Value,
    pub from: String,
    pub to: String,
    /// Display value after ("21°" for a thermostat), empty = `to`.
    #[serde(default)]
    pub to_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    /// Run context id.
    pub id: String,
    pub at: DateTime<Utc>,
    /// `automation.x`
    pub automation: String,
    pub name: String,
    pub why: String,
    /// `why` for the UI ([`Text::json`]) when the hub worded it (not the automation's own description).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why_i18n: Option<Value>,
    /// A rule Alfred learned (automation `learned_*`).
    #[serde(default)]
    pub learned: bool,
    pub changes: Vec<Change>,
    #[serde(default)]
    pub undone: Option<DateTime<Utc>>,
    /// Changed back by hand soon after.
    #[serde(default)]
    pub reverted: Option<DateTime<Utc>>,
    /// Who acted: empty = an automation; `assistant` | `mcp` = an agent asked by `user_id`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    /// The chat message (assistant); shown only to `user_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
}

impl Entry {
    fn overridden(&self) -> bool {
        self.undone.is_some() || self.reverted.is_some()
    }
}

/// Evening summary settings (+ the last day it went out).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Evening {
    pub enabled: bool,
    /// "HH:MM", hub time zone
    pub at: String,
    /// `notify.notify` (everywhere) or one `notify.<target>` service
    pub service: String,
    #[serde(default)]
    pub last_sent: Option<chrono::NaiveDate>,
}

impl Default for Evening {
    fn default() -> Self {
        Self { enabled: true, at: "20:00".into(), service: "notify.notify".into(), last_sent: None }
    }
}

impl Evening {
    fn time(&self) -> chrono::NaiveTime {
        chrono::NaiveTime::parse_from_str(&self.at, "%H:%M").unwrap_or(chrono::NaiveTime::from_hms_opt(20, 0, 0).unwrap_or_default())
    }
    /// Due now (local wall clock), not sent today, not hours late.
    fn due(&self, now: chrono::NaiveDateTime) -> bool {
        let at = now.date().and_time(self.time());
        self.enabled && now >= at && now - at <= Duration::hours(EVENING_LATE_H) && self.last_sent != Some(now.date())
    }
}

#[derive(Default)]
struct Live {
    /// context id → run (entry) id; runs not yet in the log wait in `pending`.
    runs: HashMap<String, String>,
    order: VecDeque<String>,
    pending: HashMap<String, Entry>,
    /// entity → (run id, when the run called a service on it)
    targets: HashMap<String, (String, DateTime<Utc>)>,
    /// heating / schedule commands (last 24 h)
    heating: VecDeque<DateTime<Utc>>,
}

impl Live {
    fn link(&mut self, ctx_id: &str, run: &str) {
        if self.runs.insert(ctx_id.to_owned(), run.to_owned()).is_none() {
            self.order.push_back(ctx_id.to_owned());
            while self.order.len() > 4000 {
                if let Some(o) = self.order.pop_front() {
                    self.runs.remove(&o);
                    self.pending.remove(&o);
                }
            }
        }
    }
    fn run_of(&self, c: &Context) -> Option<String> {
        self.runs.get(&c.id).or_else(|| c.parent_id.as_ref().and_then(|p| self.runs.get(p))).cloned()
    }
}

pub struct Brief {
    hub: Arc<Hub>,
    engine: Arc<Engine>,
    log: Mutex<Vec<Entry>>,
    live: Mutex<Live>,
}

fn is_heating(c: &Context) -> bool {
    c.id.starts_with(crate::integrations::heating::runtime::CTX_PREFIX) || c.id.starts_with(crate::core::climate_schedule::CONTEXT_PREFIX)
}

/// Scene-format snapshot of a state (what undo puts back).
fn snapshot(s: &State) -> Value {
    let mut v = Map::new();
    v.insert("state".into(), json!(s.state));
    for k in UNDO_ATTRS {
        if let Some(a) = s.attributes.get(k).filter(|a| !a.is_null()) {
            v.insert(k.into(), a.clone());
        }
    }
    Value::Object(v)
}

fn to_label(s: &State) -> String {
    match s.domain() {
        "climate" => s.attributes.get("temperature").and_then(Value::as_f64).map(|t| format!("{t}°")).unwrap_or_default(),
        "cover" => s.attributes.get("current_position").and_then(Value::as_i64).filter(|p| *p > 0 && *p < 100).map(|p| format!("{p}%")).unwrap_or_default(),
        _ => String::new(),
    }
}

/// The message of one change: a verb key taking the name (grouped with other names in [`entry_text`]), or
/// "Set {name} to {value}".
fn change_verb(c: &Change) -> Result<&'static str, Text> {
    let domain = c.entity_id.split('.').next().unwrap_or("");
    let set = |v: &str| Text::new("brief.change.set_to").p("name", c.name.clone()).p("value", v.to_owned());
    Ok(match (domain, c.to.as_str()) {
        ("cover" | "valve", _) if !c.to_label.is_empty() => return Err(set(&c.to_label)),
        ("cover" | "valve", "open") => "brief.change.opened",
        ("cover" | "valve", "closed") => "brief.change.closed",
        ("lock", "locked") => "brief.change.locked",
        ("lock", "unlocked") => "brief.change.unlocked",
        ("climate", "off") => "brief.change.turned_off",
        ("climate", _) if !c.to_label.is_empty() => return Err(set(&c.to_label)),
        (_, "on") if c.from == "on" => "brief.change.adjusted",
        (_, "on") => "brief.change.turned_on",
        (_, "off") => "brief.change.turned_off",
        (_, "playing") => "brief.change.started",
        (_, "paused") => "brief.change.paused",
        (_, to) => return Err(set(to)),
    })
}

fn change_msg(c: &Change) -> Text {
    change_verb(c).map(|k| Text::new(k).p("name", c.name.clone())).unwrap_or_else(|t| t)
}

/// "Turned off Hall light", "Set Living room to 21°".
pub fn change_text(c: &Change) -> String {
    change_msg(c).en()
}

/// "Turned on Floor lamp and Kitchen spots, closed Blinds": changes with the same verb share it.
fn entry_msg(e: &Entry) -> Text {
    // (verb key, names) in order of first appearance; a change without a shared verb stands alone
    let mut groups: Vec<Result<(&'static str, Vec<String>), Text>> = vec![];
    for c in &e.changes {
        match change_verb(c) {
            Ok(k) => match groups.iter_mut().find_map(|g| g.as_mut().ok().filter(|(v, _)| *v == k)) {
                Some((_, names)) => names.push(c.name.clone()),
                None => groups.push(Ok((k, vec![c.name.clone()]))),
            },
            Err(t) => groups.push(Err(t)),
        }
    }
    let mut parts: Vec<Text> = groups.into_iter().map(|g| g.map(|(k, names)| Text::new(k).t("name", list(&names))).unwrap_or_else(|t| t)).collect();
    let Some(mut out) = parts.pop() else { return Text::raw(e.name.clone()) };
    // later verbs lower-case: "Turned on X, closed Y"
    while let Some(p) = parts.pop() {
        out = Text::new("brief.entry.join").t("first", p).t("rest", out.lower());
    }
    out
}

#[cfg(test)]
fn entry_text(e: &Entry) -> String {
    entry_msg(e).en()
}

/// An agent is about to act in `ctx` (`source`: `assistant` | `mcp`; `who`: display name, e.g. the MCP client;
/// `request`: what the user asked). Its changes then show in the brief. Repeats for one context are ignored.
pub fn announce(hub: &Hub, ctx: &Context, source: &str, who: &str, request: Option<&str>) {
    // The words stay off the bus: any signed-in user can subscribe to all events over the websocket.
    if let Some(r) = request.map(str::trim).filter(|r| !r.is_empty()) {
        let mut q = REQUESTS.lock();
        if !q.iter().any(|(id, _)| *id == ctx.id) {
            q.push_back((ctx.id.clone(), r.chars().take(200).collect()));
            while q.len() > 200 {
                q.pop_front();
            }
        }
    }
    hub.bus.fire(Event::new(EVENT_AGENT_ACTION, json!({ "source": source, "who": who }), ctx.clone()));
}

/// context id → what the user asked, handed from [`announce`] to the brief without the bus.
static REQUESTS: Mutex<VecDeque<(String, String)>> = Mutex::new(VecDeque::new());

fn take_request(ctx_id: &str) -> Option<String> {
    let mut q = REQUESTS.lock();
    let i = q.iter().position(|(id, _)| id == ctx_id)?;
    q.remove(i).map(|(_, r)| r)
}

fn user_name(hub: &Hub, id: &str) -> Option<String> {
    let u: Value = hub.storage.get(&format!("auth/users/{id}")).ok().flatten()?;
    let s = |k: &str| u.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    s("name").or_else(|| s("username"))
}

/// Plain-language reason from the automation's description (as written) or its trigger.
fn why_msg(hub: &Hub, description: &str, source: &str) -> Text {
    if !description.trim().is_empty() {
        return Text::raw(description.trim());
    }
    let name = |id: &str| hub.states.get(id).map(|s| s.name()).unwrap_or_else(|| id.to_owned());
    if let Some(t) = source.strip_prefix("time ") {
        return Text::new("brief.why.scheduled").p("time", t.get(..5).unwrap_or(t));
    }
    if let Some(id) = source.strip_prefix("numeric state of ") {
        return Text::new("brief.why.crossed").p("entity", name(id));
    }
    if let Some(id) = source.strip_prefix("state of ") {
        return Text::new("brief.why.changed").p("entity", name(id));
    }
    match source {
        "sunset" => Text::new("brief.why.sunset"),
        "sunrise" => Text::new("brief.why.sunrise"),
        "time pattern" => Text::new("brief.why.time_pattern"),
        "template" => Text::new("brief.why.template"),
        "" => Text::new("brief.why.triggered"),
        s => Text::new("brief.why.triggered_by").p("source", s),
    }
}

#[cfg(test)]
fn why(hub: &Hub, description: &str, source: &str) -> String {
    why_msg(hub, description, source).en()
}

/// "Floor 1 underfloor ran 23:00–07:00 at a better price, ≈8.71 € saved".
fn best_msg(m: &crate::moves::Move, tz: chrono_tz::Tz) -> Text {
    let key = if m.domain == "ev" { "brief.best.ev" } else { "brief.best.other" };
    Text::new(key).p("subject", m.subject.clone()).time("from", m.from, tz).time("to", m.to, tz).p("saved", crate::moves::saved_text(&m.saved))
}

/// "You undid “Hall motion” twice this week. …" for an attention item (`name`, `overrides`).
fn attention_msg(a: &Value) -> Text {
    Text::new("brief.attention").p("name", a["name"].clone()).p("n", a["overrides"].clone())
}

impl Brief {
    pub fn start(hub: Arc<Hub>, engine: Arc<Engine>) -> Arc<Self> {
        let log = hub.storage.get::<Vec<Entry>>(K_LOG).ok().flatten().unwrap_or_default();
        let me = Arc::new(Self { hub: hub.clone(), engine, log: Mutex::new(log), live: Mutex::new(Live::default()) });
        let mut rx = hub.bus.subscribe();
        let weak: Weak<Self> = Arc::downgrade(&me);
        tokio::spawn(async move {
            while let Some(ev) = bus::recv(&mut rx).await {
                let Some(b) = weak.upgrade() else { break };
                b.on_event(&ev);
            }
        });
        let weak: Weak<Self> = Arc::downgrade(&me);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
            loop {
                tick.tick().await;
                let Some(b) = weak.upgrade() else { break };
                b.evening_tick().await;
            }
        });
        me.register_services();
        me
    }

    // ------------------------------------------------------------ evening summary

    pub fn evening(&self) -> Evening {
        self.hub.storage.get(K_EVENING).ok().flatten().unwrap_or_default()
    }

    /// Change the evening summary settings (only the fields given).
    pub fn set_evening(&self, enabled: Option<bool>, at: Option<&str>, service: Option<&str>) -> Result<Evening> {
        let mut e = self.evening();
        if let Some(v) = enabled {
            e.enabled = v;
        }
        if let Some(at) = at {
            let t = chrono::NaiveTime::parse_from_str(at.trim(), "%H:%M").map_err(|_| anyhow!("time must be HH:MM, e.g. 20:00"))?;
            e.at = t.format("%H:%M").to_string();
        }
        if let Some(svc) = service {
            let name = svc.strip_prefix("notify.").ok_or_else(|| anyhow!("service must be notify.<target>"))?;
            if matches!(name, "persistent_notification" | "send_message") || !self.hub.services.has("notify", name) {
                bail!("no notification service {svc}");
            }
            e.service = svc.to_owned();
        }
        self.hub.storage.set(K_EVENING, &e)?;
        Ok(e)
    }

    /// Where the summary can go: `notify.notify` first, then each target.
    fn evening_targets(&self) -> Vec<Value> {
        let mut v: Vec<Value> = self
            .hub
            .services
            .describe(&[])
            .into_iter()
            .filter(|d| d.domain == "notify" && !matches!(d.service.as_str(), "persistent_notification" | "send_message"))
            .map(|d| {
                if d.service == "notify" {
                    let m = crate::i18n::Msg::new("brief.evening.everywhere");
                    json!({ "service": "notify.notify", "name": m.en(), "i18n": crate::i18n::fields(&[("name", &m)]) })
                } else {
                    json!({ "service": format!("notify.{}", d.service), "name": d.name })
                }
            })
            .collect();
        v.sort_by_key(|x| (x["service"] != "notify.notify", x["service"].as_str().unwrap_or_default().to_owned()));
        v
    }

    /// Today's summary as (title, message), or `None` when there is nothing worth a message.
    pub fn digest(&self) -> Option<(String, String)> {
        self.digest_msg().map(|(t, parts)| (t.en(), parts.iter().map(Text::en).collect::<Vec<_>>().join(" ")))
    }

    /// [`Self::digest`] as texts: the title and the message's sentences (joined with spaces).
    fn digest_msg(&self) -> Option<(Text, Vec<Text>)> {
        let midnight = self.hub.now_local().date_naive().and_hms_opt(0, 0, 0)?.and_local_timezone(self.hub.core_config().tz()).single()?.with_timezone(&Utc);
        let moves_today = crate::moves::between(&self.hub, midnight, Utc::now() + Duration::minutes(1), None);
        let (n, asked, attention) = {
            let log = self.log.lock();
            let today: Vec<&Entry> = log.iter().filter(|e| e.at >= midnight && !e.changes.is_empty()).collect();
            (today.len(), today.iter().filter(|e| !e.by.is_empty()).count(), self.attention(&log))
        };
        let week = self.week_line();
        if n == 0 && attention.is_empty() && crate::moves::best(&moves_today).is_none() && week.is_none() {
            return None;
        }
        let mut parts = vec![];
        if n > 0 {
            let key = match asked {
                0 => "brief.digest.did",
                a if a == n => "brief.digest.did_asked",
                _ => "brief.digest.did_some_asked",
            };
            parts.push(Text::new(key).p("n", n).p("asked", asked));
        }
        if let Some((_, h)) = self.heating_msg(0).filter(|(h, _)| h["cost"].as_f64().unwrap_or(0.0) >= 0.005) {
            parts.push(h);
        }
        if let Some(m) = crate::moves::best(&moves_today) {
            parts.push(Text::new("brief.digest.best").t("move", best_msg(m, self.hub.core_config().tz())));
        }
        if let Some((today, month)) = crate::ai::usage::today_and_month(&self.hub) {
            parts.push(Text::new("brief.digest.ai_cost").p("today", crate::ai::usage::usd(today)).p("month", crate::ai::usage::usd(month)));
        }
        parts.extend(week.map(Text::raw));
        if let Some(a) = attention.first() {
            parts.push(attention_msg(a));
        }
        let title = Text::new(if attention.is_empty() { "brief.digest.title" } else { "brief.digest.title_question" });
        Some((title, parts))
    }

    /// Send the summary now (when there is one). Returns what was sent.
    pub async fn send_evening(&self) -> Result<Value> {
        let e = self.evening();
        let Some((title, message)) = self.digest() else {
            return Ok(json!({ "sent": false, "reason": "nothing new today" }));
        };
        let (domain, service) = e.service.split_once('.').unwrap_or(("notify", "notify"));
        let data: Map<String, Value> = [("title".to_owned(), json!(title)), ("message".to_owned(), json!(message))].into_iter().collect();
        self.hub.call_service(domain, service, Target::default(), data, Context::new()).await?;
        Ok(json!({ "sent": true, "service": e.service, "title": title, "message": message }))
    }

    async fn evening_tick(&self) {
        let mut e = self.evening();
        let now = self.hub.now_local().naive_local();
        if !e.due(now) {
            return;
        }
        e.last_sent = Some(now.date());
        if let Err(err) = self.hub.storage.set(K_EVENING, &e) {
            tracing::warn!("brief: saving evening state: {err:#}");
            return;
        }
        match self.send_evening().await {
            Ok(v) if v["sent"] == true => tracing::info!("brief: evening summary sent via {}", e.service),
            Ok(_) => {}
            Err(err) => tracing::warn!("brief: evening summary via {} failed: {err:#}", e.service),
        }
    }

    fn save(&self, log: &mut Vec<Entry>) {
        let cutoff = Utc::now() - Duration::days(KEEP_DAYS);
        log.retain(|e| e.at >= cutoff);
        if log.len() > MAX_ENTRIES {
            let extra = log.len() - MAX_ENTRIES;
            log.drain(..extra);
        }
        if let Err(e) = self.hub.storage.set(K_LOG, &*log) {
            tracing::warn!("brief: saving log: {e:#}");
        }
    }

    fn on_event(&self, ev: &Event) {
        match ev.event_type.as_str() {
            EVENT_AUTOMATION_TRIGGERED => {
                let source = ev.data.get("source").and_then(Value::as_str).unwrap_or_default();
                if source == "manual" {
                    return; // run by hand: the user did it
                }
                let automation = ev.data.get("entity_id").and_then(Value::as_str).unwrap_or_default().to_owned();
                let def = self.engine.list().into_iter().find(|a| format!("automation.{}", slugify(&a.id)) == automation);
                let name = ev
                    .data
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| def.as_ref().map(|d| d.alias.clone()))
                    .unwrap_or_else(|| automation.clone());
                let why = why_msg(&self.hub, def.as_ref().map(|d| d.description.as_str()).unwrap_or(""), source);
                let e = Entry {
                    id: ev.context.id.clone(),
                    at: ev.time_fired,
                    learned: def.as_ref().is_some_and(|d| d.id.starts_with("learned_")),
                    why: why.en(),
                    why_i18n: why.key().map(|_| why.json()),
                    automation,
                    name,
                    changes: vec![],
                    undone: None,
                    reverted: None,
                    by: String::new(),
                    user_id: None,
                    request: None,
                };
                let mut l = self.live.lock();
                l.link(&ev.context.id, &ev.context.id);
                l.pending.insert(ev.context.id.clone(), e);
            }
            EVENT_AGENT_ACTION => {
                let s = |k: &str| ev.data.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
                let request = take_request(&ev.context.id);
                let mut l = self.live.lock();
                if l.runs.contains_key(&ev.context.id) {
                    return; // another tool call of the same message
                }
                let by = s("source").unwrap_or_else(|| "assistant".into());
                let who = s("who").unwrap_or_else(|| "An assistant".into());
                let e = Entry {
                    id: ev.context.id.clone(),
                    at: ev.time_fired,
                    automation: String::new(),
                    name: if by == "assistant" { "Alfred".into() } else { who },
                    why: String::new(),
                    why_i18n: None,
                    learned: false,
                    changes: vec![],
                    undone: None,
                    reverted: None,
                    by,
                    user_id: ev.context.user_id.clone(),
                    request,
                };
                l.link(&ev.context.id, &ev.context.id);
                l.pending.insert(ev.context.id.clone(), e);
            }
            EVENT_CALL_SERVICE => {
                let mut l = self.live.lock();
                if is_heating(&ev.context) {
                    let now = ev.time_fired;
                    l.heating.push_back(now);
                    while l.heating.front().is_some_and(|t| now - *t > Duration::hours(24)) {
                        l.heating.pop_front();
                    }
                    return;
                }
                let Some(run) = l.run_of(&ev.context) else { return };
                l.link(&ev.context.id, &run);
                let target: Target = ev.data.get("target").and_then(|v| Target::deserialize(v).ok()).unwrap_or_default();
                let mut ids = self.hub.resolve_target(&target);
                if let Some(d) = ev.data.get("service_data").and_then(|d| d.get("entity_id")) {
                    ids.extend(crate::core::value_to_list(d));
                }
                for id in ids {
                    l.targets.insert(id, (run.clone(), ev.time_fired));
                }
                let now = ev.time_fired;
                l.targets.retain(|_, (_, t)| now - *t <= Duration::seconds(LINK_S));
            }
            EVENT_STATE_CHANGED => {
                let Some(ch) = ev.state_change() else { return };
                let (Some(old), Some(new)) = (ch.old_state.as_deref(), ch.new_state.as_deref()) else { return };
                let (a, b) = (snapshot(old), snapshot(new));
                if a == b {
                    return; // only unrelated attributes changed
                }
                if is_heating(&ev.context) {
                    return;
                }
                let run = {
                    let l = self.live.lock();
                    // a device reporting back in a context of its own counts for the run that just commanded it;
                    // a person's change never does
                    l.run_of(&ev.context).or_else(|| {
                        ev.context
                            .user_id
                            .is_none()
                            .then(|| l.targets.get(&new.entity_id).filter(|(_, t)| ev.time_fired - *t <= Duration::seconds(LINK_S)).map(|(r, _)| r.clone()))
                            .flatten()
                    })
                };
                // a person's change (by hand, or through an agent they asked) may put back what a run did
                if run.is_none() || ev.context.user_id.is_some() {
                    self.check_revert(new, ev.time_fired);
                }
                if let Some(run) = run {
                    self.record(&run, old, new);
                }
            }
            _ => {}
        }
    }

    fn record(&self, run: &str, old: &State, new: &State) {
        let change = Change {
            entity_id: new.entity_id.clone(),
            name: new.name(),
            before: snapshot(old),
            from: old.state.clone(),
            to: new.state.clone(),
            to_label: to_label(new),
        };
        let mut log = self.log.lock();
        if let Some(e) = log.iter_mut().rev().find(|e| e.id == run) {
            match e.changes.iter_mut().find(|c| c.entity_id == change.entity_id) {
                // first "before" wins; the last "after" counts
                Some(c) => {
                    c.to = change.to;
                    c.to_label = change.to_label;
                }
                None => e.changes.push(change),
            }
        } else {
            let Some(mut e) = self.live.lock().pending.remove(run) else { return };
            e.changes.push(change);
            log.push(e);
        }
        self.save(&mut log);
    }

    /// Someone (not an automation) put an entity back the way it was before a recent run.
    fn check_revert(&self, new: &State, at: DateTime<Utc>) {
        let mut log = self.log.lock();
        let hit = log
            .iter_mut()
            .rev()
            .take_while(|e| at - e.at <= Duration::minutes(REVERT_MIN))
            .find(|e| !e.overridden() && e.changes.iter().any(|c| c.entity_id == new.entity_id && c.from == new.state && c.to != new.state));
        if let Some(e) = hit {
            e.reverted = Some(at);
            self.save(&mut log);
        }
    }

    // ------------------------------------------------------------ actions

    /// Put back what a run changed. Each entity returns to its state before the run.
    pub async fn undo(&self, id: &str, ctx: Context) -> Result<Value> {
        let states = {
            let mut log = self.log.lock();
            let e = log.iter_mut().find(|e| e.id == id).ok_or_else(|| anyhow!("nothing to undo with id {id}"))?;
            if e.undone.is_some() {
                bail!("already undone");
            }
            if Utc::now() - e.at > Duration::hours(24) {
                bail!("too long ago to undo safely; change it by hand");
            }
            e.undone = Some(Utc::now());
            let states: Map<String, Value> = e.changes.iter().map(|c| (c.entity_id.clone(), c.before.clone())).collect();
            self.save(&mut log);
            states
        };
        let n = states.len();
        apply_scene_states(&self.hub, &states, ctx).await;
        Ok(json!({ "undone": id, "entities": n }))
    }

    /// Turn the automation off (attention: "Pause it").
    pub fn pause(&self, automation: &str) -> Result<Value> {
        let id = self.automation_id(automation)?;
        self.engine.set_enabled(&id, false)?;
        Ok(json!({ "paused": automation }))
    }

    /// Stop asking about this automation for 30 days (attention: "Keep it").
    pub fn keep(&self, automation: &str) -> Result<Value> {
        self.automation_id(automation)?;
        let mut keep: BTreeMap<String, DateTime<Utc>> = self.hub.storage.get(K_KEEP).ok().flatten().unwrap_or_default();
        keep.insert(automation.to_owned(), Utc::now() + Duration::days(30));
        keep.retain(|_, t| *t > Utc::now());
        self.hub.storage.set(K_KEEP, &keep)?;
        Ok(json!({ "kept": automation }))
    }

    fn automation_id(&self, entity: &str) -> Result<String> {
        self.engine
            .list()
            .into_iter()
            .find(|a| format!("automation.{}", slugify(&a.id)) == entity)
            .map(|a| a.id)
            .ok_or_else(|| anyhow!("no automation {entity}"))
    }

    pub fn seen(&self, user: &str) -> Result<()> {
        let mut seen: BTreeMap<String, DateTime<Utc>> = self.hub.storage.get(K_SEEN).ok().flatten().unwrap_or_default();
        seen.insert(user.to_owned(), Utc::now());
        self.hub.storage.set(K_SEEN, &seen)
    }

    // ------------------------------------------------------------ view

    /// Automations overridden [`ATTENTION_AT`]+ times this week (enabled, not kept).
    fn attention(&self, log: &[Entry]) -> Vec<Value> {
        let week = Utc::now() - Duration::days(7);
        let keep: BTreeMap<String, DateTime<Utc>> = self.hub.storage.get(K_KEEP).ok().flatten().unwrap_or_default();
        let mut by: BTreeMap<&str, (usize, usize, &str)> = BTreeMap::new(); // automation → (overrides, runs, name)
        for e in log.iter().filter(|e| e.at >= week && e.by.is_empty()) {
            let x = by.entry(e.automation.as_str()).or_insert((0, 0, e.name.as_str()));
            x.1 += 1;
            if e.overridden() {
                x.0 += 1;
            }
        }
        let enabled: Vec<String> = self.engine.list().into_iter().filter(|a| a.enabled).map(|a| format!("automation.{}", slugify(&a.id))).collect();
        by.into_iter()
            .filter(|(a, (o, _, _))| *o >= ATTENTION_AT && enabled.iter().any(|x| x == a) && keep.get(*a).is_none_or(|t| *t <= Utc::now()))
            .map(|(a, (o, runs, name))| {
                json!({
                    "automation": a,
                    "name": name,
                    "overrides": o,
                    "runs": runs,
                })
            })
            .map(|mut v| {
                let t = attention_msg(&v);
                v["text"] = json!(t.en());
                v["i18n"] = text::fields(&[("text", &t)]).unwrap_or(Value::Null);
                v
            })
            .collect()
    }

    /// The brief for `user`: the last 24 h of what Alfred did, newest first.
    pub async fn view(&self, user: Option<&str>) -> Value {
        let now = Utc::now();
        let seen: Option<DateTime<Utc>> =
            user.and_then(|u| self.hub.storage.get::<BTreeMap<String, DateTime<Utc>>>(K_SEEN).ok().flatten().and_then(|m| m.get(u).copied()));
        let day = now - Duration::hours(24);
        let (items, total, new, attention) = {
            let log = self.log.lock();
            let recent: Vec<&Entry> = log.iter().rev().filter(|e| e.at >= day && !e.changes.is_empty()).collect();
            let new = recent.iter().filter(|e| seen.is_none_or(|s| e.at > s)).count();
            let asked = recent.iter().filter(|e| !e.by.is_empty()).count();
            let items: Vec<Value> = recent
                .iter()
                .take(20)
                .map(|e| {
                    let text = entry_msg(e);
                    let why = self.why_for(e, user);
                    json!({
                        "id": e.id,
                        "at": e.at,
                        "automation": e.automation,
                        "name": e.name,
                        "text": text.en(),
                        "why": why.en(),
                        "i18n": text::fields(&[("text", &text), ("why", &why)]),
                        "by": if e.by.is_empty() { "automation" } else { e.by.as_str() },
                        "mine": e.user_id.is_some() && e.user_id.as_deref() == user,
                        "learned": e.learned,
                        "changes": e.changes.iter().map(|c| json!({ "entity_id": c.entity_id, "name": c.name, "from": c.from, "to": c.to, "text": change_text(c) })).collect::<Vec<_>>(),
                        "undone": e.undone,
                        "reverted": e.reverted,
                        "can_undo": e.undone.is_none(),
                        "new": seen.is_none_or(|s| e.at > s),
                    })
                })
                .collect();
            (items, (recent.len(), asked), new, self.attention(&log))
        };
        let (total, asked) = total;
        let adjustments = self.live.lock().heating.iter().filter(|t| **t >= day).count();
        let heating = self.heating_msg(adjustments).map(|(v, _)| v);
        let moves = self.moves_since(day);
        let n_moves = moves["moves"].as_array().map_or(0, Vec::len);
        let headline = match (total, &heating) {
            (0, _) if n_moves > 0 => Text::new("brief.headline.moves").p("n", n_moves),
            (0, None) => Text::new("brief.headline.empty"),
            (0, Some(_)) => Text::new("brief.headline.heating"),
            (n, _) => Text::new(match asked {
                0 => "brief.headline.did",
                a if a == n => "brief.headline.did_asked",
                _ => "brief.headline.did_some_asked",
            })
            .p("n", n)
            .p("asked", asked),
        };
        let preview = self.digest_msg().map(|(t, parts)| {
            let message: Vec<String> = parts.iter().map(Text::en).collect();
            json!({ "title": t.en(), "message": message.join(" "), "i18n": { "title": t.json(), "message": { "parts": parts.iter().map(Text::json).collect::<Vec<_>>(), "sep": " " } } })
        });
        json!({
            "headline": headline.en(),
            "i18n": text::fields(&[("headline", &headline)]),
            "since": day,
            "seen": seen,
            "total": total,
            "asked": asked,
            "new": new,
            "items": items,
            "heating": heating,
            "moves": moves,
            "attention": attention,
            "evening": {
                "settings": self.evening(),
                "targets": self.evening_targets(),
                "preview": preview,
            },
        })
    }

    /// Why an entry happened, for `viewer`: an automation's reason, or who asked an agent. A chat message is
    /// shown only to the person who wrote it.
    fn why_for(&self, e: &Entry, viewer: Option<&str>) -> Text {
        if e.by.is_empty() {
            return Text::stored(e.why.clone(), e.why_i18n.clone());
        }
        let mine = e.user_id.is_some() && e.user_id.as_deref() == viewer;
        let via = e.by != "assistant";
        let t = match (&e.request, mine) {
            (Some(r), true) => Text::new(if via { "brief.why.you_asked_via_said" } else { "brief.why.you_asked_said" }).p("request", r.clone()),
            (None, true) => Text::new(if via { "brief.why.you_asked_via" } else { "brief.why.you_asked" }),
            _ => match e.user_id.as_deref().and_then(|u| user_name(&self.hub, u)) {
                Some(n) => Text::new(if via { "brief.why.user_asked_via" } else { "brief.why.user_asked" }).p("user", n),
                None => Text::new(if via { "brief.why.asked_via" } else { "brief.why.asked_chat" }),
            },
        };
        if via {
            t.p("agent", e.name.clone())
        } else {
            t
        }
    }

    /// Smart moves since `from` (`crate::moves`): the list, money/other totals and the best one in words.
    fn moves_since(&self, from: DateTime<Utc>) -> Value {
        let list = crate::moves::between(&self.hub, from, Utc::now() + Duration::minutes(1), None);
        let mut v = crate::moves::view(&self.hub, &list);
        let best = crate::moves::best(&list).map(|m| best_msg(m, self.hub.core_config().tz()));
        v["best"] = best.as_ref().map(|b| json!(b.en())).unwrap_or(Value::Null);
        if let Some(i18n) = best.as_ref().and_then(|b| text::fields(&[("best", b)])) {
            v["i18n"] = i18n;
        }
        v
    }

    /// Sundays: the week's savings and the biggest tip (`crate::savings`), when there is something to say.
    fn week_line(&self) -> Option<String> {
        use chrono::Datelike;
        if self.hub.now_local().weekday() != chrono::Weekday::Sun {
            return None;
        }
        let v = crate::savings::view(&self.hub, "week", Utc::now()).ok()?;
        let mut out = vec![];
        if v["money"].as_f64().unwrap_or(0.0) >= 0.01 {
            out.push(v["text"].as_str().unwrap_or_default().replacen("Saved", "This week Alfred saved", 1).replace(" this week", ""));
        }
        let wasted = v.pointer("/waste/money").and_then(Value::as_f64).unwrap_or(0.0);
        if wasted >= 0.5 {
            let unit = v.pointer("/waste/unit").and_then(Value::as_str).unwrap_or_default();
            let top = v
                .pointer("/waste/by_kind")
                .and_then(Value::as_array)
                .and_then(|k| k.iter().max_by(|a, b| a["money"].as_f64().unwrap_or(0.0).total_cmp(&b["money"].as_f64().unwrap_or(0.0))))
                .and_then(|k| k["label"].as_str())
                .unwrap_or_default()
                .to_lowercase();
            out.push(format!("About {wasted:.2} {unit} went to waste, mostly {top}."));
        }
        if let Some(t) = v["tips"].as_array().and_then(|t| t.iter().find(|t| t["monthly"].as_f64().is_some_and(|m| m >= 1.0))) {
            out.push(format!(
                "Tip: {} (about {:.0} {} a month).",
                t["title"].as_str().unwrap_or_default(),
                t["monthly"].as_f64().unwrap_or(0.0),
                t["unit"].as_str().unwrap_or_default()
            ));
        }
        (!out.is_empty()).then(|| out.join(" "))
    }

    /// Today's heating in one line (only when heating is set up): the JSON for the brief and its text.
    fn heating_msg(&self, adjustments: usize) -> Option<(Value, Text)> {
        let st = crate::integrations::heating::runtime()?.status();
        if st.get("configured").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        let today = st.get("today").cloned().unwrap_or_default();
        let unit = st.pointer("/price/unit").and_then(Value::as_str).unwrap_or("€/kWh").replace("/kWh", "");
        let cost = today.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
        let saved = today.get("saved").and_then(Value::as_f64).unwrap_or(0.0);
        let text = if cost < 0.005 && saved < 0.005 {
            Text::new("brief.heating.idle")
        } else if saved >= 0.01 {
            Text::new("brief.heating.saved").fixed("cost", cost, 2).fixed("saved", saved, 2).p("unit", unit.clone())
        } else {
            Text::new("brief.heating.cost").fixed("cost", cost, 2).p("unit", unit.clone())
        };
        let v = json!({ "text": text.en(), "i18n": text::fields(&[("text", &text)]), "cost": cost, "saved": saved, "unit": unit, "adjustments": adjustments, "plan": st.pointer("/plan/headline").cloned().unwrap_or(Value::Null) });
        Some((v, text))
    }

    fn register_services(self: &Arc<Self>) {
        let w = Arc::downgrade(self);
        let me = move || w.upgrade().ok_or_else(|| anyhow!("brief gone"));
        let m = me.clone();
        self.hub.register_service_access(
            crate::core::Access::Control,
            "brief",
            "get",
            "Get daily brief",
            "What Alfred did in the last 24 h, on its own (automations) or when asked (chat, MCP): {headline, total, asked, items:[{id, at, by (automation|assistant|mcp), name, text (what changed), why, learned, mine, changes, undone, reverted, can_undo, new}], heating:{text, saved, cost}, moves:{moves:[{domain, subject, from, to, text (why), saved:[{value, unit, money}], summary}], saved (totals per unit), best (the biggest money saver in words)} (smart moves: things Alfred timed for a better price), attention:[{automation, name, overrides, text}]}. Use it to tell the user what you did for them; brief.undo puts a run back.",
            json!({}),
            Arc::new(move |_hub, call| {
                let m = m.clone();
                Box::pin(async move { Ok(m()?.view(call.context.user_id.as_deref()).await) })
            }),
        );
        let m = me.clone();
        self.hub.register_service(
            "brief",
            "undo",
            "Undo what Alfred did",
            "Put back every entity an item changed (an automation run or an asked-for action; id from brief.get items). Only within 24 h. Undoing an automation run counts as feedback against that automation.",
            json!({ "id": { "description": "item id from brief.get", "required": true, "selector": { "text": {} } } }),
            Arc::new(move |_hub, call| {
                let m = m.clone();
                Box::pin(async move {
                    let id = call.get_str("id").ok_or_else(|| anyhow!("id required"))?.to_owned();
                    m()?.undo(&id, call.context.clone()).await
                })
            }),
        );
        let m = me.clone();
        self.hub.register_service_access(
            crate::core::Access::Control,
            "brief",
            "seen",
            "Mark brief seen",
            "The user has seen the brief (items before now stop counting as new).",
            json!({}),
            Arc::new(move |_hub, call| {
                let m = m.clone();
                Box::pin(async move {
                    let user = call.context.user_id.clone().ok_or_else(|| anyhow!("only for a signed-in user"))?;
                    m()?.seen(&user)?;
                    Ok(Value::Null)
                })
            }),
        );
        let m = me.clone();
        self.hub.register_service(
            "brief",
            "set_evening",
            "Set evening summary",
            "Evening summary of the brief: on/off, time (HH:MM, hub time zone) and where it goes (notify.notify = the app and every target, or one notify.<target>). Only the fields given change.",
            json!({
                "enabled": { "description": "send it", "selector": { "boolean": {} } },
                "at": { "description": "time, HH:MM", "example": "20:00", "selector": { "text": {} } },
                "service": { "description": "notify.notify or notify.<target>", "selector": { "text": {} } },
            }),
            Arc::new(move |_hub, call| {
                let m = m.clone();
                Box::pin(async move {
                    let e = m()?.set_evening(call.data.get("enabled").and_then(Value::as_bool), call.get_str("at"), call.get_str("service"))?;
                    Ok(serde_json::to_value(e)?)
                })
            }),
        );
        let m = me.clone();
        self.hub.register_service(
            "brief",
            "send_evening",
            "Send evening summary now",
            "Send today's summary now to the configured notification service (nothing is sent when there is nothing new).",
            json!({}),
            Arc::new(move |_hub, _call| {
                let m = m.clone();
                Box::pin(async move { m()?.send_evening().await })
            }),
        );
        for (svc, name, desc) in [
            ("pause", "Pause automation from brief", "Turn off an automation the user keeps undoing (attention item). Only with the user's OK."),
            ("keep", "Keep automation", "The user wants to keep an automation they overrode; stop asking about it for 30 days."),
        ] {
            let m = me.clone();
            self.hub.register_service(
                "brief",
                svc,
                name,
                desc,
                json!({ "automation": { "description": "automation entity id, e.g. automation.hall_motion_light", "required": true, "selector": { "entity": { "domain": "automation" } } } }),
                Arc::new(move |_hub, call| {
                    let m = m.clone();
                    Box::pin(async move {
                        let a = call.get_str("automation").ok_or_else(|| anyhow!("automation required"))?.to_owned();
                        let b = m()?;
                        if svc == "pause" {
                            b.pause(&a)
                        } else {
                            b.keep(&a)
                        }
                    })
                }),
            );
        }
    }
}

pub mod text;

#[cfg(test)]
mod tests;
