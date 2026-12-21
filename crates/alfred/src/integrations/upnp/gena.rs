//! GENA eventing: SUBSCRIBE / renew / UNSUBSCRIBE and the hub callback.
//!
//! Each subscription gets a random token; the device NOTIFYs
//! `<hub>/api/upnp/notify/<token>` (route in `api/media.rs`), which lands in
//! [`dispatch`] → the subscriber's channel. The SID must match once known.
//! [`Sub`] keeps one service subscribed: renews at half the granted timeout,
//! resubscribes after a failed renewal.

use crate::util::xml;
use anyhow::{anyhow, bail, Result};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rand::RngCore;
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// One NOTIFY: the property set (name → value; LastChange stays raw XML).
#[derive(Debug, Clone, PartialEq)]
pub struct Notify {
    pub token: String,
    pub seq: Option<u64>,
    pub properties: Vec<(String, String)>,
}

struct Slot {
    sid: Option<String>,
    tx: mpsc::UnboundedSender<Notify>,
}

static SLOTS: Lazy<Mutex<HashMap<String, Slot>>> = Lazy::new(Default::default);
const MAX_SLOTS: usize = 1024;

/// Receiving side of one subscription token. Dropping it frees the token.
pub struct Sink {
    pub token: String,
}

impl Drop for Sink {
    fn drop(&mut self) {
        SLOTS.lock().remove(&self.token);
    }
}

/// Reserve a callback token; events for it go to `tx`.
pub fn sink(tx: mpsc::UnboundedSender<Notify>) -> Result<Sink> {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    let token = hex::encode(b);
    let mut m = SLOTS.lock();
    if m.len() >= MAX_SLOTS {
        bail!("too many UPnP event subscriptions");
    }
    m.insert(token.clone(), Slot { sid: None, tx });
    Ok(Sink { token })
}

fn set_sid(token: &str, sid: Option<String>) {
    if let Some(s) = SLOTS.lock().get_mut(token) {
        s.sid = sid;
    }
}

/// Is `token` an open subscription callback? Checked before a NOTIFY body is read.
pub fn known(token: &str) -> bool {
    SLOTS.lock().contains_key(token)
}

/// A NOTIFY arrived: HTTP status to answer (200, or 412 for unknown token / SID).
pub fn dispatch(token: &str, sid: &str, seq: Option<u64>, body: &str) -> u16 {
    let tx = {
        let m = SLOTS.lock();
        let Some(slot) = m.get(token) else { return 412 };
        // The initial event can arrive before the SUBSCRIBE response (SID unknown yet).
        if slot.sid.as_deref().is_some_and(|s| !s.eq_ignore_ascii_case(sid.trim())) {
            return 412;
        }
        slot.tx.clone()
    };
    let properties = parse_property_set(body);
    let _ = tx.send(Notify { token: token.to_owned(), seq, properties });
    200
}

/// `<e:propertyset><e:property><Name>value</Name></e:property>…`.
pub fn parse_property_set(body: &str) -> Vec<(String, String)> {
    let Ok(root) = xml::parse_ci(body) else { return vec![] };
    let props = root.find_all("property");
    props.into_iter().flat_map(|p| p.children.iter().map(|c| (c.name.clone(), c.text.clone()))).collect()
}

/// LastChange (`<Event><InstanceID val="0"><TransportState val="PLAYING"/>…`)
/// → name → value for instance 0. Channel-specific values (`Volume
/// channel="Master"`) are keyed `Volume` for Master and `Volume:<ch>` else.
pub fn parse_last_change(xml_text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(root) = xml::parse_ci(xml_text) else { return out };
    let inst = root.children_named("InstanceID").find(|i| i.attr("val").unwrap_or("0") == "0").or_else(|| root.child("InstanceID"));
    let Some(inst) = inst else { return out };
    for c in &inst.children {
        let Some(v) = c.attr("val") else { continue };
        let key = match c.attr("channel") {
            Some(ch) if !ch.eq_ignore_ascii_case("Master") => format!("{}:{ch}", c.name),
            _ => c.name.clone(),
        };
        // Sonos sends EQ values as <EQType val="NightMode"/>-like pairs: keep the plain ones.
        out.insert(key, v.to_owned());
    }
    out
}

fn method(m: &str) -> reqwest::Method {
    reqwest::Method::from_bytes(m.as_bytes()).unwrap_or(reqwest::Method::GET)
}

fn timeout_of(res: &reqwest::Response) -> Duration {
    res.headers()
        .get("timeout")
        .and_then(|v| v.to_str().ok())
        .and_then(|t| t.trim().to_ascii_lowercase().strip_prefix("second-").and_then(|n| n.parse::<u64>().ok()))
        .map(|s| Duration::from_secs(s.clamp(30, 86400)))
        .unwrap_or(Duration::from_secs(300))
}

/// SUBSCRIBE: returns (SID, granted timeout).
pub async fn subscribe(http: &reqwest::Client, event_url: &str, callback: &str, timeout: Duration) -> Result<(String, Duration)> {
    let res = http
        .request(method("SUBSCRIBE"), event_url)
        .header("CALLBACK", format!("<{callback}>"))
        .header("NT", "upnp:event")
        .header("TIMEOUT", format!("Second-{}", timeout.as_secs()))
        .send()
        .await
        .map_err(|e| anyhow!("SUBSCRIBE: {}", super::http_error(&e)))?;
    if !res.status().is_success() {
        bail!("SUBSCRIBE: HTTP {}", res.status());
    }
    let sid =
        res.headers().get("sid").and_then(|v| v.to_str().ok()).map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("SUBSCRIBE: no SID"))?.to_owned();
    Ok((sid, timeout_of(&res)))
}

pub async fn renew(http: &reqwest::Client, event_url: &str, sid: &str, timeout: Duration) -> Result<Duration> {
    let res = http
        .request(method("SUBSCRIBE"), event_url)
        .header("SID", sid)
        .header("TIMEOUT", format!("Second-{}", timeout.as_secs()))
        .send()
        .await
        .map_err(|e| anyhow!("renew: {}", super::http_error(&e)))?;
    if !res.status().is_success() {
        bail!("renew: HTTP {}", res.status());
    }
    Ok(timeout_of(&res))
}

pub async fn unsubscribe(http: &reqwest::Client, event_url: &str, sid: &str) -> Result<()> {
    let res = http.request(method("UNSUBSCRIBE"), event_url).header("SID", sid).send().await.map_err(|e| anyhow!("unsubscribe: {}", super::http_error(&e)))?;
    if !res.status().is_success() {
        bail!("unsubscribe: HTTP {}", res.status());
    }
    Ok(())
}

/// One kept-alive subscription to a service's event URL.
pub struct Sub {
    pub event_url: String,
    pub sink: Sink,
    sid: Option<String>,
    renew_at: Instant,
}

pub const REQUESTED_TIMEOUT: Duration = Duration::from_secs(1800);

impl Sub {
    pub fn new(event_url: &str, tx: mpsc::UnboundedSender<Notify>) -> Result<Self> {
        Ok(Self { event_url: event_url.to_owned(), sink: sink(tx)?, sid: None, renew_at: Instant::now() })
    }
    pub fn token(&self) -> &str {
        &self.sink.token
    }
    pub fn sid(&self) -> Option<&str> {
        self.sid.as_deref()
    }
    /// When [`Sub::keep_alive`] should run next.
    pub fn due(&self) -> Instant {
        self.renew_at
    }
    /// Subscribe, or renew when due (resubscribing if renewal fails).
    /// `callback_base`: e.g. `http://192.168.1.2:8123`.
    pub async fn keep_alive(&mut self, http: &reqwest::Client, callback_base: &str) -> Result<()> {
        if self.sid.is_some() && Instant::now() < self.renew_at {
            return Ok(());
        }
        if let Some(sid) = self.sid.clone() {
            match renew(http, &self.event_url, &sid, REQUESTED_TIMEOUT).await {
                Ok(t) => {
                    self.renew_at = Instant::now() + t / 2;
                    return Ok(());
                }
                Err(e) => {
                    tracing::debug!("upnp: renewing {}: {e:#}; resubscribing", self.event_url);
                    self.sid = None;
                    set_sid(&self.sink.token, None);
                }
            }
        }
        let cb = format!("{}/api/upnp/notify/{}", callback_base.trim_end_matches('/'), self.sink.token);
        let (sid, t) = subscribe(http, &self.event_url, &cb, REQUESTED_TIMEOUT).await?;
        set_sid(&self.sink.token, Some(sid.clone()));
        self.sid = Some(sid);
        self.renew_at = Instant::now() + t / 2;
        Ok(())
    }
    /// Best-effort UNSUBSCRIBE.
    pub async fn cancel(&mut self, http: &reqwest::Client) {
        if let Some(sid) = self.sid.take() {
            let _ = tokio::time::timeout(Duration::from_secs(3), unsubscribe(http, &self.event_url, &sid)).await;
        }
        set_sid(&self.sink.token, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_sets_and_last_change() {
        let body = include_str!("fixtures/gena_avtransport_notify.xml");
        let props = parse_property_set(body);
        assert_eq!(props.len(), 1);
        assert_eq!(props[0].0, "LastChange");
        let lc = parse_last_change(&props[0].1);
        assert_eq!(lc["TransportState"], "PLAYING");
        assert_eq!(lc["CurrentTrackDuration"], "0:03:45");
        assert_eq!(lc["AVTransportURI"], "x-rincon-queue:RINCON_000E58A0B1C201400#0");
        assert!(lc["CurrentTrackMetaData"].contains("Blue in Green"));

        let rc = parse_property_set(include_str!("fixtures/gena_rendering_notify.xml"));
        let lc = parse_last_change(&rc[0].1);
        assert_eq!(lc["Volume"], "23");
        assert_eq!(lc["Volume:LF"], "100");
        assert_eq!(lc["Mute"], "0");
        assert_eq!(lc["Bass"], "-2");
        assert_eq!(lc["Loudness"], "1");
        assert_eq!(lc["NightMode"], "1");
        assert_eq!(lc["DialogLevel"], "0");

        let multi = "<e:propertyset xmlns:e=\"urn:schemas-upnp-org:event-1-0\"><e:property><ZoneGroupState>&lt;x/&gt;</ZoneGroupState></e:property><e:property><ThirdPartyMediaServersX>1</ThirdPartyMediaServersX></e:property></e:propertyset>";
        let p = parse_property_set(multi);
        assert_eq!(p, vec![("ZoneGroupState".into(), "<x/>".into()), ("ThirdPartyMediaServersX".into(), "1".into())]);
        assert!(parse_property_set("garbage").is_empty());
    }

    #[tokio::test]
    async fn dispatch_checks_token_and_sid() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let s = sink(tx).unwrap();
        let body = "<e:propertyset xmlns:e=\"urn:schemas-upnp-org:event-1-0\"><e:property><A>1</A></e:property></e:propertyset>";
        assert_eq!(dispatch(&s.token, "uuid:anything", Some(0), body), 200, "SID not known yet");
        assert_eq!(rx.recv().await.unwrap().properties, vec![("A".into(), "1".into())]);
        set_sid(&s.token, Some("uuid:sub-1".into()));
        assert_eq!(dispatch(&s.token, "uuid:other", Some(1), body), 412);
        assert_eq!(dispatch(&s.token, "uuid:sub-1", Some(1), body), 200);
        assert_eq!(dispatch("nope", "uuid:sub-1", None, body), 412);
        let t = s.token.clone();
        drop(s);
        assert_eq!(dispatch(&t, "uuid:sub-1", None, body), 412, "dropped sink frees the token");
    }
}
