//! HA-compatible `calendar` entities.
//!
//! - State `on` while an event is in progress, attributes `message`, `all_day`,
//!   `start_time`, `end_time` (local `YYYY-MM-DD HH:MM:SS`), `location`,
//!   `description` of the current or next event.
//! - Services `calendar.get_events` (`start_date_time`, `end_date_time` or
//!   `duration`; response `{"calendar.x": {"events": [...]}}`) and
//!   `calendar.create_event` (`summary`, `start_date_time`/`end_date_time`,
//!   `start_date`/`end_date` or `in: {days|weeks}`, `description`, `location`,
//!   `rrule`); Alfred adds `update_event` / `delete_event` (by `uid`).
//! - Sources: `local_calendar` (stored on the hub, writable) and `ics_calendar`
//!   (subscribed iCal URL, e.g. Google's secret address; read-only), `caldav`
//!   and `google_calendar` (OAuth2, two-way).
//!
//! - Extra attributes for the calendar view: `writable` (create / update /
//!   delete supported) and `color` (`#rrggbb`, from the entry's `color` option;
//!   absent = the UI picks one).
//! - `get_events` takes many entities in one call (each answers under its own
//!   id); `GET /api/calendars` (`api::calendar`) lists the calendars a user can
//!   see with their events in a window, failures per calendar.
//!
//! Automations use the `calendar` trigger (`event: start|end`, `offset`), see
//! `automation::engine::calendar_listener`.

pub mod caldav;
pub mod feed;
pub mod google;
pub mod ics;
pub mod local;

use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall};
use crate::integrations::SetupCtx;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tokio::sync::Notify;

/// Start or end of an event: a whole day (local) or an instant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    Date(NaiveDate),
    Time(DateTime<Utc>),
}

impl When {
    /// The instant (local midnight for dates).
    pub fn utc(&self, tz: Tz) -> DateTime<Utc> {
        match self {
            When::Date(d) => ics::local_to_utc(tz, d.and_hms_opt(0, 0, 0).unwrap_or_default()),
            When::Time(t) => *t,
        }
    }
    /// HA wire format: `YYYY-MM-DD` or a local RFC 3339 date-time.
    pub fn wire(&self, tz: Tz) -> String {
        match self {
            When::Date(d) => d.format("%Y-%m-%d").to_string(),
            When::Time(t) => t.with_timezone(&tz).to_rfc3339(),
        }
    }
    /// State attribute format: local `YYYY-MM-DD HH:MM:SS`.
    fn attr(&self, tz: Tz) -> String {
        self.utc(tz).with_timezone(&tz).format("%Y-%m-%d %H:%M:%S").to_string()
    }
}

impl std::fmt::Display for When {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            When::Date(d) => write!(f, "{}", d.format("%Y-%m-%d")),
            When::Time(t) => write!(f, "{}", t.to_rfc3339()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalEvent {
    pub uid: String,
    pub summary: String,
    pub start: When,
    pub end: When,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// RFC 5545 RRULE value (`FREQ=WEEKLY;BYDAY=TU`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rrule: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exdates: Vec<When>,
}

/// One instance of an event (recurrences expanded).
#[derive(Debug, Clone)]
pub struct Instance {
    pub event: CalEvent,
    pub start: When,
    pub end: When,
}

impl Instance {
    pub fn all_day(&self) -> bool {
        matches!(self.start, When::Date(_))
    }
    pub fn to_json(&self, tz: Tz) -> Value {
        let mut v = json!({ "start": self.start.wire(tz), "end": self.end.wire(tz), "summary": self.event.summary, "uid": self.event.uid });
        if let Some(d) = &self.event.description {
            v["description"] = json!(d);
        }
        if let Some(l) = &self.event.location {
            v["location"] = json!(l);
        }
        if let Some(r) = &self.event.rrule {
            v["rrule"] = json!(r);
        }
        v
    }
}

/// Where a calendar's events come from.
#[async_trait]
pub trait Source: Send + Sync {
    /// All events (recurring ones once, with their rule).
    async fn list(&self) -> Result<Vec<CalEvent>>;
    fn writable(&self) -> bool {
        false
    }
    /// Create or replace (by uid).
    async fn put(&self, _ev: CalEvent) -> Result<()> {
        bail!("this calendar is read-only")
    }
    /// Delete by uid; false when unknown.
    async fn remove(&self, _uid: &str) -> Result<bool> {
        bail!("this calendar is read-only")
    }
    /// A uid for a new event (Google needs its own id alphabet).
    fn new_uid(&self) -> String {
        format!("{}@alfred", ulid::Ulid::new().to_string().to_lowercase())
    }
}

/// Instances overlapping [from, to), sorted by start.
pub fn instances(events: &[CalEvent], from: DateTime<Utc>, to: DateTime<Utc>, tz: Tz) -> Vec<Instance> {
    let mut v: Vec<Instance> = events
        .iter()
        .flat_map(|e| ics::expand(e, from, to, tz, 1000).into_iter().map(move |(s, en)| Instance { event: e.clone(), start: s, end: en }))
        .collect();
    v.sort_by_key(|i| (i.start.utc(tz), i.end.utc(tz)));
    v
}

/// Parse a service date-time: RFC 3339, or local `YYYY-MM-DD[ T]HH:MM[:SS]`.
pub fn parse_datetime(v: &Value, tz: Tz) -> Result<DateTime<Utc>> {
    let s = v.as_str().ok_or_else(|| anyhow!("expected a date and time"))?.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Ok(t.with_timezone(&Utc));
    }
    for f in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(s, f) {
            return Ok(ics::local_to_utc(tz, n));
        }
    }
    bail!("invalid date and time '{s}'")
}

fn parse_date(v: &Value) -> Result<NaiveDate> {
    let s = v.as_str().ok_or_else(|| anyhow!("expected a date"))?;
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").map_err(|_| anyhow!("invalid date '{s}' (YYYY-MM-DD)"))
}

/// Furthest `in: {days, weeks}` offset accepted by `create_event` / `update_event` (about 100 years).
pub const MAX_IN_DAYS: i64 = 36_600;

/// (start, end) of `create_event` / `update_event` data; None when the data has no time fields.
fn event_times(d: &Map<String, Value>, tz: Tz, today: NaiveDate) -> Result<Option<(When, When)>> {
    if let Some(s) = d.get("start_date_time") {
        let s = parse_datetime(s, tz)?;
        let e = match d.get("end_date_time") {
            Some(e) => parse_datetime(e, tz)?,
            None => s.checked_add_signed(Duration::hours(1)).ok_or_else(|| anyhow!("start_date_time out of range"))?,
        };
        if e <= s {
            bail!("end_date_time must be after start_date_time");
        }
        return Ok(Some((When::Time(s), When::Time(e))));
    }
    if let Some(s) = d.get("start_date") {
        let s = parse_date(s)?;
        let e = match d.get("end_date") {
            Some(e) => parse_date(e)?,
            None => ics::add_days(s, 1).ok_or_else(|| anyhow!("start_date out of range"))?,
        };
        if e <= s {
            bail!("end_date must be after start_date (end is exclusive)");
        }
        return Ok(Some((When::Date(s), When::Date(e))));
    }
    if let Some(i) = d.get("in").and_then(Value::as_object) {
        let num = |k: &str| i.get(k).and_then(Value::as_i64).unwrap_or(0);
        let days = num("weeks").checked_mul(7).and_then(|w| w.checked_add(num("days"))).filter(|d| *d <= MAX_IN_DAYS);
        let Some(days) = days else { bail!("in is too far ahead (at most {MAX_IN_DAYS} days)") };
        if days <= 0 {
            bail!("in needs days or weeks");
        }
        let s = ics::add_days(today, days).ok_or_else(|| anyhow!("in is too far ahead"))?;
        let e = ics::add_days(s, 1).ok_or_else(|| anyhow!("in is too far ahead"))?;
        return Ok(Some((When::Date(s), When::Date(e))));
    }
    Ok(None)
}

fn text(d: &Map<String, Value>, k: &str) -> Option<Option<String>> {
    d.get(k).map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
}

/// `#rgb` / `#rrggbb` (with or without `#`) → lowercase `#rrggbb`.
pub fn hex_color(s: &str) -> Option<String> {
    let h = s.trim().trim_start_matches('#');
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match h.len() {
        6 => Some(format!("#{}", h.to_ascii_lowercase())),
        3 => Some(format!("#{}", h.chars().flat_map(|c| [c, c]).collect::<String>().to_ascii_lowercase())),
        _ => None,
    }
}

/// A calendar entity backed by a [`Source`].
pub struct Calendar {
    hub: Arc<Hub>,
    pub id: String,
    owner: String,
    base: Attributes,
    source: Arc<dyn Source>,
    wake: Notify,
}

/// Register a calendar entity for an entry and start its state updates.
pub fn register(ctx: &mut SetupCtx, name: &str, icon: Option<String>, source: Arc<dyn Source>) -> Arc<Calendar> {
    let id = ctx.add_entity("calendar", "calendar", name, None, None, None);
    let mut base = crate::integrations::helpers_ext::base_attrs(name, icon);
    base.insert("supported_features".into(), json!(if source.writable() { 7 } else { 0 })); // CREATE | DELETE | UPDATE
    base.insert("writable".into(), json!(source.writable()));
    if let Some(c) = ctx.opt_str("color").and_then(|c| hex_color(&c)) {
        base.insert("color".into(), json!(c));
    }
    // One owner per entity: a call naming several calendars reaches each one
    // (owners with the same name are grouped into one call by the hub).
    let owner = format!("{}:{}:{id}", ctx.entry.domain, ctx.entry.entry_id);
    let cal = Arc::new(Calendar { hub: ctx.hub.clone(), id: id.clone(), owner, base, source, wake: Notify::new() });
    ctx.hub.services.set_owner(&id, cal.clone());
    let c = cal.clone();
    ctx.spawn(async move { c.run().await });
    cal
}

impl Calendar {
    fn tz(&self) -> Tz {
        self.hub.core_config().tz()
    }

    /// Recompute the state now (after a write or a feed refresh).
    pub fn refresh(&self) {
        self.wake.notify_one();
    }

    async fn run(self: Arc<Self>) {
        loop {
            let next = self.publish().await;
            let sleep = (next - Utc::now()).to_std().unwrap_or_default().min(std::time::Duration::from_secs(900));
            tokio::select! {
                _ = tokio::time::sleep(sleep + std::time::Duration::from_millis(50)) => {}
                _ = self.wake.notified() => {}
            }
        }
    }

    /// Publish the current/next event; returns when the state may change next.
    async fn publish(&self) -> DateTime<Utc> {
        let tz = self.tz();
        let now = Utc::now();
        let events = match self.source.list().await {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(entity = %self.id, "calendar: {e:#}");
                vec![]
            }
        };
        let list = instances(&events, now - Duration::days(1), now + Duration::days(30), tz);
        let active = list.iter().find(|i| i.start.utc(tz) <= now && i.end.utc(tz) > now);
        let upcoming = list.iter().find(|i| i.start.utc(tz) > now);
        let mut a = self.base.clone();
        let shown = active.or(upcoming);
        if let Some(i) = shown {
            a.insert("message".into(), json!(i.event.summary));
            a.insert("all_day".into(), json!(i.all_day()));
            a.insert("start_time".into(), json!(i.start.attr(tz)));
            a.insert("end_time".into(), json!(i.end.attr(tz)));
            a.insert("location".into(), json!(i.event.location.clone().unwrap_or_default()));
            a.insert("description".into(), json!(i.event.description.clone().unwrap_or_default()));
        }
        self.hub.set_state(&self.id, if active.is_some() { "on" } else { "off" }, a, Context::new());
        let mut next = now + Duration::minutes(15);
        for i in &list {
            for t in [i.start.utc(tz), i.end.utc(tz)] {
                if t > now && t < next {
                    next = t;
                }
            }
        }
        next
    }

    async fn find(&self, uid: &str) -> Result<CalEvent> {
        self.source.list().await?.into_iter().find(|e| e.uid == uid).ok_or_else(|| anyhow!("no event with uid {uid}"))
    }

    async fn apply(&self, call: &ServiceCall) -> Result<Value> {
        let d = &call.data;
        let tz = self.tz();
        let today = Utc::now().with_timezone(&tz).date_naive();
        match call.service.as_str() {
            "get_events" => {
                let start = d.get("start_date_time").map(|v| parse_datetime(v, tz)).transpose()?.unwrap_or_else(Utc::now);
                let end = match (d.get("end_date_time"), d.get("duration")) {
                    (Some(e), _) => parse_datetime(e, tz)?,
                    (None, Some(dur)) => {
                        start.checked_add_signed(crate::automation::model::signed_duration(dur)?).ok_or_else(|| anyhow!("duration out of range"))?
                    }
                    (None, None) => bail!("get_events needs end_date_time or duration"),
                };
                if end <= start {
                    bail!("the end must be after the start");
                }
                let events = self.source.list().await?;
                let list: Vec<Value> = instances(&events, start, end, tz).iter().map(|i| i.to_json(tz)).collect();
                Ok(json!({ self.id.clone(): { "events": list } }))
            }
            "create_event" => {
                if !self.source.writable() {
                    bail!("{} is read-only", self.id);
                }
                let summary = text(d, "summary").flatten().ok_or_else(|| anyhow!("summary is required"))?;
                let (start, end) = event_times(d, tz, today)?.ok_or_else(|| anyhow!("give start_date_time, start_date or in"))?;
                let rrule = text(d, "rrule").flatten();
                if let Some(r) = &rrule {
                    ics::parse_rrule(r, tz)?;
                }
                let uid = self.source.new_uid();
                let ev = CalEvent {
                    uid: uid.clone(),
                    summary,
                    start,
                    end,
                    description: text(d, "description").flatten(),
                    location: text(d, "location").flatten(),
                    rrule,
                    exdates: vec![],
                };
                self.source.put(ev).await?;
                Ok(json!({ "uid": uid }))
            }
            "update_event" => {
                if !self.source.writable() {
                    bail!("{} is read-only", self.id);
                }
                let uid = d.get("uid").and_then(Value::as_str).ok_or_else(|| anyhow!("uid is required"))?;
                let mut ev = self.find(uid).await?;
                if let Some(s) = text(d, "summary") {
                    ev.summary = s.ok_or_else(|| anyhow!("summary cannot be empty"))?;
                }
                if let Some(x) = text(d, "description") {
                    ev.description = x;
                }
                if let Some(x) = text(d, "location") {
                    ev.location = x;
                }
                if let Some(r) = text(d, "rrule") {
                    if let Some(r) = &r {
                        ics::parse_rrule(r, tz)?;
                    }
                    ev.rrule = r;
                }
                if let Some((s, e)) = event_times(d, tz, today)? {
                    ev.start = s;
                    ev.end = e;
                }
                self.source.put(ev).await?;
                Ok(json!({ "uid": uid }))
            }
            "delete_event" => {
                let uid = d.get("uid").and_then(Value::as_str).ok_or_else(|| anyhow!("uid is required"))?;
                if !self.source.remove(uid).await? {
                    bail!("no event with uid {uid}");
                }
                Ok(Value::Null)
            }
            other => bail!("calendar.{other} is not supported"),
        }
    }
}

#[async_trait]
impl EntityOwner for Calendar {
    fn owner_name(&self) -> String {
        self.owner.clone()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let r = self.apply(&call).await?;
        if call.service != "get_events" {
            self.refresh();
        }
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;

    #[test]
    fn service_times() {
        let tz: Tz = "Europe/Berlin".parse().unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let d = |v: Value| v.as_object().cloned().unwrap();
        let (s, e) = event_times(&d(json!({"start_date_time": "2026-12-10 09:00"})), tz, today).unwrap().unwrap();
        assert_eq!(s, When::Time("2026-12-10T08:00:00Z".parse().unwrap()));
        assert_eq!(e, When::Time("2026-12-10T09:00:00Z".parse().unwrap()), "default one hour");
        let (s, e) = event_times(&d(json!({"in": {"days": 3}})), tz, today).unwrap().unwrap();
        assert_eq!((s.to_string(), e.to_string()), ("2026-12-12".into(), "2026-12-13".into()));
        assert!(event_times(&d(json!({"start_date": "2026-12-10", "end_date": "2026-12-10"})), tz, today).is_err());
        assert!(event_times(&d(json!({})), tz, today).unwrap().is_none());
    }

    #[test]
    fn huge_service_offsets_are_errors_not_panics() {
        let tz: Tz = "Europe/Berlin".parse().unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let d = |v: Value| v.as_object().cloned().unwrap();
        for v in [
            json!({"in": {"days": 1_000_000_000_000_000i64}}),
            json!({"in": {"days": i64::MAX}}),
            json!({"in": {"weeks": i64::MAX}}),
            json!({"in": {"days": i64::MAX, "weeks": 1}}),
            json!({"in": {"days": MAX_IN_DAYS + 1}}),
            json!({"start_date": "+262143-12-31"}),
        ] {
            assert!(event_times(&d(v.clone()), tz, today).is_err(), "{v}");
        }
        // Floats are not whole days: ignored like before (no days given).
        assert!(event_times(&d(json!({"in": {"days": 1e15}})), tz, today).is_err());
        let (s, _) = event_times(&d(json!({"in": {"days": MAX_IN_DAYS}})), tz, today).unwrap().unwrap();
        assert!(matches!(s, When::Date(_)));
        assert!(event_times(&d(json!({"in": {"days": 1}})), tz, NaiveDate::MAX).is_err(), "past the last date");
    }

    #[test]
    fn colors() {
        assert_eq!(hex_color("#3B82F6").as_deref(), Some("#3b82f6"));
        assert_eq!(hex_color("f0a").as_deref(), Some("#ff00aa"));
        assert_eq!(hex_color("blue"), None);
        assert_eq!(hex_color("#12345"), None);
    }

    #[tokio::test]
    async fn get_events_over_many_calendars_and_view_attributes() {
        let (h, _d) = hub();
        let _a = setup(&h, &local::LocalCalendar, "local_calendar", "a", json!({"name": "Family", "color": "#E11D48"})).await.unwrap();
        let _b = setup(&h, &local::LocalCalendar, "local_calendar", "b", json!({"name": "Bins", "color": "nope"})).await.unwrap();
        wait_for(|| state(&h, "calendar.family") == "off" && state(&h, "calendar.bins") == "off", "both calendars").await;
        assert_eq!(attr(&h, "calendar.family", "color"), json!("#e11d48"));
        assert_eq!(attr(&h, "calendar.bins", "color"), Value::Null, "invalid colour dropped");
        assert_eq!(attr(&h, "calendar.family", "writable"), json!(true));
        call(&h, "calendar", "create_event", json!({"entity_id": "calendar.family", "summary": "Dentist", "in": {"days": 2}})).await.unwrap();
        call(&h, "calendar", "create_event", json!({"entity_id": "calendar.bins", "summary": "Paper", "in": {"days": 3}})).await.unwrap();
        let r = call(&h, "calendar", "get_events", json!({"entity_id": ["calendar.family", "calendar.bins"], "duration": {"days": 7}})).await.unwrap();
        assert_eq!(r.response["calendar.family"]["events"][0]["summary"], json!("Dentist"), "{}", r.response);
        assert_eq!(r.response["calendar.bins"]["events"][0]["summary"], json!("Paper"), "{}", r.response);
        assert_ne!(h.services.owner_name("calendar.family"), h.services.owner_name("calendar.bins"));
    }

    #[tokio::test]
    async fn local_calendar_create_get_update_delete() {
        let (h, _d) = hub();
        let _c = setup(&h, &local::LocalCalendar, "local_calendar", "c1", json!({"name": "Family"})).await.unwrap();
        wait_for(|| state(&h, "calendar.family") == "off", "initial state").await;
        let now = Utc::now();
        let fmt = |t: DateTime<Utc>| t.to_rfc3339();
        // One event in progress, one tomorrow.
        let r = call(&h, "calendar", "create_event", json!({"entity_id": "calendar.family", "summary": "Cooking", "start_date_time": fmt(now - Duration::minutes(5)), "end_date_time": fmt(now + Duration::minutes(30)), "location": "Kitchen"})).await.unwrap();
        let uid = r.response["uid"].as_str().unwrap().to_owned();
        call(&h, "calendar", "create_event", json!({"entity_id": "calendar.family", "summary": "Bins", "in": {"days": 1}})).await.unwrap();
        wait_for(|| state(&h, "calendar.family") == "on", "event in progress").await;
        assert_eq!(attr(&h, "calendar.family", "message"), json!("Cooking"));
        assert_eq!(attr(&h, "calendar.family", "location"), json!("Kitchen"));

        let r = call(
            &h,
            "calendar",
            "get_events",
            json!({"entity_id": "calendar.family", "duration": {"days": 3}, "start_date_time": fmt(now - Duration::hours(1))}),
        )
        .await
        .unwrap();
        let evs = r.response["calendar.family"]["events"].as_array().unwrap().clone();
        assert_eq!(evs.iter().map(|e| e["summary"].as_str().unwrap()).collect::<Vec<_>>(), ["Cooking", "Bins"]);

        call(&h, "calendar", "update_event", json!({"entity_id": "calendar.family", "uid": uid, "summary": "Baking"})).await.unwrap();
        wait_for(|| attr(&h, "calendar.family", "message") == json!("Baking"), "renamed").await;
        call(&h, "calendar", "delete_event", json!({"entity_id": "calendar.family", "uid": uid})).await.unwrap();
        wait_for(|| state(&h, "calendar.family") == "off", "deleted → next event shown").await;
        assert_eq!(attr(&h, "calendar.family", "message"), json!("Bins"));
        assert!(call(&h, "calendar", "delete_event", json!({"entity_id": "calendar.family", "uid": "nope"})).await.is_err());
    }
}
