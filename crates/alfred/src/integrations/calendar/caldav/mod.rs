//! `caldav`: a two-way CalDAV calendar (Nextcloud, iCloud, Fastmail, Radicale,
//! Baïkal, Synology, mailbox.org …). Give the server address (or the calendar's
//! own URL), user name and an app password; Alfred finds the calendar via
//! `current-user-principal` → `calendar-home-set` (also `/.well-known/caldav`).
//!
//! Events are read with one `REPORT calendar-query` per refresh and cached on the
//! hub (offline / restart). `calendar.create_event` / `update_event` /
//! `delete_event` write back with `PUT` / `DELETE` (`If-Match` on the etag).
//! Updating a recurring event keeps the server's RECURRENCE-ID overrides.

use super::{CalEvent, Source};
use crate::core::Hub;
use crate::integrations::{Integration, Meta, SetupCtx};
use crate::util::xml;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono_tz::Tz;
use parking_lot::Mutex;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Largest response accepted (bytes).
const MAX_BODY: usize = 16 * 1024 * 1024;

pub struct CalDav;

const META: Meta = Meta::new("caldav", "CalDAV calendar", "Two-way calendar sync with Nextcloud, iCloud, Fastmail, Radicale and other CalDAV servers");

#[async_trait]
impl Integration for CalDav {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "url", "username", "password"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "icon": { "type": "string", "title": "Icon" },
                "color": { "type": "string", "title": "Colour", "description": "Hex colour in the calendar view, e.g. #3b82f6 (empty = automatic)" },
                "url": { "type": "string", "title": "Server or calendar address", "format": "uri", "description": "e.g. https://cloud.example.com/remote.php/dav, https://caldav.icloud.com" },
                "username": { "type": "string", "title": "User name" },
                "password": { "type": "string", "title": "Password", "format": "password", "description": "Use an app password where the service offers one (iCloud, Fastmail, Nextcloud)" },
                "calendar": { "type": "string", "title": "Calendar name", "description": "Which of your calendars (default: the first one with events)" },
                "refresh_minutes": { "type": "integer", "title": "Refresh every (minutes)", "default": 15, "minimum": 1, "maximum": 1440 },
                "allow_local": { "type": "boolean", "title": "Allow local network addresses", "default": false, "description": "Needed for a server on your home network or on this hub (NAS, Nextcloud, Radicale). Off: public internet addresses only." }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let url = url::Url::parse(ctx.opt_str("url").ok_or_else(|| anyhow!("url is required"))?.trim()).map_err(|_| anyhow!("not a valid address"))?;
        if !matches!(url.scheme(), "https" | "http") {
            bail!("the address must start with https:// or http://");
        }
        let user = ctx.opt_str("username").ok_or_else(|| anyhow!("username is required"))?;
        let pass = ctx.opt_str("password").ok_or_else(|| anyhow!("password is required"))?;
        let key = format!("caldav/{}", ctx.entry.entry_id);
        let cache: Cache = ctx.hub.storage.get(&key)?.unwrap_or_default();
        // SSRF guard (#49): public addresses only unless the admin allowed local ones.
        let allow_local = ctx.opt_bool("allow_local").unwrap_or(false);
        crate::net_guard::check_url(&url, allow_local)?;
        let client = Client::new(user, pass, allow_local)?;
        // Discovery inline: wrong credentials / address fail the setup with a clear message,
        // unless a cached copy (and collection) exists from an earlier run.
        let collection = match client.find_calendar(&url, ctx.opt_str("calendar").as_deref()).await {
            Ok(c) => c,
            Err(e) => match cache.collection.as_deref().and_then(|c| url::Url::parse(c).ok()) {
                Some(c) => {
                    tracing::warn!("caldav {name}: {e:#} (using the saved copy)");
                    c
                }
                None => return Err(e),
            },
        };
        let src = Arc::new(Dav { hub: ctx.hub.clone(), key, client, collection, tz: ctx.hub.core_config().tz(), state: Mutex::new(cache) });
        let cal = super::register(ctx, &name, ctx.opt_str("icon"), src.clone());
        if let Err(e) = src.sync().await {
            if src.state.lock().events.is_empty() {
                return Err(e);
            }
            tracing::warn!(entity = %cal.id, "caldav (using the saved copy): {e:#}");
        }
        cal.refresh();
        let every = Duration::from_secs(60 * ctx.opt_f64("refresh_minutes").unwrap_or(15.0).clamp(1.0, 1440.0) as u64);
        ctx.spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                match src.sync().await {
                    Ok(()) => cal.refresh(),
                    Err(e) => tracing::warn!(entity = %cal.id, "caldav: {e:#}"),
                }
            }
        });
        Ok(())
    }
}

// ------------------------------------------------------------------ HTTP

struct Client {
    http: reqwest::Client,
    user: String,
    pass: String,
    allow_local: bool,
}

const PROPFIND_DISCOVER: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:resourcetype/><d:current-user-principal/><c:calendar-home-set/></d:prop></d:propfind>"#;
const PROPFIND_CALENDARS: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:resourcetype/><d:displayname/><c:supported-calendar-component-set/></d:prop></d:propfind>"#;
const REPORT_EVENTS: &str = r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"/></c:comp-filter></c:filter></c:calendar-query>"#;

/// One `<response>` of a multistatus.
#[derive(Debug, Default, Clone, PartialEq)]
struct DavResponse {
    href: String,
    /// Element names inside `resourcetype` (`collection`, `calendar`).
    resourcetype: Vec<String>,
    displayname: Option<String>,
    /// `supported-calendar-component-set` names (empty = not reported).
    components: Vec<String>,
    principal: Option<String>,
    home: Option<String>,
    etag: Option<String>,
    data: Option<String>,
}

/// Parse a WebDAV multistatus body (only `200` propstats).
fn multistatus(body: &str) -> Result<Vec<DavResponse>> {
    let root = xml::parse_ci(body)?;
    let responses = root.find_all("response");
    Ok(responses
        .into_iter()
        .map(|r| {
            let mut out = DavResponse { href: r.child_text("href").map(str::to_owned).unwrap_or_default(), ..Default::default() };
            for ps in r.children_named("propstat") {
                if ps.child_text("status").is_some_and(|s| !s.contains(" 200")) {
                    continue;
                }
                let Some(prop) = ps.child("prop") else { continue };
                if let Some(rt) = prop.child("resourcetype") {
                    out.resourcetype.extend(rt.children.iter().map(|c| c.name.to_ascii_lowercase()));
                }
                if let Some(d) = prop.text_of("displayname") {
                    out.displayname = Some(d);
                }
                if let Some(set) = prop.child("supported-calendar-component-set") {
                    out.components.extend(set.children_named("comp").filter_map(|c| c.attr("name")).map(str::to_ascii_uppercase));
                }
                let href_in = |n: &str| prop.child(n).and_then(|e| e.child_text("href")).filter(|s| !s.is_empty()).map(str::to_owned);
                out.principal = out.principal.or_else(|| href_in("current-user-principal"));
                out.home = out.home.or_else(|| href_in("calendar-home-set"));
                if let Some(e) = prop.text_of("getetag") {
                    out.etag = Some(e);
                }
                if let Some(d) = prop.child("calendar-data") {
                    if !d.text.trim().is_empty() {
                        out.data = Some(d.text.clone());
                    }
                }
            }
            out
        })
        .collect())
}

impl Client {
    fn new(user: String, pass: String, allow_local: bool) -> Result<Self> {
        let http = crate::net_guard::client(allow_local, Duration::from_secs(30));
        Ok(Self { http, user, pass, allow_local })
    }

    async fn send(
        &self,
        method: &str,
        url: &url::Url,
        depth: Option<&str>,
        body: Option<(&str, String)>,
        headers: &[(&str, &str)],
    ) -> Result<(StatusCode, HashMap<String, String>, String)> {
        let m = Method::from_bytes(method.as_bytes())?;
        // Server-supplied hrefs may name another host: literal IPs skip the resolver guard.
        crate::net_guard::check_url(url, self.allow_local)?;
        let mut req = self.http.request(m, url.clone()).basic_auth(&self.user, Some(&self.pass));
        if let Some(d) = depth {
            req = req.header("Depth", d);
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        if let Some((ct, b)) = body {
            req = req.header("Content-Type", ct).body(b);
        }
        let mut resp =
            req.send().await.map_err(|e| anyhow!("{}: {}", url.host_str().unwrap_or("server"), crate::integrations::rest::error_chain(&e.without_url())))?;
        let status = resp.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            bail!("the server refused the user name or password ({status})");
        }
        let hdrs = resp.headers().iter().filter_map(|(k, v)| Some((k.as_str().to_ascii_lowercase(), v.to_str().ok()?.to_owned()))).collect();
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            buf.extend_from_slice(&chunk);
            if buf.len() > MAX_BODY {
                bail!("server response larger than {} MB", MAX_BODY / 1024 / 1024);
            }
        }
        Ok((status, hdrs, String::from_utf8_lossy(&buf).into_owned()))
    }

    async fn propfind(&self, url: &url::Url, depth: &str, body: &str) -> Result<Vec<DavResponse>> {
        let (st, _, text) = self.send("PROPFIND", url, Some(depth), Some(("application/xml; charset=utf-8", body.to_owned())), &[]).await?;
        if st.as_u16() != 207 {
            bail!("PROPFIND {} answered {st}", url.path());
        }
        multistatus(&text)
    }

    /// The calendar collection to use: `url` itself when it is one, else the
    /// user's calendars (matching `wanted` by display name, or the first with events).
    async fn find_calendar(&self, url: &url::Url, wanted: Option<&str>) -> Result<url::Url> {
        let first = match self.propfind(url, "0", PROPFIND_DISCOVER).await {
            Ok(r) => r,
            Err(e) if e.to_string().contains("refused") => return Err(e),
            Err(_) => self
                .propfind(&url.join("/.well-known/caldav")?, "0", PROPFIND_DISCOVER)
                .await
                .map_err(|e| anyhow!("no CalDAV service found at this address ({e:#})"))?,
        };
        let me = first.first().cloned().unwrap_or_default();
        if me.resourcetype.iter().any(|t| t == "calendar") && wanted.is_none() {
            return Ok(url.clone());
        }
        let home = match me.home {
            Some(h) => url.join(&h)?,
            None => {
                let principal = me.principal.ok_or_else(|| anyhow!("the server did not say where your calendars are (no current-user-principal)"))?;
                let p = url.join(&principal)?;
                let r = self.propfind(&p, "0", PROPFIND_DISCOVER).await?;
                url.join(&r.first().and_then(|r| r.home.clone()).ok_or_else(|| anyhow!("no calendar-home-set for this user"))?)?
            }
        };
        let list = self.propfind(&home, "1", PROPFIND_CALENDARS).await?;
        let cals: Vec<&DavResponse> = list
            .iter()
            .filter(|r| r.resourcetype.iter().any(|t| t == "calendar") && (r.components.is_empty() || r.components.iter().any(|c| c == "VEVENT")))
            .collect();
        let label = |r: &DavResponse| r.displayname.clone().unwrap_or_else(|| r.href.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_owned());
        let pick = match wanted.map(str::trim).filter(|w| !w.is_empty()) {
            Some(w) => cals.iter().find(|r| label(r).eq_ignore_ascii_case(w)).copied().ok_or_else(|| {
                let names: Vec<String> = cals.iter().map(|r| label(r)).collect();
                anyhow!("no calendar named '{w}' (found: {})", if names.is_empty() { "none".into() } else { names.join(", ") })
            })?,
            None => cals.first().copied().ok_or_else(|| anyhow!("this account has no event calendars"))?,
        };
        Ok(home.join(&pick.href)?)
    }
}

// ------------------------------------------------------------------ source

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct Resource {
    href: String,
    #[serde(default)]
    etag: Option<String>,
    /// Raw iCalendar text (kept to preserve overrides / unknown props on update).
    ics: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Cache {
    #[serde(default)]
    collection: Option<String>,
    #[serde(default)]
    events: Vec<CalEvent>,
    /// uid → resource.
    #[serde(default)]
    resources: HashMap<String, Resource>,
}

struct Dav {
    hub: Arc<Hub>,
    key: String,
    client: Client,
    collection: url::Url,
    tz: Tz,
    state: Mutex<Cache>,
}

impl Dav {
    async fn sync(&self) -> Result<()> {
        let (st, _, text) =
            self.client.send("REPORT", &self.collection, Some("1"), Some(("application/xml; charset=utf-8", REPORT_EVENTS.into())), &[]).await?;
        if st.as_u16() != 207 {
            bail!("REPORT answered {st}");
        }
        let mut events = vec![];
        let mut resources = HashMap::new();
        for r in multistatus(&text)? {
            let Some(ics) = r.data else { continue };
            match super::ics::parse(&ics, self.tz) {
                Ok(evs) => {
                    for e in &evs {
                        resources.entry(e.uid.clone()).or_insert_with(|| Resource { href: r.href.clone(), etag: r.etag.clone(), ics: ics.clone() });
                    }
                    events.extend(evs);
                }
                Err(e) => tracing::debug!("caldav {}: {e:#}", r.href),
            }
        }
        let cache = Cache { collection: Some(self.collection.to_string()), events, resources };
        if let Err(e) = self.hub.storage.set(&self.key, &cache) {
            tracing::warn!("caldav cache: {e:#}");
        }
        *self.state.lock() = cache;
        Ok(())
    }
}

/// Swap the master VEVENT (no RECURRENCE-ID) of `ics` for `ev`, keeping
/// overrides, VTIMEZONEs and anything else in the resource.
fn replace_master(ics: &str, ev: &CalEvent) -> String {
    let new_block = {
        let s = super::ics::serialize(std::slice::from_ref(ev));
        let start = s.find("BEGIN:VEVENT").unwrap_or(0);
        let end = s.rfind("END:VEVENT").map(|i| i + "END:VEVENT\r\n".len()).unwrap_or(s.len());
        s[start..end].to_owned()
    };
    let unfolded_lines: Vec<&str> = ics.split_inclusive('\n').collect();
    let mut out = String::new();
    let mut block: Option<String> = None;
    let mut replaced = false;
    for line in unfolded_lines {
        let t = line.trim_end();
        if t.eq_ignore_ascii_case("BEGIN:VEVENT") {
            block = Some(String::new());
        }
        match block.as_mut() {
            Some(b) => {
                b.push_str(line);
                if t.eq_ignore_ascii_case("END:VEVENT") {
                    let b = block.take().unwrap_or_default();
                    let is_override = b.lines().any(|l| l.to_ascii_uppercase().starts_with("RECURRENCE-ID"));
                    if is_override {
                        out.push_str(&b);
                    } else if !replaced {
                        out.push_str(&new_block);
                        replaced = true;
                    }
                }
            }
            None => {
                if t.eq_ignore_ascii_case("END:VCALENDAR") && !replaced {
                    out.push_str(&new_block);
                    replaced = true;
                }
                out.push_str(line);
            }
        }
    }
    out
}

/// Resource name for a new event: the uid, made path-safe.
fn new_href(uid: &str) -> String {
    let safe: String = uid.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    format!("{safe}.ics")
}

#[async_trait]
impl Source for Dav {
    async fn list(&self) -> Result<Vec<CalEvent>> {
        Ok(self.state.lock().events.clone())
    }
    fn writable(&self) -> bool {
        true
    }
    async fn put(&self, ev: CalEvent) -> Result<()> {
        let existing = self.state.lock().resources.get(&ev.uid).cloned();
        let (url, body, cond) = match &existing {
            Some(r) => (self.collection.join(&r.href)?, replace_master(&r.ics, &ev), r.etag.clone().map(|e| ("If-Match", e))),
            None => (self.collection.join(&new_href(&ev.uid))?, super::ics::serialize(std::slice::from_ref(&ev)), Some(("If-None-Match", "*".to_owned()))),
        };
        let headers: Vec<(&str, &str)> = cond.as_ref().map(|(k, v)| vec![(*k, v.as_str())]).unwrap_or_default();
        let (st, _, text) = self.client.send("PUT", &url, None, Some(("text/calendar; charset=utf-8", body)), &headers).await?;
        if st == StatusCode::PRECONDITION_FAILED {
            let _ = self.sync().await;
            bail!("the event changed on the server meanwhile; try again");
        }
        if !st.is_success() {
            bail!("saving the event failed ({st}): {}", text.chars().take(200).collect::<String>());
        }
        self.sync().await
    }
    async fn remove(&self, uid: &str) -> Result<bool> {
        let Some(r) = self.state.lock().resources.get(uid).cloned() else { return Ok(false) };
        let url = self.collection.join(&r.href)?;
        let headers: Vec<(&str, &str)> = r.etag.as_deref().map(|e| vec![("If-Match", e)]).unwrap_or_default();
        let (st, _, _) = self.client.send("DELETE", &url, None, None, &headers).await?;
        if st == StatusCode::NOT_FOUND {
            let _ = self.sync().await;
            return Ok(false);
        }
        if st == StatusCode::PRECONDITION_FAILED {
            let _ = self.sync().await;
            bail!("the event changed on the server meanwhile; try again");
        }
        if !st.is_success() {
            bail!("deleting the event failed ({st})");
        }
        self.sync().await?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
