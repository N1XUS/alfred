//! Automation / script / scene data model (HA-compatible JSON/YAML shape).

use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Single,
    Restart,
    Queued,
    Parallel,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Automation {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub mode: Mode,
    /// HA `max`: queued/parallel runs (waiting + running) allowed at once.
    /// Default [`DEFAULT_MAX_RUNS`]; further triggers are dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    /// HA `max_exceeded`: log level for a trigger dropped by `max`
    /// (`silent`, `debug`, `info`, `warning` (default), `error`, `critical`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_exceeded: Option<String>,
    #[serde(default, alias = "trigger", deserialize_with = "list_of_values")]
    pub triggers: Vec<Value>,
    #[serde(default, alias = "condition", deserialize_with = "list_of_values")]
    pub conditions: Vec<Value>,
    #[serde(default, alias = "action", deserialize_with = "list_of_values")]
    pub actions: Vec<Value>,
    #[serde(default)]
    pub variables: Map<String, Value>,
    /// HA `trigger_variables`: available to trigger templates and the run.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub trigger_variables: Map<String, Value>,
    #[serde(default)]
    pub last_triggered: Option<DateTime<Utc>>,
    /// Blueprint instance: triggers/conditions/actions/variables/mode come from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_blueprint: Option<super::blueprint::UseBlueprint>,
    /// What to do about outages: missed triggers and failed actions.
    #[serde(default, skip_serializing_if = "Recovery::is_off")]
    pub recovery: Recovery,
}

/// HA's default `max` for queued/parallel mode.
pub const DEFAULT_MAX_RUNS: u32 = 10;

const MAX_EXCEEDED_LEVELS: [&str; 9] = ["silent", "notset", "debug", "info", "warning", "warn", "error", "critical", "fatal"];

impl Automation {
    /// Runs allowed at once in queued/parallel mode.
    pub fn max_runs(&self) -> usize {
        max_runs(self.max)
    }
}

impl Script {
    /// Runs allowed at once in queued/parallel mode.
    pub fn max_runs(&self) -> usize {
        max_runs(self.max)
    }
}

/// HA `max` (default [`DEFAULT_MAX_RUNS`], at least 1).
fn max_runs(max: Option<u32>) -> usize {
    max.unwrap_or(DEFAULT_MAX_RUNS).max(1) as usize
}

/// `max` / `max_exceeded` of an automation or script.
pub fn validate_run_limits(max: Option<u32>, max_exceeded: Option<&str>) -> Result<()> {
    if max == Some(0) {
        bail!("max must be at least 1");
    }
    if let Some(l) = max_exceeded {
        if !MAX_EXCEEDED_LEVELS.contains(&l.to_ascii_lowercase().as_str()) {
            bail!("max_exceeded must be one of {}", MAX_EXCEEDED_LEVELS.join(", "));
        }
    }
    Ok(())
}

/// Outage handling of one automation (Alfred extension, off by default).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Recovery {
    /// Time / sun triggers that fell while the hub was off (power cut,
    /// restart): run the latest one on start if it was due at most this many
    /// minutes ago. 0 = skip missed triggers.
    #[serde(default)]
    pub catch_up_within_min: u32,
    /// A failing action (device offline, network down) is retried this many
    /// times. 0 = no retries.
    #[serde(default)]
    pub retry_attempts: u32,
    /// Seconds between retries (default 60, up to a day).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_interval_s: Option<u32>,
    /// A run interrupted by a restart while in a top-level `delay` continues
    /// after the delay on start, if that point is at most this many minutes
    /// past. 0 = interrupted runs are dropped.
    #[serde(default)]
    pub resume_within_min: u32,
}

impl Recovery {
    pub fn is_off(&self) -> bool {
        self.catch_up_within_min == 0 && self.retry_attempts == 0 && self.retry_interval_s.is_none() && self.resume_within_min == 0
    }

    /// (retries, interval) when retries are on.
    pub fn retry(&self) -> Option<(u32, Duration)> {
        (self.retry_attempts > 0).then(|| (self.retry_attempts.min(100), Duration::from_secs(self.retry_interval_s.unwrap_or(60).clamp(1, 86_400) as u64)))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Script {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub mode: Mode,
    /// HA `max`: queued/parallel runs (waiting + running) allowed at once
    /// (default [`DEFAULT_MAX_RUNS`]); further calls are ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    /// HA `max_exceeded`: log level for a call ignored by `max` or single mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_exceeded: Option<String>,
    #[serde(default, deserialize_with = "list_of_values")]
    pub sequence: Vec<Value>,
    #[serde(default)]
    pub fields: Map<String, Value>,
    /// Blueprint instance: sequence/fields/mode come from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_blueprint: Option<super::blueprint::UseBlueprint>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Scene {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    /// entity_id → state value or {state, ...attributes}
    #[serde(default)]
    pub entities: Map<String, Value>,
}

fn yes() -> bool {
    true
}

/// Accept a single object or a list.
fn list_of_values<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Value>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Null => vec![],
        Value::Array(a) => a,
        other => vec![other],
    })
}

// ------------------------------------------------------------------ triggers

#[derive(Debug, Clone)]
pub enum Trigger {
    State {
        entity_ids: Vec<String>,
        from: Option<Vec<String>>,
        to: Option<Vec<String>>,
        attribute: Option<String>,
        r#for: Option<Duration>,
    },
    NumericState {
        entity_ids: Vec<String>,
        attribute: Option<String>,
        above: Option<NumRef>,
        below: Option<NumRef>,
        value_template: Option<String>,
        r#for: Option<Duration>,
    },
    Time {
        at: Vec<TimeAt>,
    },
    TimePattern {
        hours: Pattern,
        minutes: Pattern,
        seconds: Pattern,
    },
    Sun {
        event: String,
        offset: chrono::Duration,
    },
    /// HA `calendar` trigger: `event` start|end of events of `entity_id`, shifted by `offset`.
    Calendar {
        entity_id: String,
        event: String,
        offset: chrono::Duration,
    },
    Event {
        event_type: Vec<String>,
        event_data: Map<String, Value>,
    },
    /// `allowed_methods` (upper case; default POST + PUT, GET / HEAD opt-in) and
    /// `local_only` (refuse relay / Cloudflare / public callers; absent = false so older
    /// configs keep working, new ones from the UI / assistant write `true`).
    Webhook {
        webhook_id: String,
        allowed_methods: Vec<String>,
        local_only: bool,
    },
    Start,
    Template {
        value_template: String,
        r#for: Option<Duration>,
    },
    Mqtt {
        topic: String,
        payload: Option<String>,
    },
    /// HA `zone`: a person / device_tracker enters or leaves a zone.
    Zone {
        entity_ids: Vec<String>,
        zone: String,
        event: String,
    },
    /// HA `tag`: a `tag_scanned` event for one of `tag_ids` (from `device_ids`).
    Tag {
        tag_ids: Vec<String>,
        device_ids: Option<Vec<String>>,
    },
    /// HA `conversation`: a typed / spoken sentence matches one of `command`.
    /// Handled by [`super::Engine::handle_sentence`], not the event bus.
    Conversation {
        sentences: Vec<super::sentence::Sentence>,
    },
    /// Device trigger on an `event.*` entity (button / remote press):
    /// every new event whose `event_type` is one of `event_types` (any when empty).
    EntityEvent {
        entity_id: String,
        event_types: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum TimeAt {
    Fixed(chrono::NaiveTime),
    /// input_datetime / sensor with timestamp
    Entity(String),
}

/// A number or the state of an entity (`above: sensor.threshold`).
#[derive(Debug, Clone, PartialEq)]
pub enum NumRef {
    Num(f64),
    Entity(String),
}

/// time_pattern field: any, exact, or every N (`/5`).
#[derive(Debug, Clone, PartialEq)]
pub enum Pattern {
    Any,
    Exact(u32),
    Every(u32),
}

impl Pattern {
    pub fn parse(v: Option<&Value>, default_any: bool) -> Result<Self> {
        let s = match v {
            None | Some(Value::Null) => return Ok(if default_any { Pattern::Any } else { Pattern::Exact(0) }),
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::String(s)) => s.trim().to_owned(),
            Some(o) => bail!("invalid time pattern {o}"),
        };
        if s == "*" {
            Ok(Pattern::Any)
        } else if let Some(n) = s.strip_prefix('/') {
            let n: u32 = n.parse()?;
            if n == 0 {
                bail!("time pattern /0");
            }
            Ok(Pattern::Every(n))
        } else {
            Ok(Pattern::Exact(s.parse()?))
        }
    }
    pub fn matches(&self, v: u32) -> bool {
        match self {
            Pattern::Any => true,
            Pattern::Exact(x) => *x == v,
            Pattern::Every(n) => v % n == 0,
        }
    }
}

fn str_list(v: Option<&Value>) -> Option<Vec<String>> {
    match v? {
        Value::Null => None,
        Value::String(s) => Some(vec![s.clone()]),
        Value::Array(a) => Some(a.iter().map(|x| x.as_str().map(str::to_owned).unwrap_or_else(|| x.to_string())).collect()),
        Value::Bool(b) => Some(vec![if *b { "on" } else { "off" }.into()]),
        other => Some(vec![other.to_string()]),
    }
}

fn num_ref(v: Option<&Value>) -> Option<NumRef> {
    match v? {
        Value::Number(n) => n.as_f64().map(NumRef::Num),
        Value::String(s) => s.parse::<f64>().ok().map(NumRef::Num).or_else(|| Some(NumRef::Entity(s.clone()))),
        _ => None,
    }
}

pub fn parse_trigger(v: &Value) -> Result<Trigger> {
    let o = v.as_object().ok_or_else(|| anyhow!("trigger must be an object"))?;
    let platform = o.get("platform").or_else(|| o.get("trigger")).and_then(Value::as_str).ok_or_else(|| anyhow!("trigger needs 'platform'"))?;
    let ids = || crate::core::value_to_list(o.get("entity_id").unwrap_or(&Value::Null));
    let dur = |k: &str| -> Result<Option<Duration>> { o.get(k).map(parse_duration).transpose() };
    Ok(match platform {
        "state" => {
            let entity_ids = ids();
            if entity_ids.is_empty() {
                bail!("state trigger needs entity_id");
            }
            Trigger::State {
                entity_ids,
                from: str_list(o.get("from")),
                to: str_list(o.get("to")),
                attribute: o.get("attribute").and_then(Value::as_str).map(str::to_owned),
                r#for: dur("for")?,
            }
        }
        "numeric_state" => {
            let t = Trigger::NumericState {
                entity_ids: ids(),
                attribute: o.get("attribute").and_then(Value::as_str).map(str::to_owned),
                above: num_ref(o.get("above")),
                below: num_ref(o.get("below")),
                value_template: o.get("value_template").and_then(Value::as_str).map(str::to_owned),
                r#for: dur("for")?,
            };
            if let Trigger::NumericState { above: None, below: None, .. } = t {
                bail!("numeric_state trigger needs above or below");
            }
            t
        }
        "time" => {
            let at = match o.get("at") {
                Some(Value::Array(a)) => a.iter().map(parse_time_at).collect::<Result<_>>()?,
                Some(v) => vec![parse_time_at(v)?],
                None => bail!("time trigger needs 'at'"),
            };
            Trigger::Time { at }
        }
        "time_pattern" => {
            let has_any = ["hours", "minutes", "seconds"].iter().any(|k| o.contains_key(*k));
            if !has_any {
                bail!("time_pattern needs hours, minutes or seconds");
            }
            // HA: unspecified smaller units default to 0, larger to any.
            let (h, m) = (o.contains_key("hours"), o.contains_key("minutes"));
            Trigger::TimePattern {
                hours: Pattern::parse(o.get("hours"), true)?,
                minutes: Pattern::parse(o.get("minutes"), !h)?,
                seconds: Pattern::parse(o.get("seconds"), !(h || m))?,
            }
        }
        "sun" => {
            let event = o.get("event").and_then(Value::as_str).unwrap_or("sunset").to_owned();
            if !matches!(event.as_str(), "sunrise" | "sunset") {
                bail!("sun event must be sunrise or sunset");
            }
            let offset = match o.get("offset") {
                Some(v) => signed_duration(v)?,
                None => chrono::Duration::zero(),
            };
            Trigger::Sun { event, offset }
        }
        "calendar" => {
            let entity_id = o
                .get("entity_id")
                .and_then(Value::as_str)
                .filter(|e| e.starts_with("calendar."))
                .ok_or_else(|| anyhow!("calendar trigger needs a calendar entity_id"))?
                .to_owned();
            let event = o.get("event").and_then(Value::as_str).unwrap_or("start").to_owned();
            if !matches!(event.as_str(), "start" | "end") {
                bail!("calendar event must be start or end");
            }
            let offset = match o.get("offset") {
                Some(v) => signed_duration(v)?,
                None => chrono::Duration::zero(),
            };
            Trigger::Calendar { entity_id, event, offset }
        }
        "event" => Trigger::Event {
            event_type: str_list(o.get("event_type")).ok_or_else(|| anyhow!("event trigger needs event_type"))?,
            event_data: o.get("event_data").and_then(Value::as_object).cloned().unwrap_or_default(),
        },
        "webhook" => {
            let webhook_id = o.get("webhook_id").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("webhook_id required"))?.to_owned();
            let allowed_methods = match str_list(o.get("allowed_methods")) {
                Some(m) => {
                    let m: Vec<String> = m.iter().map(|x| x.to_ascii_uppercase()).collect();
                    if let Some(bad) = m.iter().find(|x| !super::webhook::METHODS.contains(&x.as_str())) {
                        bail!("webhook allowed_methods: unknown method '{bad}' (GET, HEAD, POST, PUT)");
                    }
                    if m.is_empty() {
                        bail!("webhook allowed_methods is empty");
                    }
                    m
                }
                None => super::webhook::DEFAULT_METHODS.iter().map(|x| (*x).to_owned()).collect(),
            };
            let local_only = o.get("local_only").and_then(Value::as_bool).unwrap_or(false);
            Trigger::Webhook { webhook_id, allowed_methods, local_only }
        }
        "homeassistant" | "start" => Trigger::Start,
        "template" => Trigger::Template {
            value_template: o.get("value_template").and_then(Value::as_str).ok_or_else(|| anyhow!("value_template required"))?.to_owned(),
            r#for: dur("for")?,
        },
        "mqtt" => Trigger::Mqtt {
            topic: o.get("topic").and_then(Value::as_str).ok_or_else(|| anyhow!("topic required"))?.to_owned(),
            payload: o.get("payload").and_then(|p| p.as_str().map(str::to_owned).or_else(|| Some(p.to_string()))),
        },
        "zone" => {
            let entity_ids = ids();
            if entity_ids.is_empty() {
                bail!("zone trigger needs entity_id");
            }
            let zone = o
                .get("zone")
                .and_then(Value::as_str)
                .filter(|z| z.starts_with("zone."))
                .ok_or_else(|| anyhow!("zone trigger needs a zone entity (zone.home)"))?
                .to_owned();
            let event = o.get("event").and_then(Value::as_str).unwrap_or("enter").to_owned();
            if !matches!(event.as_str(), "enter" | "leave") {
                bail!("zone event must be enter or leave");
            }
            Trigger::Zone { entity_ids, zone, event }
        }
        "tag" => Trigger::Tag {
            tag_ids: str_list(o.get("tag_id")).filter(|t| !t.is_empty()).ok_or_else(|| anyhow!("tag trigger needs tag_id"))?,
            device_ids: str_list(o.get("device_id")).filter(|d| !d.is_empty()),
        },
        "conversation" => {
            let commands = str_list(o.get("command")).unwrap_or_default();
            if commands.is_empty() {
                bail!("conversation trigger needs command (one or more sentences)");
            }
            let sentences = commands.iter().map(|c| super::sentence::Sentence::parse(c).map_err(|e| anyhow!("sentence '{c}': {e}"))).collect::<Result<_>>()?;
            Trigger::Conversation { sentences }
        }
        // HA device triggers. MQTT ones (`device_automation` discovery, e.g.
        // Zigbee2MQTT remotes) fire `mqtt_device_trigger` events.
        "device" if o.get("domain").and_then(Value::as_str) == Some("mqtt") => {
            let mut event_data = Map::new();
            for k in ["device_id", "type", "subtype"] {
                let v = o.get(k).and_then(Value::as_str).ok_or_else(|| anyhow!("mqtt device trigger needs {k}"))?;
                event_data.insert(k.into(), Value::String(v.to_owned()));
            }
            Trigger::Event { event_type: vec![crate::integrations::mqtt::EVENT_MQTT_DEVICE_TRIGGER.to_owned()], event_data }
        }
        // Bluetooth device triggers (BTHome / Xiaomi buttons and dimmers):
        // `bluetooth_device_event` with type = event key, subtype = event.
        "device" if o.get("domain").and_then(Value::as_str).is_some_and(|d| crate::bluetooth::devices::TRIGGER_DOMAINS.contains(&d)) => {
            let mut event_data = Map::new();
            for k in ["device_id", "type", "subtype"] {
                let v = o.get(k).and_then(Value::as_str).ok_or_else(|| anyhow!("bluetooth device trigger needs {k}"))?;
                event_data.insert(k.into(), Value::String(v.to_owned()));
            }
            Trigger::Event { event_type: vec![crate::bluetooth::devices::EVENT_BLE_DEVICE.to_owned()], event_data }
        }
        // Entity-based device triggers ("Hall sensor detects motion").
        "device" => super::device::trigger(o)?,
        other => bail!("unknown trigger platform '{other}'"),
    })
}

fn parse_time_at(v: &Value) -> Result<TimeAt> {
    let s = v.as_str().ok_or_else(|| anyhow!("time 'at' must be a string"))?;
    if s.contains('.') {
        return Ok(TimeAt::Entity(s.to_owned()));
    }
    Ok(TimeAt::Fixed(parse_time(s)?))
}

pub fn parse_time(s: &str) -> Result<chrono::NaiveTime> {
    chrono::NaiveTime::parse_from_str(s, "%H:%M:%S").or_else(|_| chrono::NaiveTime::parse_from_str(s, "%H:%M")).map_err(|_| anyhow!("invalid time '{s}'"))
}

/// Longest duration/offset accepted anywhere (10 years): beyond it chrono and
/// `DateTime` arithmetic can overflow and panic, and no real automation needs it.
pub const MAX_DURATION_MS: f64 = 10.0 * 365.25 * 86_400_000.0;

/// "HH:MM:SS", "MM:SS"?, seconds number, or {hours, minutes, seconds, milliseconds}.
pub fn parse_duration(v: &Value) -> Result<Duration> {
    let secs = signed_duration(v)?.num_milliseconds();
    if secs < 0 {
        bail!("duration must be positive");
    }
    Ok(Duration::from_millis(secs as u64))
}

pub fn signed_duration(v: &Value) -> Result<chrono::Duration> {
    let ms: f64 = match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0) * 1000.0,
        Value::String(s) => {
            let s = s.trim();
            let (neg, s) = s.strip_prefix('-').map(|r| (true, r)).unwrap_or((false, s));
            let parts: Vec<f64> = s.split(':').map(|p| p.parse::<f64>()).collect::<Result<_, _>>().map_err(|_| anyhow!("invalid duration '{s}'"))?;
            let secs = match parts.as_slice() {
                [s] => *s,
                [h, m] => h * 3600.0 + m * 60.0,
                [h, m, s] => h * 3600.0 + m * 60.0 + s,
                _ => bail!("invalid duration '{s}'"),
            };
            if neg {
                -secs * 1000.0
            } else {
                secs * 1000.0
            }
        }
        Value::Object(o) => {
            let g = |k: &str| o.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            (g("days") * 86400.0 + g("hours") * 3600.0 + g("minutes") * 60.0 + g("seconds")) * 1000.0 + g("milliseconds")
        }
        _ => bail!("invalid duration {v}"),
    };
    if !ms.is_finite() || ms.abs() > MAX_DURATION_MS {
        bail!("duration out of range (at most 10 years)");
    }
    chrono::Duration::try_milliseconds(ms.round() as i64).ok_or_else(|| anyhow!("duration out of range"))
}

/// Validate a full automation; returns a readable error on the first problem.
pub fn validate(a: &Automation) -> Result<()> {
    if a.triggers.is_empty() {
        bail!("automation needs at least one trigger");
    }
    validate_run_limits(a.max, a.max_exceeded.as_deref())?;
    for (i, t) in a.triggers.iter().enumerate() {
        parse_trigger(t).map_err(|e| anyhow!("trigger {}: {e}", i + 1))?;
    }
    for (i, c) in a.conditions.iter().enumerate() {
        validate_condition(c).map_err(|e| anyhow!("condition {}: {e}", i + 1))?;
    }
    validate_actions(&a.actions, "action")?;
    Ok(())
}

pub fn validate_condition(c: &Value) -> Result<()> {
    if c.is_string() {
        return Ok(()); // template shorthand
    }
    let o = c.as_object().ok_or_else(|| anyhow!("condition must be an object"))?;
    let kind = o.get("condition").and_then(Value::as_str).ok_or_else(|| anyhow!("needs 'condition'"))?;
    match kind {
        "state" | "numeric_state" => {
            if o.get("entity_id").is_none() {
                bail!("{kind} condition needs entity_id");
            }
        }
        "time" | "sun" | "template" | "trigger" | "zone" => {}
        "device" => {
            super::device::condition(o)?;
        }
        "learned" => {
            if o.get("state").is_none() {
                bail!("learned condition needs 'state'");
            }
        }
        "and" | "or" | "not" => {
            for sub in o.get("conditions").and_then(Value::as_array).ok_or_else(|| anyhow!("{kind} needs conditions"))? {
                validate_condition(sub)?;
            }
        }
        other => bail!("unknown condition '{other}'"),
    }
    Ok(())
}

/// A single value or a list → list.
pub fn as_list(v: &Value) -> Vec<Value> {
    list(v)
}

fn list(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::Null => vec![],
        o => vec![o.clone()],
    }
}

pub fn validate_actions(actions: &[Value], path: &str) -> Result<()> {
    for (i, a) in actions.iter().enumerate() {
        let p = format!("{path} {}", i + 1);
        let o = a.as_object().ok_or_else(|| anyhow!("{p}: must be an object"))?;
        let known = [
            "service",
            "action",
            "device_id",
            "delay",
            "wait_template",
            "condition",
            "event",
            "choose",
            "repeat",
            "scene",
            "notify",
            "ai",
            "variables",
            "if",
            "stop",
            "parallel",
            "sequence",
            "wait_for_trigger",
            "set_conversation_response",
        ];
        if !known.iter().any(|k| o.contains_key(*k)) {
            bail!("{p}: unknown action (expected one of {})", known.join(", "));
        }
        if o.contains_key("device_id") && !o.contains_key("action") && !o.contains_key("service") && !(o.contains_key("domain") && o.contains_key("type")) {
            bail!("{p}: device action needs domain and type");
        }
        if o.contains_key("device_id")
            && o.contains_key("entity_id")
            && !o.contains_key("action")
            && !o.contains_key("service")
            && o.get("type").and_then(Value::as_str) != Some("notify")
        {
            super::device::action(o).map_err(|e| anyhow!("{p}: {e}"))?;
        }
        if let Some(d) = o.get("delay").filter(|d| !d.as_str().is_some_and(|s| s.contains("{{"))) {
            parse_duration(d).map_err(|e| anyhow!("{p}: {e}"))?;
        }
        if o.contains_key("condition") {
            validate_condition(a).map_err(|e| anyhow!("{p}: {e}"))?;
        }
        if let Some(ch) = o.get("choose").and_then(Value::as_array) {
            for (j, opt) in ch.iter().enumerate() {
                if let Some(seq) = opt.get("sequence").and_then(Value::as_array) {
                    validate_actions(seq, &format!("{p} choose {}", j + 1))?;
                }
            }
        }
        if let Some(seq) = o.get("repeat").and_then(|r| r.get("sequence")) {
            validate_actions(&list(seq), &format!("{p} repeat"))?;
        }
        for k in ["default", "then", "else", "sequence"] {
            if let Some(seq) = o.get(k) {
                validate_actions(&list(seq), &format!("{p} {k}"))?;
            }
        }
        if let Some(par) = o.get("parallel").and_then(Value::as_array) {
            for (j, b) in par.iter().enumerate() {
                validate_actions(&list(b), &format!("{p} parallel {}", j + 1))?;
            }
        }
        if let Some(t) = o.get("wait_for_trigger") {
            for (j, tr) in list(t).iter().enumerate() {
                parse_trigger(tr).map_err(|e| anyhow!("{p} wait_for_trigger {}: {e}", j + 1))?;
            }
        }
        if let Some(c) = o.get("if") {
            for cond in list(c) {
                if cond.is_object() {
                    validate_condition(&cond).map_err(|e| anyhow!("{p} if: {e}"))?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn durations() {
        assert_eq!(parse_duration(&json!("00:01:30")).unwrap(), Duration::from_secs(90));
        assert_eq!(parse_duration(&json!(5)).unwrap(), Duration::from_secs(5));
        assert_eq!(parse_duration(&json!({"minutes": 2})).unwrap(), Duration::from_secs(120));
        assert_eq!(signed_duration(&json!("-00:30:00")).unwrap(), chrono::Duration::minutes(-30));
        assert!(parse_duration(&json!("-1")).is_err());
        assert!(parse_duration(&json!("abc")).is_err());
        // Absurd values are rejected instead of panicking in chrono.
        assert!(parse_duration(&json!(1e300)).is_err());
        assert!(signed_duration(&json!("-9999999999999999999:00:00")).is_err());
        assert!(signed_duration(&json!({"days": 1e18})).is_err());
        assert!(parse_trigger(&json!({"platform": "sun", "offset": "-99999999:00:00"})).is_err());
        assert_eq!(parse_duration(&json!({"days": 3650})).unwrap(), Duration::from_secs(3650 * 86400));
    }

    #[test]
    fn time_pattern_defaults() {
        let t = parse_trigger(&json!({"platform":"time_pattern","minutes":"/5"})).unwrap();
        let Trigger::TimePattern { hours, minutes, seconds } = t else { panic!() };
        assert_eq!(hours, Pattern::Any);
        assert_eq!(minutes, Pattern::Every(5));
        assert_eq!(seconds, Pattern::Exact(0));
        assert!(minutes.matches(10) && !minutes.matches(11));
    }

    #[test]
    fn mqtt_device_trigger_maps_to_event() {
        let t = parse_trigger(
            &json!({"platform": "device", "domain": "mqtt", "device_id": "mqtt_zigbee2mqtt_0x1", "type": "action", "subtype": "on_press", "discovery_id": "x"}),
        )
        .unwrap();
        let Trigger::Event { event_type, event_data } = t else { panic!() };
        assert_eq!(event_type, vec!["mqtt_device_trigger"]);
        assert_eq!(Value::Object(event_data), json!({"device_id": "mqtt_zigbee2mqtt_0x1", "type": "action", "subtype": "on_press"}));
        assert!(parse_trigger(&json!({"platform": "device", "domain": "mqtt", "device_id": "d"})).is_err());
    }

    #[test]
    fn validate_reports_problems() {
        let mut a: Automation = serde_json::from_value(json!({
            "alias": "x", "trigger": {"platform": "state", "entity_id": "light.a", "to": "on"},
            "action": [{"service": "light.turn_off", "target": {"entity_id": "light.a"}}]
        }))
        .unwrap();
        assert!(validate(&a).is_ok());
        assert_eq!(a.triggers.len(), 1, "single trigger object accepted");
        a.triggers.push(json!({"platform": "nope"}));
        assert!(validate(&a).unwrap_err().to_string().contains("trigger 2"));
        a.triggers.pop();
        a.actions.push(json!({"bogus": 1}));
        assert!(validate(&a).unwrap_err().to_string().contains("action 2"));
    }
}
