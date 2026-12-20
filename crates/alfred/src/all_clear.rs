//! "All clear": is the house in order when everyone left or went to sleep? (docs/all-clear.md)
//!
//! - [`look`]: what is not in order now (open doors, unlocked locks, lights on, …), from the states.
//! - [`Track`]: when to look by itself: once per departure and per night, after 5 minutes.
//! - Something found → one notice: inbox, phones (with fix buttons), notification targets. Nothing
//!   found → silence. People only get what they may see; buttons only for what they may control.
//! - A fix locks, closes or turns off, never the opposite. It runs as the person who asked, through
//!   the normal service path, and is then checked in the states: what did not take effect is said.
//!
//! Services: `house.check`, `house.fix`, admin-only `house.check_settings`.
//! kv: `house/all_clear/settings`, `…/track`, `…/last` (what the last notice was about).

mod look;
mod track;

pub use look::{look, settled, Finding, Kind, HEAVY_W};
pub use track::{house, House, Track};

use crate::auth::{Actor, Auth, Principal};
use crate::brief::text::{self, list, Text};
use crate::core::notifications::{Audience, NewNotification};
use crate::core::{split_entity_id, Access, Context, Event, Hub, ServiceCall, Target};
use crate::mobile::Mobile;
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

const K_SETTINGS: &str = "house/all_clear/settings";
const K_TRACK: &str = "house/all_clear/track";
const K_LAST: &str = "house/all_clear/last";
const TICK_S: u64 = 20;
/// How long a fix may take to show (a garage door needs its time).
const VERIFY: std::time::Duration = std::time::Duration::from_secs(20);
/// A notice's buttons work this long.
const BUTTONS_H: i64 = 12;
/// `all_clear:<notice id>:<kind>`
const ACTION: &str = "all_clear:";
const TAG: &str = "all_clear";
const LINK: &str = "#/?check=1";
/// Most buttons a phone notification takes.
const MAX_BUTTONS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Away,
    Sleeping,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Look by itself when everyone left.
    pub away: bool,
    /// … and when the house went to sleep.
    pub sleeping: bool,
    /// Entities left out.
    pub exclude: Vec<String>,
    /// Kinds put right without asking (only by the check that runs by itself).
    pub auto_fix: Vec<Kind>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { away: true, sleeping: true, exclude: vec![], auto_fix: vec![] }
    }
}

/// What the last notice was about: its buttons fix these entities, nothing found later.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Last {
    id: String,
    at: DateTime<Utc>,
    mode: Mode,
    entities: Vec<String>,
}

/// A fix that did not take effect.
#[derive(Debug, Clone, Serialize)]
pub struct Failed {
    #[serde(flatten)]
    pub finding: Finding,
    /// `not_allowed`, `error` (the device refused the command) or `no_effect`.
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub fixed: Vec<Finding>,
    pub failed: Vec<Failed>,
}

pub struct AllClear {
    hub: Arc<Hub>,
    auth: Arc<Auth>,
    track: Mutex<Track>,
}

pub fn settings(hub: &Hub) -> Settings {
    hub.storage.get(K_SETTINGS).ok().flatten().unwrap_or_default()
}

/// Change the given fields.
fn set_settings(hub: &Hub, d: &Map<String, Value>) -> Result<Settings> {
    let mut s = settings(hub);
    for (k, field) in [("away", &mut s.away), ("sleeping", &mut s.sleeping)] {
        if let Some(v) = d.get(k) {
            *field = v.as_bool().ok_or_else(|| anyhow!("{k} must be true or false"))?;
        }
    }
    if let Some(v) = d.get("exclude") {
        let mut ids = crate::core::value_to_list(v);
        if let Some(bad) = ids.iter().find(|e| split_entity_id(e).is_none()) {
            bail!("'{bad}' is not an entity id");
        }
        ids.sort();
        ids.dedup();
        s.exclude = ids;
    }
    if let Some(v) = d.get("auto_fix") {
        s.auto_fix = kinds(v)?;
    }
    hub.storage.set(K_SETTINGS, &s)?;
    Ok(s)
}

fn kinds(v: &Value) -> Result<Vec<Kind>> {
    let mut out = crate::core::value_to_list(v)
        .iter()
        .map(|k| Kind::fixable(k).ok_or_else(|| anyhow!("'{k}' has no fix (one of: {})", Kind::FIXABLE.map(Kind::as_str).join(", "))))
        .collect::<Result<Vec<_>>>()?;
    out.sort();
    out.dedup();
    Ok(out)
}

fn split(fix: &'static str) -> (&'static str, &'static str) {
    fix.split_once('.').unwrap_or((fix, ""))
}

fn may_fix(hub: &Hub, who: Option<&Principal>, f: &Finding) -> bool {
    f.fix.is_some_and(|x| who.is_none_or(|p| p.can_control(hub, &f.entity_id, split(x).1)))
}

/// Run the fixes as `actor` (`None`: the hub) and wait up to `wait` until the states show them.
async fn run_fixes(hub: &Arc<Hub>, actor: Option<&Arc<Actor>>, ctx: &Context, findings: Vec<Finding>, wait: std::time::Duration) -> Outcome {
    let deadline = tokio::time::Instant::now() + wait;
    // One call per entity: a refused or broken one does not stop the others.
    let calls = findings.into_iter().filter_map(|f| f.fix.map(|x| (f, split(x)))).map(|(f, (domain, service))| async move {
        let call = hub.call_service_by(actor, domain, service, Target::entities([f.entity_id.clone()]), Map::new(), ctx.child());
        // A device slower to answer than this is judged by its state, like the others.
        let err = match tokio::time::timeout_at(deadline, call).await {
            Ok(Err(e)) => Some(e),
            _ => None,
        };
        (f, err)
    });
    let mut out = Outcome::default();
    let mut open = vec![];
    for (f, err) in futures::future::join_all(calls).await {
        match err {
            Some(e) if crate::auth::actor::deny_of(&e).is_some() => out.failed.push(Failed { finding: f, reason: "not_allowed", error: None }),
            Some(e) => out.failed.push(Failed { finding: f, reason: "error", error: Some(format!("{e:#}")) }),
            None => open.push(f),
        }
    }
    loop {
        let (done, still): (Vec<_>, Vec<_>) = open.into_iter().partition(|f| settled(hub, f));
        out.fixed.extend(done);
        open = still;
        if open.is_empty() || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    out.failed.extend(open.into_iter().map(|finding| Failed { finding, reason: "no_effect", error: None }));
    out
}

// ------------------------------------------------------------------ words

fn names<'a>(it: impl Iterator<Item = &'a Finding>) -> Text {
    list(&it.map(|f| f.name.clone()).collect::<Vec<_>>())
}

/// What is wrong, one sentence per kind ("Not locked: Front door.").
fn sentences(findings: &[Finding]) -> Vec<Text> {
    const GROUPS: &[(&str, &[Kind])] = &[
        ("allclear.found.lock", &[Kind::Lock]),
        ("allclear.found.open", &[Kind::Cover, Kind::Opening]),
        ("allclear.found.plug", &[Kind::Plug]),
        ("allclear.found.light", &[Kind::Light]),
        ("allclear.found.media", &[Kind::Media]),
        ("allclear.found.alarm", &[Kind::Alarm]),
        ("allclear.found.unavailable", &[Kind::Unavailable]),
    ];
    GROUPS
        .iter()
        .filter(|(_, kinds)| findings.iter().any(|f| kinds.contains(&f.kind)))
        .map(|(key, kinds)| Text::new(key).t("names", names(findings.iter().filter(|f| kinds.contains(&f.kind)))))
        .collect()
}

/// "Lock Front door", "Turn off 4 lights".
fn button(kind: Kind, of: &[&Finding]) -> Text {
    let key = match kind {
        Kind::Lock => "allclear.fix.lock",
        Kind::Cover => "allclear.fix.cover",
        Kind::Light => "allclear.fix.light",
        Kind::Media => "allclear.fix.media",
        _ => "allclear.fix.plug",
    };
    Text::new(key).p("n", of.len()).p("name", of.first().map(|f| f.name.clone()).unwrap_or_default())
}

fn joined_en(parts: &[Text]) -> String {
    parts.iter().map(Text::en).collect::<Vec<_>>().join(" ")
}

fn joined_json(parts: &[Text]) -> Value {
    json!({ "parts": parts.iter().map(Text::json).collect::<Vec<_>>(), "sep": " " })
}

/// One message for one reader.
struct Notice {
    title: Text,
    parts: Vec<Text>,
    buttons: Vec<(Kind, Text)>,
}

/// What to tell `who`. `left`: still wrong, the failed ones included. `None`: nothing they may see.
fn notice(hub: &Hub, who: &Principal, mode: Mode, left: &[Finding], did: &Outcome) -> Option<Notice> {
    let sees = |f: &&Finding| who.can_view(&f.entity_id);
    let left: Vec<Finding> = left.iter().filter(sees).cloned().collect();
    let fixed: Vec<&Finding> = did.fixed.iter().filter(sees).collect();
    let failed: Vec<&Finding> = did.failed.iter().map(|x| &x.finding).filter(sees).collect();
    if left.is_empty() && fixed.is_empty() && failed.is_empty() {
        return None;
    }
    let mut parts = vec![];
    if !failed.is_empty() {
        parts.push(Text::new("allclear.failed").t("names", names(failed.iter().copied())));
    }
    let rest: Vec<Finding> = left.iter().filter(|f| !failed.iter().any(|x| x.entity_id == f.entity_id)).cloned().collect();
    parts.extend(sentences(&rest));
    if !fixed.is_empty() {
        parts.push(Text::new("allclear.fixed").t("names", names(fixed.iter().copied())));
    }
    let n = rest.len() + failed.len();
    let title = match (n, mode) {
        (0, _) => Text::new("allclear.title.done"),
        (_, Mode::Away) => Text::new("allclear.title.away").p("n", n),
        (_, Mode::Sleeping) => Text::new("allclear.title.sleeping").p("n", n),
    };
    let mut buttons = vec![];
    for k in Kind::FIXABLE {
        let of: Vec<&Finding> = left.iter().filter(|f| f.kind == k && may_fix(hub, Some(who), f)).collect();
        if !of.is_empty() && buttons.len() < MAX_BUTTONS {
            buttons.push((k, button(k, &of)));
        }
    }
    Some(Notice { title, parts, buttons })
}

/// For the notification targets: outside services, some readable by anyone who knows the topic.
/// They learn that there is something to check, not that the house is empty or which door is open.
fn outside(left: &[Finding]) -> Option<crate::integrations::notify::Message> {
    (!left.is_empty()).then(|| crate::integrations::notify::Message {
        title: Some(Text::new("allclear.outside.title").en()),
        message: Text::new("allclear.outside.message").p("n", left.len()).en(),
        data: Map::new(),
    })
}

impl Notice {
    fn key(&self) -> String {
        json!([self.title.json(), joined_json(&self.parts)]).to_string()
    }

    /// `notify.mobile_*` data; a new notice replaces the last one on the phone.
    fn push_data(&self, id: &str) -> Map<String, Value> {
        let actions: Vec<Value> = self.buttons.iter().map(|(k, t)| json!({ "id": format!("{ACTION}{id}:{}", k.as_str()), "title": t.en() })).collect();
        let v = json!({ "title": self.title.en(), "message": joined_en(&self.parts), "data": { "url": LINK, "tag": TAG, "actions": actions } });
        v.as_object().cloned().unwrap_or_default()
    }
}

// ------------------------------------------------------------------ the check that runs by itself

/// May be told that the house is empty or asleep (what the assistant asks too).
fn knows_house(p: &Principal) -> bool {
    p.can_view("sensor.learned_house_state")
}

impl AllClear {
    pub fn start(hub: Arc<Hub>, auth: Arc<Auth>) -> Arc<Self> {
        let me = Self::new(hub, auth);
        let mut rx = me.hub.bus.subscribe();
        let weak: Weak<Self> = Arc::downgrade(&me);
        tokio::spawn(async move {
            while let Some(ev) = crate::core::bus::recv(&mut rx).await {
                if ev.event_type != crate::mobile::EVENT_ACTION {
                    continue;
                }
                let Some(a) = weak.upgrade() else { break };
                tokio::spawn(async move { a.on_button(&ev).await });
            }
        });
        let weak: Weak<Self> = Arc::downgrade(&me);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(TICK_S));
            loop {
                tick.tick().await;
                let Some(a) = weak.upgrade() else { break };
                a.tick(Utc::now()).await;
            }
        });
        me
    }

    /// The services and state, without the timer.
    fn new(hub: Arc<Hub>, auth: Arc<Auth>) -> Arc<Self> {
        let mut track: Track = hub.storage.get(K_TRACK).ok().flatten().unwrap_or_default();
        track.resume(Utc::now());
        let me = Arc::new(Self { hub, auth, track: Mutex::new(track) });
        me.register_services();
        me
    }

    /// Change the track and keep it, when it changed.
    fn with_track<R>(&self, f: impl FnOnce(&mut Track) -> R) -> R {
        let mut t = self.track.lock();
        let before = t.clone();
        let r = f(&mut t);
        if *t != before {
            if let Err(e) = self.hub.storage.set(K_TRACK, &*t) {
                tracing::warn!("all clear: saving state: {e:#}");
            }
        }
        r
    }

    async fn tick(&self, now: DateTime<Utc>) {
        // Counted as done (and kept) before anything is sent: a crash does not send twice.
        let Some(mode) = self.with_track(|t| t.step(house(&self.hub), now)) else { return };
        let s = settings(&self.hub);
        if match mode {
            Mode::Away => s.away,
            Mode::Sleeping => s.sleeping,
        } {
            self.run(mode, &s).await;
        }
    }

    /// Look, put right what the admin picked for it, tell people about the rest.
    pub(crate) async fn run(&self, mode: Mode, s: &Settings) {
        // Earlier notices are out of date, also when there is nothing to say now.
        for n in self.hub.notifications.list().into_iter().filter(|n| n.notification_id.starts_with(ACTION)) {
            self.hub.notifications.dismiss(&n.notification_id);
        }
        let found = look(&self.hub, mode, &s.exclude);
        let auto: Vec<Finding> = found.iter().filter(|f| f.fix.is_some() && s.auto_fix.contains(&f.kind)).cloned().collect();
        let (left, did) = if auto.is_empty() {
            (found, Outcome::default())
        } else {
            let did = self.fix(None, &Context::new(), auto).await;
            (look(&self.hub, mode, &s.exclude), did)
        };
        if left.is_empty() && did.fixed.is_empty() && did.failed.is_empty() {
            return;
        }
        let last =
            Last { id: ulid::Ulid::new().to_string().to_lowercase(), at: Utc::now(), mode, entities: left.iter().map(|f| f.entity_id.clone()).collect() };
        if let Err(e) = self.hub.storage.set(K_LAST, &last) {
            tracing::warn!("all clear: saving notice: {e:#}");
        }
        self.tell(&last, &left, &did).await;
    }

    async fn fix(&self, actor: Option<&Arc<Actor>>, ctx: &Context, findings: Vec<Finding>) -> Outcome {
        if findings.is_empty() {
            return Outcome::default();
        }
        let stamp = || self.with_track(|t| t.fixed_at = Some(Utc::now()));
        stamp();
        let out = run_fixes(&self.hub, actor, ctx, findings, VERIFY).await;
        stamp();
        out
    }

    /// One notice per person: the inbox, and their phones with buttons; and a
    /// count without details for the notification targets (ntfy, Telegram, …).
    async fn tell(&self, last: &Last, left: &[Finding], did: &Outcome) {
        let readers: BTreeMap<String, Principal> = self
            .auth
            .users()
            .into_iter()
            .filter(|u| !u.expired())
            .map(|u| (u.id.clone(), self.auth.principal(&u, &self.hub)))
            .filter(|(_, p)| knows_house(p))
            .collect();
        // Inbox: people who see the same share one notice.
        let mut inbox: BTreeMap<String, (Notice, Vec<String>)> = BTreeMap::new();
        for (id, p) in &readers {
            if let Some(n) = notice(&self.hub, p, last.mode, left, did) {
                inbox.entry(n.key()).or_insert_with(|| (n, vec![])).1.push(id.clone());
            }
        }
        for (i, (n, users)) in inbox.into_values().enumerate() {
            // Straight to the store: the bus event of `notify_with` would show everyone everything.
            self.hub.notifications.create(NewNotification {
                id: Some(format!("{ACTION}{i}")),
                title: n.title.en(),
                message: joined_en(&n.parts),
                source: "hub".into(),
                link: Some(LINK.into()),
                audience: Audience::Users(users),
                i18n: text::fields(&[("title", &n.title)]).map(|mut v| {
                    v["message"] = joined_json(&n.parts);
                    v
                }),
            });
        }
        let phones = Mobile::of(&self.hub).devices().into_iter().filter(|d| d.push_token.is_some()).filter_map(|d| {
            let n = notice(&self.hub, readers.get(&d.user_id)?, last.mode, left, did)?;
            Some((d.notify_service(), n.push_data(&last.id)))
        });
        let pushes = futures::future::join_all(phones.map(|(svc, data)| self.push(svc, data)));
        let targets = async {
            if let Some(m) = outside(left) {
                crate::integrations::notify::send_everywhere(&m).await;
            }
        };
        tokio::join!(pushes, targets);
    }

    async fn push(&self, service: String, data: Map<String, Value>) {
        if let Err(e) = self.hub.call_service("notify", &service, Target::default(), data, Context::new()).await {
            tracing::warn!("all clear: notify.{service}: {e:#}");
        }
    }

    /// A button of a notice was tapped: fix as the phone's user, then tell that phone how it went.
    async fn on_button(&self, ev: &Event) {
        let s = |k: &str| ev.data.get(k).and_then(Value::as_str);
        let Some((id, kind)) = s("action").and_then(|a| a.strip_prefix(ACTION)).and_then(|a| a.split_once(':')) else { return };
        // Only a phone's own answer carries its user; an event fired by hand does not.
        let (Some(actor), Some(kind)) = (ev.actor.clone(), Kind::fixable(kind)) else { return };
        let Some(phone) = s("device_id").and_then(|d| Mobile::of(&self.hub).device(d)) else { return };
        let last = self.hub.storage.get::<Last>(K_LAST).ok().flatten().filter(|l| l.id == id && Utc::now() - l.at <= Duration::hours(BUTTONS_H));
        let Some(last) = last else {
            let n = Notice { title: Text::new("allclear.stale.title"), parts: vec![Text::new("allclear.stale.message")], buttons: vec![] };
            return self.push(phone.notify_service(), n.push_data(id)).await;
        };
        let exclude = settings(&self.hub).exclude;
        let mine = |f: &Finding| last.entities.contains(&f.entity_id) && actor.who.can_view(&f.entity_id);
        // Only what the button said and is still wrong; someone may be home again with new lights on.
        let todo: Vec<Finding> = look(&self.hub, last.mode, &exclude).into_iter().filter(|f| f.kind == kind && mine(f)).collect();
        let did = self.fix(Some(&actor), &ev.context, todo).await;
        let left: Vec<Finding> = look(&self.hub, last.mode, &exclude).into_iter().filter(mine).collect();
        let n = notice(&self.hub, &actor.who, last.mode, &left, &did).unwrap_or_else(|| Notice {
            title: Text::new("allclear.title.done"),
            parts: vec![Text::new("allclear.nothing")],
            buttons: vec![],
        });
        self.push(phone.notify_service(), n.push_data(&last.id)).await;
    }

    // -------------------------------------------------------------- services

    /// What `call` looks at: `mode` as asked, else as the house is. Someone who may not know
    /// whether the house is empty gets the everyday check.
    fn mode_for(&self, call: &ServiceCall) -> Result<Mode> {
        Ok(match call.get_str("mode") {
            Some("away") => Mode::Away,
            Some("sleeping") => Mode::Sleeping,
            Some(m) => bail!("mode must be away or sleeping, not '{m}'"),
            None => match house(&self.hub) {
                Some(House::Quiet(m)) if call.actor.as_ref().is_none_or(|a| knows_house(&a.who)) => m,
                _ => Mode::Sleeping,
            },
        })
    }

    /// Findings the caller may see; `fix` only where they may use it.
    fn seen_by(&self, call: &ServiceCall, mode: Mode) -> Vec<Finding> {
        let who = call.actor.as_ref().map(|a| &a.who);
        let mut v = look(&self.hub, mode, &settings(&self.hub).exclude);
        v.retain(|f| who.is_none_or(|p| p.can_view(&f.entity_id)));
        for f in &mut v {
            if !may_fix(&self.hub, who, f) {
                f.fix = None;
            }
        }
        v
    }

    fn check(&self, call: &ServiceCall) -> Result<Value> {
        let mode = self.mode_for(call)?;
        let found = self.seen_by(call, mode);
        let parts = if found.is_empty() { vec![Text::new("allclear.nothing")] } else { sentences(&found) };
        let mut v =
            json!({ "mode": mode, "all_clear": found.is_empty(), "text": joined_en(&parts), "i18n": { "text": joined_json(&parts) }, "findings": found });
        if call.actor.as_ref().is_none_or(|a| a.who.is_admin()) {
            v["settings"] = json!(settings(&self.hub));
        }
        Ok(v)
    }

    async fn fix_call(&self, call: &ServiceCall) -> Result<Value> {
        let mode = self.mode_for(call)?;
        let ids = call.data.get("entities").map(crate::core::value_to_list);
        let kinds = call.data.get("kinds").map(kinds).transpose()?;
        let todo: Vec<Finding> = self
            .seen_by(call, mode)
            .into_iter()
            .filter(|f| f.fix.is_some())
            .filter(|f| ids.as_ref().is_none_or(|v| v.contains(&f.entity_id)) && kinds.as_ref().is_none_or(|v| v.contains(&f.kind)))
            .collect();
        // Named but not fixable: in order already, or not for this caller. Which one is not said.
        let skipped: Vec<String> = ids.unwrap_or_default().into_iter().filter(|e| !todo.iter().any(|f| f.entity_id == *e)).collect();
        let did = self.fix(call.actor.as_ref(), &call.context, todo).await;
        let left = self.seen_by(call, mode);
        Ok(json!({ "ok": did.failed.is_empty(), "fixed": did.fixed, "failed": did.failed, "skipped": skipped, "left": left }))
    }

    fn register_services(self: &Arc<Self>) {
        let mode = json!({ "description": "look as if everyone were away (also media playing and the alarm) or asleep; omit = as the house is now", "selector": { "select": { "options": ["away", "sleeping"] } } });
        let w = Arc::downgrade(self);
        let me = move || w.upgrade().ok_or_else(|| anyhow!("all clear gone"));
        let m = me.clone();
        self.hub.register_service_access(
            Access::Control,
            "house",
            "check",
            "Is everything OK?",
            "Is the house in order (before leaving, at bedtime, or any time)? Looks at open doors / windows / garage / gates, unlocked locks, plugs drawing a lot, lights on, and with mode away also media playing and a disarmed alarm. Response: {mode, all_clear, text, findings:[{kind (lock|cover|opening|plug|light|media|alarm|unavailable = cannot tell), entity_id, name, area, state, watts, fix (service house.fix would call; absent = nothing the caller can do from here)}], settings (admins)}. Never say all is well while something is unavailable. Fix with house.fix.",
            json!({ "mode": mode.clone() }),
            Arc::new(move |_hub, call| {
                let m = m.clone();
                Box::pin(async move { m()?.check(&call) })
            }),
        );
        let m = me.clone();
        self.hub.register_service_access(
            Access::Control,
            "house",
            "fix",
            "Put the house in order",
            "Fix what house.check found: lock locks, close garage / gate / door covers, turn off lights, media and plugs (never unlocks, opens or disarms). Without entities or kinds: everything the caller may control. Then waits up to 20 s and checks again. Response: {ok, fixed:[finding], failed:[finding + {reason: not_allowed|error|no_effect, error}], skipped:[entity ids with nothing to fix], left:[findings still open]}. Tell the user what failed; do not assume success.",
            json!({
                "entities": { "description": "entity ids from house.check (omit = all)", "example": ["lock.front_door"], "selector": { "object": {} } },
                "kinds": { "description": "only these kinds: lock, cover, plug, light, media", "example": ["light"], "selector": { "object": {} } },
                "mode": mode,
            }),
            Arc::new(move |_hub, call| {
                let m = m.clone();
                Box::pin(async move { m()?.fix_call(&call).await })
            }),
        );
        self.hub.register_service(
            "house",
            "check_settings",
            "Set up the house check",
            "The check that runs by itself 5 minutes after everyone left or the house went to sleep, and sends one notification when something is not in order. Only the fields given change; without fields: the current settings. Response: {away, sleeping, exclude, auto_fix}. Admin only; let locks or covers be fixed by themselves only when the user asked for exactly that.",
            json!({
                "away": { "description": "check when everyone left", "selector": { "boolean": {} } },
                "sleeping": { "description": "check when the house went to sleep", "selector": { "boolean": {} } },
                "exclude": { "description": "entity ids to leave out (replaces the list)", "example": ["light.porch"], "selector": { "object": {} } },
                "auto_fix": { "description": "kinds fixed without asking (replaces the list): lock, cover, plug, light, media", "example": ["light"], "selector": { "object": {} } },
            }),
            crate::service_fn!(|hub, call| Ok(json!(set_settings(&hub, &call.data)?))),
        );
    }
}

#[cfg(test)]
mod tests;
