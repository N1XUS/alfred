//! `ics_calendar`: subscribe to an iCalendar URL (Google Calendar "secret address
//! in iCal format", Outlook/iCloud published calendars, school or bin-collection
//! feeds). Read-only; refreshed every `refresh_minutes` (default 30). The last good
//! copy is kept on the hub so the calendar works offline and after restarts.

use super::{CalEvent, Source};
use crate::core::Hub;
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// Largest feed accepted (bytes).
const MAX_FEED: usize = 8 * 1024 * 1024;

pub struct IcsCalendar;

const META: Meta = Meta::new("ics_calendar", "Calendar subscription (iCal)", "Follow a calendar by its iCal link: Google, Outlook, iCloud, school or bin-collection calendars");

#[async_trait]
impl Integration for IcsCalendar {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "url"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "icon": { "type": "string", "title": "Icon" },
                "color": { "type": "string", "title": "Colour", "description": "Hex colour in the calendar view, e.g. #3b82f6 (empty = automatic)" },
                "url": { "type": "string", "title": "iCal address", "format": "password", "description": "https://… or webcal://… (for Google: Settings → your calendar → Secret address in iCal format)" },
                "refresh_minutes": { "type": "integer", "title": "Refresh every (minutes)", "default": 30, "minimum": 5, "maximum": 1440 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let url = feed_url(&ctx.opt_str("url").ok_or_else(|| anyhow!("url is required"))?)?;
        let key = format!("ics_calendar/{}", ctx.entry.entry_id);
        let cached: Vec<CalEvent> = ctx.hub.storage.get(&key)?.unwrap_or_default();
        let src = Arc::new(Feed { events: Mutex::new(cached) });
        let cal = super::register(ctx, &name, ctx.opt_str("icon"), src.clone());
        let every = Duration::from_secs(60 * ctx.opt_f64("refresh_minutes").unwrap_or(30.0).clamp(5.0, 1440.0) as u64);
        let hub = ctx.hub.clone();
        // First fetch inline so a bad URL fails the setup with a clear message.
        let first = fetch(&hub, &url).await;
        match first {
            Ok(evs) => store(&hub, &key, &src, &cal, evs),
            Err(e) if src.events.lock().is_empty() => return Err(e),
            Err(e) => tracing::warn!(entity = %cal.id, "calendar feed (using the saved copy): {e:#}"),
        }
        ctx.spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                match fetch(&hub, &url).await {
                    Ok(evs) => store(&hub, &key, &src, &cal, evs),
                    Err(e) => tracing::warn!(entity = %cal.id, "calendar feed: {e:#}"),
                }
            }
        });
        Ok(())
    }
}

/// `webcal://` → `https://`; only http(s) accepted.
fn feed_url(raw: &str) -> Result<String> {
    let u = raw.trim();
    let u = if let Some(r) = u.strip_prefix("webcal://") { format!("https://{r}") } else { u.to_owned() };
    let parsed = url::Url::parse(&u).map_err(|_| anyhow!("not a valid address"))?;
    if !matches!(parsed.scheme(), "https" | "http") {
        bail!("the iCal address must start with https://, http:// or webcal://");
    }
    Ok(u)
}

fn store(hub: &Hub, key: &str, src: &Feed, cal: &super::Calendar, evs: Vec<CalEvent>) {
    if let Err(e) = hub.storage.set(key, &evs) {
        tracing::warn!("calendar feed cache: {e:#}");
    }
    *src.events.lock() = evs;
    cal.refresh();
}

async fn fetch(hub: &Hub, url: &str) -> Result<Vec<CalEvent>> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?;
    let mut resp = client.get(url).header("accept", "text/calendar, */*").send().await?.error_for_status().map_err(|e| anyhow!("feed answered {}", e.status().map(|s| s.to_string()).unwrap_or_default()))?;
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_FEED {
            bail!("feed is larger than {} MB", MAX_FEED / 1024 / 1024);
        }
    }
    let text = String::from_utf8_lossy(&body);
    if !text.contains("BEGIN:VCALENDAR") {
        bail!("the address did not return an iCalendar file");
    }
    super::ics::parse(&text, hub.core_config().tz())
}

struct Feed {
    events: Mutex<Vec<CalEvent>>,
}

#[async_trait]
impl Source for Feed {
    async fn list(&self) -> Result<Vec<CalEvent>> {
        Ok(self.events.lock().clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;

    #[test]
    fn urls() {
        assert_eq!(feed_url("webcal://example.com/a.ics").unwrap(), "https://example.com/a.ics");
        assert!(feed_url("file:///etc/passwd").is_err());
        assert!(feed_url("nonsense").is_err());
    }

    #[tokio::test]
    async fn subscribes_to_a_feed() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let now = chrono::Utc::now();
        let (s, e) = ((now - chrono::Duration::minutes(10)).format("%Y%m%dT%H%M%SZ"), (now + chrono::Duration::hours(1)).format("%Y%m%dT%H%M%SZ"));
        let body = format!("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:x\r\nSUMMARY:Guests\r\nDTSTART:{s}\r\nDTEND:{e}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n");
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let resp = format!("HTTP/1.1 200 OK\r\ncontent-type: text/calendar\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let (h, _d) = hub();
        let _c = setup(&h, &IcsCalendar, "ics_calendar", "f1", json!({"name": "Shared", "url": format!("http://127.0.0.1:{port}/cal.ics")})).await.unwrap();
        wait_for(|| state(&h, "calendar.shared") == "on", "feed event in progress").await;
        assert_eq!(attr(&h, "calendar.shared", "message"), json!("Guests"));
        assert!(call(&h, "calendar", "create_event", json!({"entity_id": "calendar.shared", "summary": "X", "in": {"days": 1}})).await.is_err(), "read-only");
    }
}
