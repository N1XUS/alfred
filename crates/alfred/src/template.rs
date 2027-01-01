//! Jinja templates (Home Assistant flavoured) via minijinja.
//!
//! Supports: `states('x')`, `states.light.x.state`, `state_attr`, `is_state`,
//! `is_state_attr`, `has_value`, `now()`, `utcnow()`, `as_timestamp`,
//! `area_entities`, `area_name`, `iif`, `float(default)`, `int(default)`,
//! `bool`, plus all minijinja builtins.

use crate::auth::Principal;
use crate::core::{Hub, State as EntityState};
use crate::i18n::Msg;
use anyhow::{anyhow, Result};
use chrono::{DateTime, Datelike, Timelike, Utc};
use minijinja::value::{Kwargs, Object, ObjectRepr, Rest};
use minijinja::{Environment, Error, ErrorKind, State, Value};
use once_cell::sync::Lazy;
use serde_json::Map;
use std::fmt;
use std::sync::Arc;

pub mod help;
pub mod limits;

pub use limits::Limits;

static ENV: Lazy<Environment<'static>> = Lazy::new(build_env);

/// Instruction budget per render (minijinja fuel): bounds CPU of runaway loops.
pub const FUEL: u64 = 2_000_000;
/// Max rendered output.
pub const MAX_OUTPUT: usize = limits::UNTRUSTED.output;
/// Wall-clock limit for renders of user-supplied templates (API / WS / AI).
pub const UNTRUSTED_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// Longest user-supplied template source.
pub const MAX_UNTRUSTED_SOURCE: usize = 32 * 1024;
/// User-supplied renders running at once. A render that timed out keeps its slot
/// until it really ends (blocking threads cannot be cancelled), so repeated
/// requests cannot stack up CPU / memory work on the Pi.
const UNTRUSTED_CONCURRENCY: usize = 2;
static UNTRUSTED_SLOTS: Lazy<Arc<tokio::sync::Semaphore>> = Lazy::new(|| Arc::new(tokio::sync::Semaphore::new(UNTRUSTED_CONCURRENCY)));

/// Render `template` with extra variables (`trigger`, automation variables...).
/// Bounded by [`FUEL`] and the [`limits::HUB`] limits.
pub fn render(hub: &Arc<Hub>, template: &str, vars: &Map<String, serde_json::Value>) -> Result<String> {
    render_as(hub, template, vars, None)
}

/// [`render`] seeing only the entities `viewer` may view (`None`: everything, for
/// automations / system). Hidden entities behave like missing ones (`unknown`).
pub fn render_as(hub: &Arc<Hub>, template: &str, vars: &Map<String, serde_json::Value>, viewer: Option<Arc<Principal>>) -> Result<String> {
    render_limited(hub, template, vars, viewer, limits::HUB)
}

/// A template that came with a device's own message (MQTT discovery): only `vars` and the
/// time are there, every entity is missing, and the strict limits apply.
pub fn render_from_device(hub: &Arc<Hub>, template: &str, vars: &Map<String, serde_json::Value>) -> Result<String> {
    use crate::auth::perm::{Permissions, Role, Scope};
    static NOBODY: Lazy<Arc<Principal>> = Lazy::new(|| {
        let perms = Permissions::compile(Role::Guest, &Scope::default(), None);
        Arc::new(Principal::new(None, "device".into(), Role::Guest, Arc::new(perms)))
    });
    render_limited(hub, template, vars, Some(NOBODY.clone()), limits::UNTRUSTED)
}

/// [`render_as`] within `lim` (see [`limits`]).
pub fn render_limited(hub: &Arc<Hub>, template: &str, vars: &Map<String, serde_json::Value>, viewer: Option<Arc<Principal>>, lim: Limits) -> Result<String> {
    use minijinja::machinery::{parse, CodeGenerator, Vm, WhitespaceConfig};
    if !template.contains("{{") && !template.contains("{%") {
        return Ok(template.to_owned());
    }
    // `alfred:` names are the limit hooks; a variable may not shadow them.
    let mut ctx: std::collections::BTreeMap<String, Value> =
        vars.iter().filter(|(k, _)| !k.starts_with(limits::RESERVED)).map(|(k, v)| (k.clone(), Value::from_serialize(v))).collect();
    ctx.insert("states".into(), Value::from_object(StatesObj(hub.clone(), viewer)));
    let compiled = match cache::get(template, &lim) {
        Some(c) => c,
        None => {
            let src: Arc<str> = template.into();
            let name = "<string>";
            let ast = parse(&src, name, Default::default(), WhitespaceConfig::default()).map_err(|e| TemplateError::of(format!("template syntax: {e}"), &e))?;
            if let Err(m) = limits::check_constants(&ast, &lim) {
                return Err(TemplateError::limit(m, None));
            }
            let mut g = CodeGenerator::new(name, &src);
            g.compile_stmt(&ast);
            let (code, blocks) = g.finish();
            let code = limits::rewrite(&code);
            let blocks = blocks.iter().map(|(k, b)| (*k, limits::rewrite(b))).collect();
            // SAFETY: `code` and `blocks` borrow only from `src` (and the 'static name);
            // `Compiled` keeps that `Arc<str>` alive and unchanged for as long as they live.
            let c = unsafe { cache::Compiled::new(src.clone(), code, blocks) };
            cache::put(src, lim, c)
        }
    };
    let guard = limits::Guard::new(lim);
    let mut out = String::new();
    let r = Vm::new(&ENV).eval(
        compiled.code(),
        Value::from(ctx),
        compiled.blocks(),
        &mut minijinja::machinery::make_string_output(&mut out),
        minijinja::AutoEscape::None,
    );
    let hit = guard.hit();
    drop(guard);
    match r {
        Ok(_) if out.len() > lim.output => Err(TemplateError::limit(limits::kib("template.limit.output", lim.output), None)),
        Ok(_) => Ok(out),
        Err(e) => {
            let msg = hit.or_else(|| match e.kind() {
                ErrorKind::OutOfFuel => Some(Msg::new("template.limit.work")),
                _ if e.to_string().contains("recursion limit exceeded") => Some(Msg::new("template.limit.recursion").p("n", limits::RECURSION as u64)),
                _ => None,
            });
            match msg {
                Some(m) => Err(TemplateError::limit(m, Some(&e))),
                None => Err(TemplateError::of(format!("template error: {e}"), &e)),
            }
        }
    }
}

/// Compiled templates by source: a small LRU, so templates rendered on every state
/// change (automation triggers / conditions, template entities) are parsed and
/// compiled once. An entry remembers the [`Limits`] its constants were checked
/// against; other limits check (and compile) again.
mod cache {
    use super::Limits;
    use minijinja::machinery::Instructions;
    use parking_lot::Mutex;
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Arc;

    /// Entries kept (least recently used dropped first).
    pub const SIZE: usize = 128;
    /// Longer sources are not kept (one-off renders from the API / assistant).
    const MAX_SOURCE: usize = 8 * 1024;

    /// Bytecode that borrows its source. Fields drop in order: the borrowers first.
    pub struct Compiled {
        code: Instructions<'static>,
        blocks: BTreeMap<&'static str, Instructions<'static>>,
        _src: Arc<str>,
    }

    impl Compiled {
        /// # Safety
        /// `code` and `blocks` may borrow only from `src` and `'static` data.
        pub unsafe fn new<'s>(src: Arc<str>, code: Instructions<'s>, blocks: BTreeMap<&'s str, Instructions<'s>>) -> Self {
            // SAFETY (caller): the borrowed text is `src`'s heap buffer, which never moves
            // and outlives both fields (dropped after them, and never handed out mutably).
            unsafe {
                Self {
                    code: std::mem::transmute::<Instructions<'s>, Instructions<'static>>(code),
                    blocks: std::mem::transmute::<BTreeMap<&'s str, Instructions<'s>>, BTreeMap<&'static str, Instructions<'static>>>(blocks),
                    _src: src,
                }
            }
        }
        /// Borrows tied to `self`, never `'static`.
        pub fn code(&self) -> &Instructions<'_> {
            &self.code
        }
        pub fn blocks(&self) -> &BTreeMap<&str, Instructions<'_>> {
            &self.blocks
        }
    }

    struct Entry {
        compiled: Arc<Compiled>,
        checked: Vec<Limits>,
        used: u64,
    }

    #[derive(Default)]
    struct Lru {
        map: HashMap<Arc<str>, Entry>,
        tick: u64,
    }

    static CACHE: once_cell::sync::Lazy<Mutex<Lru>> = once_cell::sync::Lazy::new(Default::default);

    pub fn get(src: &str, lim: &Limits) -> Option<Arc<Compiled>> {
        let mut c = CACHE.lock();
        c.tick += 1;
        let tick = c.tick;
        let e = c.map.get_mut(src)?;
        if !e.checked.contains(lim) {
            return None;
        }
        e.used = tick;
        Some(e.compiled.clone())
    }

    pub fn put(src: Arc<str>, lim: Limits, compiled: Compiled) -> Arc<Compiled> {
        let compiled = Arc::new(compiled);
        if src.len() > MAX_SOURCE {
            return compiled;
        }
        let mut c = CACHE.lock();
        c.tick += 1;
        let tick = c.tick;
        if let Some(e) = c.map.get_mut(&*src) {
            // Already there (checked against other limits): it passed these too.
            e.checked.push(lim);
            e.used = tick;
            return e.compiled.clone();
        }
        if c.map.len() >= SIZE {
            if let Some(old) = c.map.iter().min_by_key(|(_, e)| e.used).map(|(k, _)| k.clone()) {
                c.map.remove(&old);
            }
        }
        c.map.insert(src, Entry { compiled: compiled.clone(), checked: vec![lim], used: tick });
        compiled
    }

    #[cfg(test)]
    pub(super) fn contains(src: &str) -> bool {
        CACHE.lock().map.contains_key(src)
    }

    #[cfg(test)]
    pub(super) fn len() -> usize {
        CACHE.lock().map.len()
    }
}

/// A template syntax / render error with where it happened in the source: `line` (1-based) and
/// the byte range `start..end` (the editor marks it). Displays as its message.
#[derive(Debug, Clone)]
pub struct TemplateError {
    pub message: String,
    pub line: Option<usize>,
    pub range: Option<(usize, usize)>,
    /// A limit that stopped the render (`template.limit.*`): the UI shows it translated.
    pub msg: Option<Msg>,
}

impl TemplateError {
    fn of(message: String, e: &Error) -> anyhow::Error {
        anyhow::Error::new(TemplateError { message, line: e.line(), range: e.range().map(|r| (r.start, r.end)), msg: None })
    }

    /// A limit error (`template.limit.*`), at `e`'s position when known.
    pub fn limit(msg: Msg, e: Option<&Error>) -> anyhow::Error {
        anyhow::Error::new(TemplateError {
            message: msg.en(),
            line: e.and_then(Error::line),
            range: e.and_then(Error::range).map(|r| (r.start, r.end)),
            msg: Some(msg),
        })
    }

    /// The `i18n` object for API error bodies (limit errors only).
    pub fn i18n(&self) -> Option<serde_json::Value> {
        self.msg.as_ref().map(|m| crate::i18n::fields(&[("message", m)]))
    }

    /// `{line, start, end}` (only the known ones) for API error bodies.
    pub fn position(&self) -> serde_json::Value {
        let mut m = Map::new();
        if let Some(l) = self.line {
            m.insert("line".into(), l.into());
        }
        if let Some((s, e)) = self.range {
            m.insert("start".into(), s.into());
            m.insert("end".into(), e.into());
        }
        serde_json::Value::Object(m)
    }
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TemplateError {}

/// Render a user-supplied template (REST `/api/template`, WS `render_template`, AI tool)
/// off the async workers, with a wall-clock timeout on top of the fuel/output limits.
/// `viewer`: the caller (non-admins see only their entities).
pub async fn render_untrusted(hub: &Arc<Hub>, template: String, vars: Map<String, serde_json::Value>, viewer: Option<Principal>) -> Result<String> {
    if template.len() > MAX_UNTRUSTED_SOURCE {
        return Err(TemplateError::limit(limits::kib("template.limit.source", MAX_UNTRUSTED_SOURCE), None));
    }
    let hub = hub.clone();
    // Admins too: they see every entity, but not the coordinates of someone who chose "only me".
    let viewer = viewer.map(Arc::new);
    let deadline = tokio::time::Instant::now() + UNTRUSTED_TIMEOUT;
    let slot = tokio::time::timeout_at(deadline, UNTRUSTED_SLOTS.clone().acquire_owned())
        .await
        .map_err(|_| TemplateError::limit(Msg::new("template.limit.busy"), None))?
        .map_err(|e| anyhow!("template: {e}"))?;
    let task = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        render_limited(&hub, &template, &vars, viewer, limits::UNTRUSTED)
    });
    match tokio::time::timeout_at(deadline, task).await {
        Ok(r) => r.map_err(|e| anyhow!("template task failed: {e}"))?,
        Err(_) => Err(TemplateError::limit(Msg::new("template.limit.timeout"), None)),
    }
}

/// Render and coerce to bool (HA semantics).
pub fn render_bool(hub: &Arc<Hub>, template: &str, vars: &Map<String, serde_json::Value>) -> Result<bool> {
    Ok(truthy(&render(hub, template, vars)?))
}

pub fn truthy(s: &str) -> bool {
    let s = s.trim().to_lowercase();
    match s.as_str() {
        "true" | "on" | "yes" | "enable" | "1" | "open" | "home" => true,
        "" | "false" | "off" | "no" | "disable" | "0" | "none" | "unknown" | "unavailable" => false,
        _ => s.parse::<f64>().map(|f| f != 0.0).unwrap_or(false),
    }
}

/// Render every string inside a JSON value (used for service data in actions).
pub fn render_json(hub: &Arc<Hub>, v: &serde_json::Value, vars: &Map<String, serde_json::Value>) -> Result<serde_json::Value> {
    Ok(match v {
        serde_json::Value::String(s) if s.contains("{{") || s.contains("{%") => {
            let out = render(hub, s, vars)?;
            // Native types: "{{ 5 }}" → 5, "{{ [1,2] }}" → array, else string.
            let trimmed = out.trim();
            match serde_json::from_str::<serde_json::Value>(trimmed) {
                Ok(j) if !j.is_string() => j,
                _ => serde_json::Value::String(out),
            }
        }
        serde_json::Value::Array(a) => serde_json::Value::Array(a.iter().map(|x| render_json(hub, x, vars)).collect::<Result<_>>()?),
        serde_json::Value::Object(o) => serde_json::Value::Object(o.iter().map(|(k, x)| Ok((k.clone(), render_json(hub, x, vars)?))).collect::<Result<_>>()?),
        other => other.clone(),
    })
}

/// Entity ids referenced by a template (for listener filtering). Heuristic.
pub fn referenced_entities(template: &str) -> Vec<String> {
    static RE: Lazy<regex::Regex> = Lazy::new(|| regex::Regex::new(r"\b([a-z_]+\.[a-z0-9_]+)\b").expect("regex"));
    let mut v: Vec<String> = RE
        .captures_iter(template)
        .filter(|c| c.get(1).is_some_and(|m| m.start() == 0 || &template[m.start() - 1..m.start()] != "."))
        .map(|c| c[1].to_owned())
        .filter(|id| !id.starts_with("states.") && !id.starts_with("trigger.") && !id.contains("attributes"))
        .collect();
    // `states.light.x` form
    static RE2: Lazy<regex::Regex> = Lazy::new(|| regex::Regex::new(r"states\.([a-z_]+)\.([a-z0-9_]+)").expect("regex"));
    v.extend(RE2.captures_iter(template).map(|c| format!("{}.{}", &c[1], &c[2])));
    v.sort();
    v.dedup();
    v
}

/// Names of every global function the engine knows (hub + minijinja builtins).
#[cfg(test)]
pub(crate) fn env_globals() -> Vec<String> {
    ENV.globals().map(|(k, _)| k.to_owned()).filter(|k| !k.starts_with(limits::RESERVED)).collect()
}

fn states_of(state: &State) -> Result<Arc<StatesObj>, Error> {
    state.lookup("states").and_then(|v| v.downcast_object::<StatesObj>()).ok_or_else(|| Error::new(ErrorKind::InvalidOperation, "hub not available"))
}

fn hub_of(state: &State) -> Result<Arc<Hub>, Error> {
    states_of(state).map(|o| o.0.clone())
}

/// An entity's state as the template's viewer sees it.
fn get_state(state: &State, id: &str) -> Result<Option<EntityState>, Error> {
    let o = states_of(state)?;
    Ok(viewed(&o.0, o.1.as_deref(), id))
}

/// `id`'s state for `viewer` (`None`: the hub itself): hidden entities are missing, location
/// attributes the viewer may not see are stripped (location privacy).
fn viewed(hub: &Hub, viewer: Option<&Principal>, id: &str) -> Option<EntityState> {
    let Some(p) = viewer else { return hub.states.get(id) };
    if !p.can_view(id) {
        return None;
    }
    let mut s = hub.states.get(id)?;
    hub.location_privacy.redact(p, &mut s);
    Some(s)
}

fn state_value(s: &EntityState) -> Value {
    Value::from_serialize(s)
}

#[derive(Debug)]
struct StatesObj(Arc<Hub>, Option<Arc<Principal>>);

impl StatesObj {
    fn visible(&self, id: &str) -> bool {
        self.1.as_ref().is_none_or(|p| p.can_view(id))
    }
}

impl Object for StatesObj {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Plain
    }
    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        Some(Value::from_object(DomainObj(self.0.clone(), key.as_str()?.to_owned(), self.1.clone())))
    }
    fn call(self: &Arc<Self>, _state: &State<'_, '_>, args: &[Value]) -> Result<Value, Error> {
        let id = args.first().and_then(|v| v.as_str()).ok_or_else(|| Error::new(ErrorKind::MissingArgument, "states(entity_id)"))?;
        Ok(Value::from(self.0.states.get(id).filter(|_| self.visible(id)).map(|s| s.state).unwrap_or_else(|| "unknown".into())))
    }
    fn render(self: &Arc<Self>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<states>")
    }
}

#[derive(Debug)]
struct DomainObj(Arc<Hub>, String, Option<Arc<Principal>>);

impl Object for DomainObj {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Seq
    }
    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        let id = format!("{}.{}", self.1, key.as_str()?);
        viewed(&self.0, self.2.as_deref(), &id).map(|s| state_value(&s))
    }
    fn enumerate(self: &Arc<Self>) -> minijinja::value::Enumerator {
        let mut states = self.0.states.domain(&self.1);
        if let Some(p) = &self.2 {
            states.retain(|s| p.can_view(&s.entity_id));
            states = self.0.location_privacy.redact_all(p, states);
        }
        let v: Vec<Value> = states.iter().map(state_value).collect();
        minijinja::value::Enumerator::Values(v)
    }
}

#[derive(Debug)]
struct DateTimeObj(DateTime<chrono::FixedOffset>);

impl Object for DateTimeObj {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Plain
    }
    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        let d = &self.0;
        Some(match key.as_str()? {
            "year" => d.year().into(),
            "month" => d.month().into(),
            "day" => d.day().into(),
            "hour" => d.hour().into(),
            "minute" => d.minute().into(),
            "second" => d.second().into(),
            "weekday" => d.weekday().num_days_from_monday().into(),
            "isoweekday" => d.weekday().number_from_monday().into(),
            "timestamp" => (d.timestamp() as f64).into(),
            "date" => d.format("%Y-%m-%d").to_string().into(),
            "time" => d.format("%H:%M:%S").to_string().into(),
            _ => return None,
        })
    }
    fn call_method(self: &Arc<Self>, _state: &State<'_, '_>, method: &str, args: &[Value]) -> Result<Value, Error> {
        match method {
            "isoformat" => Ok(self.0.to_rfc3339().into()),
            "timestamp" => Ok((self.0.timestamp() as f64).into()),
            "strftime" => {
                let fmt = args.first().and_then(|v| v.as_str()).unwrap_or("%Y-%m-%d %H:%M:%S");
                Ok(formatted(&self.0, fmt)?.into())
            }
            _ => Err(Error::new(ErrorKind::UnknownMethod, method.to_owned())),
        }
    }
    fn render(self: &Arc<Self>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.format("%Y-%m-%d %H:%M:%S%.6f%:z"))
    }
}

/// `d` in a template's own format. `DelayedFormat::to_string` panics on a format chrono does
/// not know (`%Q`), so the error is caught here.
fn formatted<Tz: chrono::TimeZone>(d: &DateTime<Tz>, format: &str) -> Result<String, Error>
where
    Tz::Offset: fmt::Display,
{
    use std::fmt::Write as _;
    let mut out = String::new();
    match write!(out, "{}", d.format(format)) {
        Ok(()) => Ok(out),
        Err(_) => Err(Error::new(ErrorKind::InvalidOperation, format!("invalid time format '{format}'"))),
    }
}

fn build_env() -> Environment<'static> {
    let mut env = Environment::new();
    env.set_undefined_behavior(minijinja::UndefinedBehavior::Lenient);
    env.set_fuel(Some(FUEL));
    limits::install(&mut env);

    env.add_function("state_attr", |state: &State, id: String, attr: String| -> Result<Value, Error> {
        Ok(get_state(state, &id)?.and_then(|s| s.attributes.get(&attr).cloned()).map(|v| Value::from_serialize(&v)).unwrap_or(Value::from(())))
    });
    env.add_function("is_state", |state: &State, id: String, val: Value| -> Result<bool, Error> {
        let cur = get_state(state, &id)?.map(|s| s.state).unwrap_or_default();
        Ok(match val.as_str() {
            Some(s) => cur == s,
            None => val.try_iter().map(|mut it| it.any(|v| v.as_str() == Some(cur.as_str()))).unwrap_or(false),
        })
    });
    env.add_function("is_state_attr", |state: &State, id: String, attr: String, val: Value| -> Result<bool, Error> {
        let cur = get_state(state, &id)?.and_then(|s| s.attributes.get(&attr).cloned());
        Ok(cur.map(|c| Value::from_serialize(&c) == val).unwrap_or(false))
    });
    env.add_function("has_value", |state: &State, id: String| -> Result<bool, Error> { Ok(get_state(state, &id)?.is_some_and(|s| !s.is_unavailable())) });
    env.add_function("now", |state: &State| -> Result<Value, Error> {
        let hub = hub_of(state)?;
        Ok(Value::from_object(DateTimeObj(hub.now_local().fixed_offset())))
    });
    env.add_function("utcnow", || Value::from_object(DateTimeObj(Utc::now().fixed_offset())));
    env.add_function("as_timestamp", |v: Value| -> Value {
        if let Some(o) = v.downcast_object_ref::<DateTimeObj>() {
            return Value::from(o.0.timestamp() as f64);
        }
        v.as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| Value::from(d.timestamp() as f64)).unwrap_or(Value::from(()))
    });
    env.add_function("as_datetime", |v: String| -> Value {
        DateTime::parse_from_rfc3339(&v).map(|d| Value::from_object(DateTimeObj(d))).unwrap_or(Value::from(()))
    });
    env.add_function("area_entities", |state: &State, area: String| -> Result<Vec<String>, Error> {
        let o = states_of(state)?;
        let id = o.0.registry.area_by_name(&area).map(|a| a.id).unwrap_or(area);
        Ok(o.0.registry.entities_in_area(&id).into_iter().filter(|e| o.visible(e)).collect())
    });
    env.add_function("area_name", |state: &State, id: String| -> Result<Value, Error> {
        let o = states_of(state)?;
        let reg = &o.0.registry;
        let area = match reg.entity_area(&id) {
            Some(a) => o.visible(&id).then_some(a),
            None => Some(id),
        };
        // Someone who sees only part of the home knows only the rooms of what they see.
        let knows = |a: &str| o.1.as_ref().is_none_or(|p| p.all_scope()) || reg.entities_in_area(a).iter().any(|e| o.visible(e));
        let area = area.and_then(|a| reg.area(&a)).filter(|a| knows(&a.id));
        Ok(area.map(|a| Value::from(a.name)).unwrap_or(Value::from(())))
    });
    env.add_function("iif", |cond: Value, a: Option<Value>, b: Option<Value>| -> Value {
        if cond.is_true() {
            a.unwrap_or(Value::from(true))
        } else {
            b.unwrap_or(Value::from(false))
        }
    });
    env.add_function("expand", |state: &State, ids: Rest<Value>| -> Result<Vec<Value>, Error> {
        let _ = hub_of(state)?;
        let mut out = Vec::new();
        for v in ids.iter() {
            let list: Vec<String> = match v.as_str() {
                Some(s) => vec![s.to_owned()],
                None => v.try_iter().map(|it| it.filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
            };
            for id in list {
                if let Some(s) = get_state(state, &id)? {
                    out.push(state_value(&s));
                }
            }
        }
        Ok(out)
    });

    // Filters with HA-style defaults.
    env.add_filter("float", |v: Value, default: Option<Value>| -> Result<Value, Error> {
        let parsed = match v.as_str() {
            Some(s) => s.trim().parse::<f64>().ok(),
            None => f64::try_from(v.clone()).ok(),
        };
        match (parsed, default) {
            (Some(f), _) => Ok(Value::from(f)),
            (None, Some(d)) => Ok(d),
            (None, None) => Err(Error::new(ErrorKind::InvalidOperation, format!("float got invalid input '{v}' and no default"))),
        }
    });
    env.add_filter("int", |v: Value, default: Option<Value>| -> Result<Value, Error> {
        let parsed = match v.as_str() {
            Some(s) => s.trim().parse::<f64>().ok(),
            None => f64::try_from(v.clone()).ok(),
        };
        match (parsed, default) {
            (Some(f), _) => Ok(Value::from(f.trunc() as i64)),
            (None, Some(d)) => Ok(d),
            (None, None) => Err(Error::new(ErrorKind::InvalidOperation, format!("int got invalid input '{v}' and no default"))),
        }
    });
    env.add_filter("bool", |v: Value| -> bool { v.as_str().map(truthy).unwrap_or_else(|| v.is_true()) });
    env.add_filter("timestamp_custom", |v: Value, fmt: Option<String>, kw: Kwargs| -> Result<String, Error> {
        let ts = f64::try_from(v)?;
        let _ = kw.get::<Option<bool>>("local");
        let d = DateTime::from_timestamp(ts as i64, 0).unwrap_or_default();
        formatted(&d, fmt.as_deref().unwrap_or("%Y-%m-%d %H:%M:%S"))
    });
    env.add_filter("multiply", |v: Value, m: f64| -> Result<f64, Error> { Ok(f64::try_from(v)? * m) });
    env.add_filter("is_defined", |v: Value| -> bool { !v.is_undefined() });
    env
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Context;

    #[test]
    fn an_unknown_time_format_is_an_error() {
        let (h, _d) = crate::testkit::hub();
        for t in ["{{ now().strftime('%Q') }}", "{{ now().strftime('%') }}", "{{ 0 | timestamp_custom('%Q') }}"] {
            assert!(render(&h, t, &Map::new()).is_err(), "{t}");
            assert!(render_from_device(&h, t, &Map::new()).is_err(), "{t}");
        }
        assert_eq!(render(&h, "{{ 0 | timestamp_custom('%Y') }}", &Map::new()).unwrap(), "1970");
    }

    #[test]
    fn device_templates_do_not_learn_rooms() {
        let (h, _d) = crate::testkit::hub();
        let area = h.registry.create_area("Kitchen", None, None);
        let t = format!("{{{{ area_name('{}') }}}}", area.id);
        assert_eq!(render(&h, &t, &Map::new()).unwrap(), "Kitchen");
        assert_ne!(render_from_device(&h, &t, &Map::new()).unwrap(), "Kitchen");
    }

    #[test]
    fn compiled_templates_are_cached_and_limits_still_apply() {
        let (h, _d) = crate::testkit::hub();
        h.set_state("sensor.cache_x", "4", Default::default(), Context::new());
        let t = "{{ states('sensor.cache_x') | int * 2 }} cache-test";
        assert_eq!(render(&h, t, &Map::new()).unwrap(), "8 cache-test");
        assert!(cache::contains(t));
        h.set_state("sensor.cache_x", "5", Default::default(), Context::new());
        assert_eq!(render(&h, t, &Map::new()).unwrap(), "10 cache-test", "cached code, fresh state");
        // Checked against the admin limits only: the stricter ones check again and refuse.
        let big = "{{ ('a' * 2000000) | length }} cache-test";
        assert_eq!(render_limited(&h, big, &Map::new(), None, limits::HUB).unwrap(), "2000000 cache-test");
        assert!(render_limited(&h, big, &Map::new(), None, limits::UNTRUSTED).is_err());
        assert!(render_limited(&h, big, &Map::new(), None, limits::UNTRUSTED).is_err());
        // Errors are not cached; the work budget still stops a cached loop.
        let spin = "{% for i in range(100000) %}{% for j in range(100000) %}{% endfor %}{% endfor %} cache-test";
        for _ in 0..2 {
            assert!(render(&h, spin, &Map::new()).is_err());
        }
        // Bounded.
        for i in 0..(cache::SIZE + 20) {
            assert_eq!(render(&h, &format!("{{{{ {i} }}}} cache-fill"), &Map::new()).unwrap(), format!("{i} cache-fill"));
        }
        assert!(cache::len() <= cache::SIZE);
    }
    use serde_json::json;

    use crate::testkit::hub;

    #[tokio::test]
    async fn renders_ha_style_templates() {
        let (h, _d) = hub();
        let mut a = crate::core::Attributes::new();
        a.insert("unit_of_measurement".into(), json!("°C"));
        h.states.set("sensor.temp", "21.5", a, false, Context::new());
        h.states.set("light.x", "on", Default::default(), false, Context::new());
        let v = Map::new();
        assert_eq!(render(&h, "{{ states('sensor.temp') | float + 1 }}", &v).unwrap(), "22.5");
        assert_eq!(render(&h, "{{ states.sensor.temp.state }}", &v).unwrap(), "21.5");
        assert_eq!(render(&h, "{{ state_attr('sensor.temp','unit_of_measurement') }}", &v).unwrap(), "°C");
        assert_eq!(render(&h, "{{ states('sensor.nope') | float(7) }}", &v).unwrap(), "7");
        assert!(render_bool(&h, "{{ is_state('light.x', 'on') }}", &v).unwrap());
        assert!(render_bool(&h, "{{ is_state('light.x', ['off','on']) }}", &v).unwrap());
        assert!(!render_bool(&h, "{{ is_state('light.x', 'off') }}", &v).unwrap());
        assert_eq!(render(&h, "{{ states.light | list | length }}", &v).unwrap(), "1");
        let hour: u32 = render(&h, "{{ now().hour }}", &v).unwrap().parse().unwrap();
        assert!(hour < 24);
        let mut vars = Map::new();
        vars.insert("trigger".into(), json!({"to_state": {"state": "on"}}));
        assert_eq!(render(&h, "{{ trigger.to_state.state }}", &vars).unwrap(), "on");
    }

    #[tokio::test]
    async fn render_json_keeps_native_types() {
        let (h, _d) = hub();
        let out = render_json(&h, &json!({"b": "{{ 100 + 55 }}", "s": "x{{ 1 }}", "n": 3}), &Map::new()).unwrap();
        assert_eq!(out, json!({"b": 155, "s": "x1", "n": 3}));
    }

    #[tokio::test]
    async fn untrusted_templates_are_bounded() {
        let (h, _d) = hub();
        let v = Map::new();
        // CPU: nested loops run out of fuel instead of spinning.
        let e =
            render_untrusted(&h, "{% for i in range(10000) %}{% for j in range(10000) %}{% endfor %}{% endfor %}".into(), v.clone(), None).await.unwrap_err();
        assert!(e.to_string().contains("too much work"), "{e}");
        // Memory: output is capped.
        let e = render(&h, "{% for i in range(2000) %}{{ 'x' * 1000 }}{% endfor %}", &v).unwrap_err();
        assert!(e.to_string().contains("larger than 256 KiB"), "{e}");
        // Normal templates still work.
        assert_eq!(render_untrusted(&h, "{{ 1 + 1 }}".into(), v.clone(), None).await.unwrap(), "2");
        // Oversized sources are refused before parsing.
        let big = format!("{{{{ 1 }}}}{}", " ".repeat(MAX_UNTRUSTED_SOURCE));
        assert!(render_untrusted(&h, big, v.clone(), None).await.unwrap_err().to_string().contains("longer than"));
        // Slots are released after each render.
        for _ in 0..(UNTRUSTED_CONCURRENCY * 3) {
            assert_eq!(render_untrusted(&h, "{{ 2 }}".into(), v.clone(), None).await.unwrap(), "2");
        }
    }

    /// Hostile user templates (#45): each fails fast with a translatable limit error
    /// instead of allocating hundreds of MiB (or overflowing the stack).
    #[tokio::test]
    async fn hostile_templates_fail_fast_with_a_hub_message() {
        let (h, _d) = hub();
        let cases = [
            "{% for i in range(10**9) %}{% endfor %}",
            "{{ 'x' * 10**9 }}",
            "{{ ('x' * 10**8) | length }}",
            "{{ ([0] * 10**8) | list | length }}",
            "{{ ([0] * 10**6) | list | length }}",
            "{% set a = 'x' * 10**6 %}{% set b = a ~ a %}{% set c = b ~ b %}{{ c | length }}",
            "{% set a = 'x' * 10**6 %}{{ (a + a + a) | length }}",
            "{% set ns = namespace(s='x' * 1000) %}{% for i in range(40) %}{% set ns.s = ns.s ~ ns.s %}{% endfor %}{{ ns.s | length }}",
            "{% set ns = namespace(l=[]) %}{% for i in range(100000) %}{% set ns.l = ns.l + [('y' * 1000) ~ i] %}{% endfor %}{{ ns.l | length }}",
            "{% set ns = namespace(l=[]) %}{% for i in range(1000) %}{% for j in range(1000) %}{% set ns.l = ns.l + [i * j] %}{% endfor %}{% endfor %}{{ ns.l | length }}",
            "{{ (['x' * 10**5] * 100000) | join }}",
            "{{ (['x' * 10**5] * 100000) | map('upper') | list | length }}",
            "{{ ('ab' * 10**5) | replace('a', 'x' * 10**5) | length }}",
            "{{ 'x' | indent(10**8, true) }}",
            "{{ '%999999999s' | format('x') }}",
            "{{ [1] | batch(10**8, 0) | list | length }}",
            "{{ [1] | slice(10**8) | list | length }}",
            "{{ (['x' * 10**5] * 100000) | tojson | length }}",
            "{{ (['x' * 10**5] * 100000) | string | length }}",
            "{% set x %}{% for i in range(100000) %}0123456789012345678901234567890123456789012345678901234567890123456789{% endfor %}{% endset %}{{ x | length }}",
            "{% macro f(n) %}{{ f(n + 1) }}{% endmacro %}{{ f(0) }}",
            "{{ ('x' * 10**6 ~ 'x' * 10**6) | length }}",
            "{{ (('x' * 10**5) * 11) | length }}",
            "{% set ns = namespace(n=none) %}{% for i in range(100000) %}{% set ns.n = namespace(p=ns.n) %}{% endfor %}x",
            "{% set ns = namespace(d={}) %}{% for i in range(100000) %}{% set ns.d = {'a': ns.d} %}{% endfor %}x",
            "{% set ns = namespace(d=1) %}{% for i in range(60) %}{% set ns.d = dict(a=ns.d, b=ns.d) %}{% endfor %}x",
            "{% set ns = namespace(l=[]) %}{% for i in range(100000) %}{% set ns.l = [ns.l] %}{% endfor %}{{ ns.l | length }}",
        ];
        for t in cases {
            let start = std::time::Instant::now();
            let e = render_untrusted(&h, t.into(), Map::new(), None).await.expect_err(t);
            let te = e.downcast_ref::<TemplateError>().unwrap_or_else(|| panic!("{t}: untyped error {e:#}"));
            assert!(te.msg.as_ref().is_some_and(|m| m.key.starts_with("template.limit.")), "{t}: {e:#}");
            assert!(start.elapsed() < std::time::Duration::from_secs(2), "{t}: took {:?}", start.elapsed());
        }
    }

    /// Ordinary templates (incl. the docs' examples) are well inside the limits.
    #[tokio::test]
    async fn real_templates_stay_inside_the_limits() {
        let (h, _d) = hub();
        for i in 0..300 {
            h.states.set(&format!("light.l{i}"), if i % 3 == 0 { "on" } else { "off" }, Default::default(), false, Context::new());
        }
        let v = Map::new();
        let ok = |t: &str| render_untrusted(&h, t.to_owned(), v.clone(), None);
        assert_eq!(ok("{{ states.light | selectattr('state', 'eq', 'on') | list | length }}").await.unwrap(), "100");
        assert_eq!(
            ok("{% set ns = namespace(out='') %}{% for s in states.light %}{% set ns.out = ns.out ~ s.entity_id ~ ',' %}{% endfor %}{{ ns.out | length }}")
                .await
                .unwrap(),
            "3190"
        );
        assert_eq!(ok("{{ range(1000) | map('string') | join(',') | length }}").await.unwrap(), "3889");
        assert_eq!(ok("{{ ((range(10) | list) * 3) | length }}").await.unwrap(), "30");
        assert_eq!(ok("{{ [1, 2] + [3] }}|{{ 'a' ~ 1 }}|{{ 'ab' * 3 }}|{{ 2 * 3 }}|{{ 1.5 + 2 }}|{{ 7 // 2 }}").await.unwrap(), "[1, 2, 3]|a1|ababab|6|3.5|3");
        assert_eq!(ok("{% macro f(n) %}{% if n > 0 %}{{ n }}{{ f(n - 1) }}{% endif %}{% endmacro %}{{ f(10) }}").await.unwrap(), "10987654321");
        assert_eq!(ok("{{ {'a': [1, {'b': 2}]} | tojson }}").await.unwrap(), r#"{"a":[1,{"b":2}]}"#);
        assert_eq!(ok("{% set x %}{% for i in range(3) %}-{{ i }}{% endfor %}{% endset %}{{ x }}").await.unwrap(), "-0-1-2");
        assert_eq!(ok("{{ ('x' * 1000) | length }}").await.unwrap(), "1000");
        assert_eq!(ok("{{ '%5s|%.2f' | format('a', 1.234) }}").await.unwrap(), "    a|1.23");
        // Views of views are flattened when stored, so long chains neither nest nor fail.
        assert_eq!(ok("{% set ns = namespace(l=[1, 2]) %}{% for i in range(20000) %}{% set ns.l = ns.l | reverse %}{% set ns.l = ns.l * 1 %}{% endfor %}{{ ns.l | list }}").await.unwrap(), "[1, 2]");
        // Names starting with `alfred:` are reserved for the limit hooks.
        let mut vars = Map::new();
        vars.insert("alfred:mul".into(), json!(1));
        assert_eq!(render_untrusted(&h, "{{ 2 * 3 }}".into(), vars, None).await.unwrap(), "6");
    }

    #[tokio::test]
    async fn errors_carry_their_position() {
        let (h, _d) = hub();
        let e = render(&h, "ok\n{{ 1 + }}", &Map::new()).unwrap_err();
        let te = e.downcast_ref::<TemplateError>().expect("typed error");
        assert_eq!(te.line, Some(2));
        let (s, end) = te.range.expect("range");
        assert!(s >= 3 && end >= s, "{s}..{end}");
        assert!(e.to_string().starts_with("template syntax:"), "{e}");
        let e = render(&h, "{{ 'x' | float }}", &Map::new()).unwrap_err();
        assert_eq!(e.downcast_ref::<TemplateError>().and_then(|t| t.line), Some(1));
    }

    #[test]
    fn finds_referenced_entities() {
        let r = referenced_entities("{{ states('sensor.a') | float > states.sensor.b.state | float and is_state('light.c','on') }}");
        assert_eq!(r, vec!["light.c", "sensor.a", "sensor.b"]);
    }
}
