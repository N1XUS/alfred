//! `google_calendar`: a two-way Google Calendar over the Calendar API v3,
//! signed in with OAuth2 (the user's own Google Cloud OAuth client, added as
//! application credentials; see `integrations::oauth2`).
//!
//! Events are read with `events.list` (`singleEvents=false`, so recurring
//! events arrive once with their RRULE / EXDATE; moved occurrences become
//! their own events and an EXDATE on the series, cancelled ones an EXDATE)
//! and cached on the hub. `calendar.create_event` / `update_event` /
//! `delete_event` write back with `insert` / `patch` / `delete`.

use super::{CalEvent, Source, When};
use crate::core::Hub;
use crate::integrations::oauth2::{Session, Spec};
use crate::integrations::{Integration, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use parking_lot::Mutex;
use rand::RngCore;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

const API: &str = "https://www.googleapis.com/calendar/v3";
const MAX_PAGES: usize = 20;

pub struct GoogleCalendar;

#[cfg(test)]
tokio::task_local! {
    /// Token endpoint override for tests.
    pub static TOKEN_URL: String;
}

pub fn spec() -> Spec {
    #[allow(unused_mut)]
    let mut s = Spec {
        authorize_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
        token_url: "https://oauth2.googleapis.com/token".into(),
        scopes: vec!["https://www.googleapis.com/auth/calendar".into()],
        // A refresh token on every consent (Google only sends it with prompt=consent).
        extra: vec![("access_type".into(), "offline".into()), ("prompt".into(), "consent".into())],
        pkce: true,
        console_url: "https://console.cloud.google.com/apis/credentials",
        ..Default::default()
    };
    #[cfg(test)]
    if let Ok(u) = TOKEN_URL.try_with(Clone::clone) {
        s.token_url = u;
    }
    s
}

#[async_trait]
impl Integration for GoogleCalendar {
    fn domain(&self) -> &'static str {
        "google_calendar"
    }
    fn name(&self) -> &'static str {
        "Google Calendar"
    }
    fn description(&self) -> &'static str {
        "Two-way Google Calendar sync. Needs your own OAuth client (Google Cloud console → APIs & Services → Credentials, type \"Web application\", Calendar API enabled) with the hub's redirect URI."
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "icon": { "type": "string", "title": "Icon" },
                "calendar_id": { "type": "string", "title": "Calendar ID", "default": "primary", "description": "\"primary\" or the ID from the calendar's settings (Integrate calendar)" },
                "refresh_minutes": { "type": "integer", "title": "Refresh every (minutes)", "default": 15, "minimum": 1, "maximum": 1440 }
            }
        })
    }
    fn oauth2(&self) -> Option<Spec> {
        Some(spec())
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let session = Session::for_entry(&ctx.hub, &ctx.entry, spec())?;
        let base = ctx.opt_str("x_base_url").unwrap_or_else(|| API.to_owned()).trim_end_matches('/').to_owned();
        let calendar_id = ctx.opt_str("calendar_id").filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "primary".into());
        let key = format!("google_calendar/{}", ctx.entry.entry_id);
        let cache: Cache = ctx.hub.storage.get(&key)?.unwrap_or_default();
        let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).connect_timeout(Duration::from_secs(8)).build()?;
        let src = Arc::new(Google { hub: ctx.hub.clone(), key, http, session, base, calendar_id, tz: ctx.hub.core_config().tz(), state: Mutex::new(cache) });
        // The entry's name, or the calendar's own name while the default is kept.
        let name = match ctx.entry.title.trim() {
            "" | "Google Calendar" => src.summary().await.ok().flatten().unwrap_or_else(|| "Google Calendar".into()),
            t => t.to_owned(),
        };
        let cal = super::register(ctx, &name, ctx.opt_str("icon"), src.clone());
        if let Err(e) = src.sync().await {
            if src.state.lock().events.is_empty() {
                return Err(e);
            }
            tracing::warn!(entity = %cal.id, "google_calendar (using the saved copy): {e:#}");
        }
        cal.refresh();
        let every = Duration::from_secs(60 * ctx.opt_f64("refresh_minutes").unwrap_or(15.0).clamp(1.0, 1440.0) as u64);
        ctx.spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                match src.sync().await {
                    Ok(()) => cal.refresh(),
                    Err(e) => tracing::warn!(entity = %cal.id, "google_calendar: {e:#}"),
                }
            }
        });
        Ok(())
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Cache {
    events: Vec<CalEvent>,
    /// Ids of moved occurrences (patched without `recurrence`).
    #[serde(default)]
    instances: HashSet<String>,
}

struct Google {
    hub: Arc<Hub>,
    key: String,
    http: reqwest::Client,
    session: Arc<Session>,
    base: String,
    calendar_id: String,
    tz: Tz,
    state: Mutex<Cache>,
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// Google event ids: 5–1024 chars of base32hex (`0-9a-v`).
fn valid_id(s: &str) -> bool {
    (5..=1024).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'v').contains(&c))
}

impl Google {
    fn events_url(&self) -> String {
        format!("{}/calendars/{}/events", self.base, enc(&self.calendar_id))
    }

    /// One API call with the bearer token; a 401 refreshes once.
    async fn call(&self, method: Method, url: &str, query: &[(&str, String)], body: Option<&Value>) -> Result<(StatusCode, Value)> {
        let mut token = self.session.access_token().await?;
        for attempt in 0..2 {
            let mut rb = self.http.request(method.clone(), url).bearer_auth(&token).query(query);
            if let Some(b) = body {
                rb = rb.json(b);
            }
            let r = rb.send().await.map_err(|e| anyhow!("Google Calendar unreachable: {e}"))?;
            let st = r.status();
            if st == StatusCode::UNAUTHORIZED && attempt == 0 {
                token = self.session.refresh().await?;
                continue;
            }
            let bytes = r.bytes().await.unwrap_or_default();
            let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            return Ok((st, v));
        }
        bail!("Google Calendar refused the access token")
    }

    fn api_error(st: StatusCode, v: &Value) -> anyhow::Error {
        let msg = v["error"]["message"].as_str().unwrap_or("").chars().take(200).collect::<String>();
        anyhow!("Google Calendar answered {st}{}", if msg.is_empty() { String::new() } else { format!(": {msg}") })
    }

    async fn summary(&self) -> Result<Option<String>> {
        let (st, v) = self.call(Method::GET, &format!("{}/calendars/{}", self.base, enc(&self.calendar_id)), &[], None).await?;
        if !st.is_success() {
            return Err(Self::api_error(st, &v));
        }
        Ok(v["summary"].as_str().map(str::to_owned))
    }

    async fn sync(&self) -> Result<()> {
        let time_min = (Utc::now() - chrono::Duration::days(30)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let mut items = vec![];
        let mut page: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut q = vec![("singleEvents", "false".to_owned()), ("showDeleted", "true".to_owned()), ("maxResults", "2500".to_owned()), ("timeMin", time_min.clone())];
            if let Some(p) = &page {
                q.push(("pageToken", p.clone()));
            }
            let (st, v) = self.call(Method::GET, &self.events_url(), &q, None).await?;
            if !st.is_success() {
                return Err(Self::api_error(st, &v));
            }
            items.extend(v["items"].as_array().cloned().unwrap_or_default());
            page = v["nextPageToken"].as_str().map(str::to_owned);
            if page.is_none() {
                break;
            }
        }
        let cache = to_events(&items, self.tz);
        if let Err(e) = self.hub.storage.set(&self.key, &cache) {
            tracing::warn!("google_calendar cache: {e:#}");
        }
        *self.state.lock() = cache;
        Ok(())
    }
}

fn when_json(w: &When) -> Value {
    match w {
        When::Date(d) => json!({ "date": d.format("%Y-%m-%d").to_string() }),
        When::Time(t) => json!({ "dateTime": t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true) }),
    }
}

fn parse_when(v: &Value) -> Option<When> {
    if let Some(d) = v["date"].as_str() {
        return NaiveDate::parse_from_str(d, "%Y-%m-%d").ok().map(When::Date);
    }
    v["dateTime"].as_str().and_then(|t| DateTime::parse_from_rfc3339(t).ok()).map(|t| When::Time(t.with_timezone(&Utc)))
}

fn text(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// API items → events: series with RRULE / EXDATE, moved occurrences as
/// their own events, cancelled ones as EXDATEs.
fn to_events(items: &[Value], tz: Tz) -> Cache {
    let mut events: Vec<CalEvent> = vec![];
    let mut extra_ex: HashMap<String, Vec<When>> = HashMap::new();
    let mut instances = HashSet::new();
    for it in items {
        let Some(id) = it["id"].as_str() else { continue };
        let parent = it["recurringEventId"].as_str();
        if let Some(p) = parent {
            if let Some(o) = parse_when(&it["originalStartTime"]) {
                extra_ex.entry(p.to_owned()).or_default().push(o);
            }
        }
        if it["status"].as_str() == Some("cancelled") {
            continue;
        }
        let (Some(start), Some(end)) = (parse_when(&it["start"]), parse_when(&it["end"])) else { continue };
        let rec: Vec<&str> = it["recurrence"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let rrule = rec.iter().find_map(|l| l.strip_prefix("RRULE:")).map(str::to_owned);
        let exdates = rec.iter().flat_map(|l| super::ics::exdate_line(l, tz)).collect();
        if parent.is_some() {
            instances.insert(id.to_owned());
        }
        events.push(CalEvent {
            uid: id.to_owned(),
            summary: text(it, "summary").unwrap_or_else(|| "(no title)".into()),
            start,
            end,
            description: text(it, "description"),
            location: text(it, "location"),
            rrule: if parent.is_some() { None } else { rrule },
            exdates,
        });
    }
    for e in &mut events {
        if let Some(x) = extra_ex.remove(&e.uid) {
            for w in x {
                if !e.exdates.contains(&w) {
                    e.exdates.push(w);
                }
            }
        }
    }
    Cache { events, instances }
}

fn body(ev: &CalEvent, instance: bool) -> Value {
    let mut b = Map::new();
    b.insert("summary".into(), json!(ev.summary));
    b.insert("description".into(), json!(ev.description.clone().unwrap_or_default()));
    b.insert("location".into(), json!(ev.location.clone().unwrap_or_default()));
    b.insert("start".into(), when_json(&ev.start));
    b.insert("end".into(), when_json(&ev.end));
    if !instance {
        let mut rec = vec![];
        if let Some(r) = &ev.rrule {
            rec.push(format!("RRULE:{r}"));
            rec.extend(ev.exdates.iter().map(|w| super::ics::fmt_when(w, "EXDATE")));
        }
        b.insert("recurrence".into(), json!(rec));
    }
    Value::Object(b)
}

#[async_trait]
impl Source for Google {
    async fn list(&self) -> Result<Vec<CalEvent>> {
        Ok(self.state.lock().events.clone())
    }
    fn writable(&self) -> bool {
        true
    }
    fn new_uid(&self) -> String {
        const A: &[u8] = b"0123456789abcdefghijklmnopqrstuv";
        let mut b = [0u8; 26];
        rand::thread_rng().fill_bytes(&mut b);
        b.iter().map(|x| A[(*x as usize) % 32] as char).collect()
    }
    async fn put(&self, ev: CalEvent) -> Result<()> {
        let (known, instance) = {
            let s = self.state.lock();
            (s.events.iter().any(|e| e.uid == ev.uid), s.instances.contains(&ev.uid))
        };
        let (st, v) = if known {
            self.call(Method::PATCH, &format!("{}/{}", self.events_url(), enc(&ev.uid)), &[], Some(&body(&ev, instance))).await?
        } else {
            let mut b = body(&ev, false);
            if valid_id(&ev.uid) {
                b["id"] = json!(ev.uid);
            }
            self.call(Method::POST, &self.events_url(), &[], Some(&b)).await?
        };
        if !st.is_success() {
            return Err(Self::api_error(st, &v));
        }
        self.sync().await
    }
    async fn remove(&self, uid: &str) -> Result<bool> {
        if !self.state.lock().events.iter().any(|e| e.uid == uid) {
            return Ok(false);
        }
        let (st, v) = self.call(Method::DELETE, &format!("{}/{}", self.events_url(), enc(uid)), &[], None).await?;
        if st == StatusCode::NOT_FOUND || st == StatusCode::GONE {
            let _ = self.sync().await;
            return Ok(false);
        }
        if !st.is_success() {
            return Err(Self::api_error(st, &v));
        }
        self.sync().await?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
