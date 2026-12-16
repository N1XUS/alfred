//! AVM FRITZ!Box presence over TR-064 (port 49000, HTTP digest auth): the
//! box's host list says which devices are active right now. Tracking,
//! sensors and services: [`super::router_presence`].
//!
//! Wire format (AVM's TR-064 "Hosts" PDF, fritzconnection): SOAP `POST
//! /upnp/control/hosts` with `SOAPACTION: urn:dslforum-org:service:Hosts:1#<Action>`.
//! `X_AVM-DE_GetHostListPath` gives one XML document with every host
//! (`<List><Item><MACAddress>…<Active>1</Active>…`); it needs a user with the
//! "FRITZ!Box settings" right, so without it we fall back to
//! `GetHostNumberOfEntries` + `GetGenericHostEntry(i)` (no rights needed).
//! Username: the one set on the box; empty → the box's last-used user
//! (`X_AVM-DE_GetUserList`), else `dslf-config` (old FRITZ!OS).

use super::digest::{cnonce, DigestChallenge};
use super::router_presence::{self as rp, Brand, Client, Conn, FetchError, Info, Router, Source};
use super::tvcommon::{clean_host, norm_mac};
use super::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use reqwest::{header, StatusCode};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const DOMAIN: &str = "fritz";
pub const DEFAULT_HOST: &str = "fritz.box";
pub const DEFAULT_PORT: u16 = 49000;
const BRAND: Brand =
    Brand { domain: DOMAIN, label: "FRITZ!Box", manufacturer: "AVM", note: "Names are the ones shown in the FRITZ!Box under Home Network → Network." };

const HOSTS: (&str, &str) = ("urn:dslforum-org:service:Hosts:1", "/upnp/control/hosts");
const DEVICE_INFO: (&str, &str) = ("urn:dslforum-org:service:DeviceInfo:1", "/upnp/control/deviceinfo");
const WAN_IFC: (&str, &str) = ("urn:dslforum-org:service:WANCommonInterfaceConfig:1", "/upnp/control/wancommonifconfig1");
const LAN_SECURITY: (&str, &str) = ("urn:dslforum-org:service:LANConfigSecurity:1", "/upnp/control/lanconfigsecurity");
/// Hosts read one by one at most (each is a request).
const MAX_HOSTS: usize = 256;

// ------------------------------------------------------------------ XML

/// Text of the first `<name>…</name>` (namespace prefixes on the tag are allowed).
pub fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(i) = xml[from..].find('<').map(|i| i + from) {
        let rest = &xml[i + 1..];
        let end = rest.find('>')?;
        let head = &rest[..end];
        let tag_name = head.split_whitespace().next().unwrap_or_default();
        let local = tag_name.rsplit(':').next().unwrap_or(tag_name);
        if local == name && !head.ends_with('/') && !tag_name.starts_with('/') {
            let body = &rest[end + 1..];
            let close = body.find(&format!("</{tag_name}>")).or_else(|| body.find(&format!("</{name}>")))?;
            return Some(&body[..close]);
        }
        if local == name && head.ends_with('/') {
            return Some("");
        }
        from = i + 1;
    }
    None
}

pub use crate::util::xml_unescape as unescape;

fn text(xml: &str, name: &str) -> Option<String> {
    tag(xml, name).map(|t| unescape(t.trim())).filter(|t| !t.is_empty())
}

pub fn envelope(service: &str, action: &str, args: &[(&str, String)]) -> String {
    let a: String = args.iter().map(|(k, v)| format!("<{k}>{}</{k}>", crate::util::xml_escape(v))).collect();
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/" xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:{action} xmlns:u="{service}">{a}</u:{action}></s:Body></s:Envelope>"#
    )
}

fn host_client(mac: &str, name: Option<String>, ip: Option<String>, active: bool, iface: Option<&str>, guest: bool) -> Option<Client> {
    let mac = norm_mac(mac)?;
    let mut c = Client::new(mac, name.as_deref());
    c.ip = ip;
    c.online = active;
    c.conn = match iface {
        _ if guest => Conn::Guest,
        Some("802.11") => Conn::Wifi,
        Some("Ethernet") | Some("HomePlug") => Conn::Wired,
        _ => Conn::Unknown,
    };
    Some(c)
}

/// The host-list document (`X_AVM-DE_GetHostListPath`) → clients.
pub fn parse_host_list(xml: &str) -> Vec<Client> {
    let mut out = vec![];
    let mut rest = xml;
    while let Some(i) = rest.find("<Item>") {
        let after = &rest[i + 6..];
        let Some(j) = after.find("</Item>") else { break };
        let item = &after[..j];
        rest = &after[j + 7..];
        let name = text(item, "X_AVM-DE_FriendlyName").or_else(|| text(item, "HostName"));
        if let Some(c) = text(item, "MACAddress").and_then(|m| {
            host_client(
                &m,
                name,
                text(item, "IPAddress"),
                text(item, "Active").as_deref() == Some("1"),
                text(item, "InterfaceType").as_deref(),
                text(item, "X_AVM-DE_Guest").as_deref() == Some("1"),
            )
        }) {
            out.push(c);
        }
    }
    out
}

/// `GetGenericHostEntry` response → client.
pub fn parse_generic_entry(xml: &str) -> Option<Client> {
    host_client(
        &text(xml, "NewMACAddress")?,
        text(xml, "NewHostName"),
        text(xml, "NewIPAddress"),
        text(xml, "NewActive").as_deref() == Some("1"),
        text(xml, "NewInterfaceType").as_deref(),
        false,
    )
}

/// `X_AVM-DE_GetUserList` → the user the box itself would suggest (last used).
pub fn pick_user(list_xml: &str) -> Option<String> {
    let doc = unescape(list_xml);
    let mut first = None;
    let mut rest = doc.as_str();
    while let Some(i) = rest.find("<Username") {
        let after = &rest[i..];
        let gt = after.find('>')?;
        let attrs = &after[..gt];
        let end = after.find("</Username>")?;
        let name = after[gt + 1..end].trim().to_owned();
        if attrs.contains(r#"last_user="1""#) && !name.is_empty() {
            return Some(name);
        }
        first = first.or(Some(name).filter(|n| !n.is_empty()));
        rest = &after[end..];
    }
    first
}

// ------------------------------------------------------------------ client

#[derive(Debug, PartialEq)]
enum SoapError {
    Fetch(FetchError),
    /// UPnP fault code (e.g. 713 = index past the end).
    Fault(i64),
}

impl From<FetchError> for SoapError {
    fn from(e: FetchError) -> Self {
        SoapError::Fetch(e)
    }
}

fn fault_to_fetch(code: i64) -> FetchError {
    match code {
        606 => FetchError::Auth("the FRITZ!Box user lacks the rights for this; give it \"FRITZ!Box settings\" (System → FRITZ!Box Users)".into()),
        866..=868 => FetchError::Auth("the FRITZ!Box wants this confirmed on the box (two-factor); turn that off for this user or confirm it".into()),
        c => FetchError::Other(format!("FRITZ!Box error {c}")),
    }
}

pub struct Fritz {
    http: reqwest::Client,
    base: String,
    user: Mutex<String>,
    password: String,
    challenge: Mutex<Option<(DigestChallenge, u32)>>,
    /// The host-list document works (false after the box said the action is
    /// unsupported or not allowed: read hosts one by one).
    use_list: AtomicBool,
    /// When the list path was given up (retried every [`LIST_RETRY`]).
    list_off_at: Mutex<Option<std::time::Instant>>,
}

/// After a downgrade to one-by-one reads, try the host-list document again this often
/// (the user may have granted the rights since).
const LIST_RETRY: Duration = Duration::from_secs(3600);

/// SOAP faults that mean the host-list action is not available to this user /
/// firmware: 401 invalid action, 602 optional action not implemented, 606 not authorized.
fn list_unsupported(e: &SoapError) -> bool {
    matches!(e, SoapError::Fault(401 | 602 | 606))
}

impl std::fmt::Debug for Fritz {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fritz").field("base", &self.base).field("user", &*self.user.lock()).finish_non_exhaustive()
    }
}

fn net_err(e: reqwest::Error) -> FetchError {
    if e.is_timeout() {
        FetchError::Unreachable("timed out".into())
    } else if e.is_connect() {
        FetchError::Unreachable("cannot connect (is TR-064 on? Home Network → Network → Network Settings → \"Allow access for applications\")".into())
    } else {
        FetchError::Unreachable(e.without_url().to_string())
    }
}

impl Fritz {
    pub fn new(base: &str, user: &str, password: &str, timeout: Duration) -> Self {
        let http =
            crate::integrations::http_client(reqwest::Client::builder().timeout(timeout).connect_timeout(timeout.min(Duration::from_secs(5))), Some(timeout));
        Self {
            http,
            base: base.trim_end_matches('/').to_owned(),
            user: Mutex::new(user.to_owned()),
            password: password.to_owned(),
            challenge: Mutex::new(None),
            use_list: AtomicBool::new(true),
            list_off_at: Mutex::new(None),
        }
    }

    /// Send a request, answering the digest challenge (cached; renewed once on 401).
    async fn send(&self, method: reqwest::Method, path: &str, soap: Option<(&str, String)>) -> Result<(StatusCode, String), FetchError> {
        let mut fresh = false;
        for _ in 0..3 {
            let mut req = self.http.request(method.clone(), format!("{}{path}", self.base));
            if let Some((action, body)) = &soap {
                req = req.header(header::CONTENT_TYPE, r#"text/xml; charset="utf-8""#).header("SOAPACTION", *action).body(body.clone());
            }
            let auth = {
                let mut ch = self.challenge.lock();
                ch.as_mut().map(|(c, nc)| {
                    *nc += 1;
                    c.respond(method.as_str(), path, &self.user.lock(), &self.password, *nc, &cnonce())
                })
            };
            if let Some(a) = auth {
                req = req.header(header::AUTHORIZATION, a);
            }
            let r = req.send().await.map_err(net_err)?;
            let status = r.status();
            if status == StatusCode::UNAUTHORIZED {
                if fresh {
                    // Answered a brand-new challenge and still refused: wrong credentials.
                    rp::login_done(&self.base, true);
                    *self.challenge.lock() = None;
                    return Err(FetchError::Auth("the FRITZ!Box rejected the username or password".into()));
                }
                let ch = r.headers().get_all(header::WWW_AUTHENTICATE).iter().filter_map(|v| v.to_str().ok()).find_map(DigestChallenge::parse);
                let Some(ch) = ch else { return Err(FetchError::Auth("the FRITZ!Box asked for a login it did not describe".into())) };
                rp::may_login(&self.base)?;
                *self.challenge.lock() = Some((ch, 0));
                fresh = true;
                continue;
            }
            if fresh {
                rp::login_done(&self.base, false);
            }
            if status == StatusCode::SERVICE_UNAVAILABLE {
                return Err(FetchError::Other("the FRITZ!Box is busy (too many requests); retrying later".into()));
            }
            return Ok((status, r.text().await.unwrap_or_default()));
        }
        Err(FetchError::Auth("the FRITZ!Box rejected the username or password".into()))
    }

    async fn soap(&self, (service, control): (&str, &str), action: &str, args: &[(&str, String)]) -> Result<String, SoapError> {
        let body = envelope(service, action, args);
        let (status, xml) = self.send(reqwest::Method::POST, control, Some((&format!("{service}#{action}"), body))).await?;
        if status.is_success() {
            return Ok(xml);
        }
        if let Some(code) = tag(&xml, "errorCode").and_then(|c| c.trim().parse().ok()) {
            return Err(SoapError::Fault(code));
        }
        Err(SoapError::Fetch(FetchError::Other(format!("FRITZ!Box answered HTTP {}", status.as_u16()))))
    }

    async fn soap_f(&self, svc: (&str, &str), action: &str, args: &[(&str, String)]) -> Result<String, FetchError> {
        self.soap(svc, action, args).await.map_err(|e| match e {
            SoapError::Fetch(f) => f,
            SoapError::Fault(c) => fault_to_fetch(c),
        })
    }

    /// Empty username: ask the box which user to use (no login needed on current FRITZ!OS).
    pub async fn resolve_user(&self) {
        if !self.user.lock().is_empty() {
            return;
        }
        let user = match self.soap(LAN_SECURITY, "X_AVM-DE_GetUserList", &[]).await {
            Ok(xml) => tag(&xml, "NewX_AVM-DE_UserList").and_then(pick_user),
            Err(_) => None,
        };
        *self.user.lock() = user.unwrap_or_else(|| "dslf-config".into());
    }

    pub async fn info(&self) -> Info {
        match self.soap(DEVICE_INFO, "GetInfo", &[]).await {
            Ok(xml) => Info { model: text(&xml, "NewModelName"), hardware: None, firmware: text(&xml, "NewSoftwareVersion") },
            Err(_) => Info::default(),
        }
    }

    async fn host_list(&self) -> Result<Vec<Client>, SoapError> {
        let xml = self.soap(HOSTS, "X_AVM-DE_GetHostListPath", &[]).await?;
        let path = text(&xml, "NewX_AVM-DE_HostListPath").ok_or_else(|| SoapError::Fetch(FetchError::Other("FRITZ!Box sent no host list path".into())))?;
        let path = if path.starts_with('/') { path } else { format!("/{path}") };
        let (status, doc) = self.send(reqwest::Method::GET, &path, None).await?;
        if !status.is_success() {
            return Err(SoapError::Fetch(FetchError::Other(format!("FRITZ!Box host list: HTTP {}", status.as_u16()))));
        }
        Ok(parse_host_list(&doc))
    }

    async fn hosts_one_by_one(&self) -> Result<Vec<Client>, FetchError> {
        let n: usize = text(&self.soap_f(HOSTS, "GetHostNumberOfEntries", &[]).await?, "NewHostNumberOfEntries").and_then(|n| n.parse().ok()).unwrap_or(0);
        let mut out = vec![];
        for i in 0..n.min(MAX_HOSTS) {
            match self.soap(HOSTS, "GetGenericHostEntry", &[("NewIndex", i.to_string())]).await {
                Ok(xml) => out.extend(parse_generic_entry(&xml)),
                // The list shrank while reading it.
                Err(SoapError::Fault(713)) => break,
                Err(SoapError::Fault(c)) => return Err(fault_to_fetch(c)),
                Err(SoapError::Fetch(e)) => return Err(e),
            }
        }
        Ok(out)
    }
}

#[async_trait]
impl Source for Fritz {
    async fn clients(&self) -> Result<Vec<Client>, FetchError> {
        let retry = self.list_off_at.lock().is_some_and(|t| t.elapsed() >= LIST_RETRY);
        if self.use_list.load(Ordering::Relaxed) || retry {
            match self.host_list().await {
                Ok(c) => {
                    if !self.use_list.swap(true, Ordering::Relaxed) {
                        tracing::info!("fritz {}: host list document available again", self.base);
                    }
                    *self.list_off_at.lock() = None;
                    return Ok(c);
                }
                Err(SoapError::Fetch(e @ (FetchError::Unreachable(_) | FetchError::RateLimited(_)))) => return Err(e),
                Err(SoapError::Fetch(FetchError::Auth(m))) if m.contains("username or password") => return Err(FetchError::Auth(m)),
                Err(e) if list_unsupported(&e) => {
                    if self.use_list.swap(false, Ordering::Relaxed) {
                        tracing::info!("fritz {}: host list document not available ({e:?}); reading hosts one by one", self.base);
                    }
                    *self.list_off_at.lock() = Some(std::time::Instant::now());
                }
                // A glitch (busy box, odd answer): one-by-one this time, the document again next poll.
                Err(e) => tracing::debug!("fritz {}: host list failed ({e:?}); one by one this poll", self.base),
            }
        }
        self.hosts_one_by_one().await
    }

    async fn wan_up(&self) -> Option<bool> {
        let xml = self.soap(WAN_IFC, "GetCommonLinkProperties", &[]).await.ok()?;
        text(&xml, "NewPhysicalLinkStatus").map(|s| s.eq_ignore_ascii_case("up"))
    }

    fn has_wan(&self) -> bool {
        true
    }

    fn status(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("user".into(), json!(*self.user.lock()));
        m.insert("host_list".into(), json!(if self.use_list.load(Ordering::Relaxed) { "document" } else { "one by one" }));
        m.insert("login".into(), json!(if self.challenge.lock().is_some() { "ok" } else { "not yet" }));
        m
    }
}

pub struct FritzIntegration;

const META: Meta = Meta::new(
    DOMAIN,
    "FRITZ!Box (presence)",
    "Home/away from a FRITZ!Box's home network list over TR-064. Needs the FRITZ!Box password (and user name, if the box uses user names).",
);

#[async_trait]
impl Integration for FritzIntegration {
    fn meta(&self) -> &Meta {
        &META
    }
    /// FRITZ!Boxes announce themselves over SSDP (as in Home Assistant's `fritz` manifest).
    fn discovery(&self) -> crate::discovery::Matchers {
        let ssdp = vec![crate::discovery::SsdpMatcher {
            st: Some("urn:schemas-upnp-org:device:fritzbox:1".into()),
            unique_id: Some("{host}".into()),
            title: Some("FRITZ!Box ({host})".into()),
            prefill: [("host".to_owned(), "{host}".to_owned())].into_iter().collect(),
            ..Default::default()
        }];
        crate::discovery::Matchers { ssdp, ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        let mut props = Map::new();
        props.insert(
            "host".into(),
            json!({ "type": "string", "title": "FRITZ!Box address", "default": DEFAULT_HOST, "examples": [DEFAULT_HOST, "192.168.178.1"] }),
        );
        props.insert("username".into(), json!({ "type": "string", "title": "User name (leave empty if you sign in with a password only)" }));
        props.insert("password".into(), json!({ "type": "string", "title": "Password", "format": "password" }));
        props.insert("port".into(), json!({ "type": "integer", "title": "TR-064 port", "default": DEFAULT_PORT }));
        rp::common_schema(&mut props);
        json!({ "type": "object", "required": ["password"], "properties": props })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let r = setup_router(ctx).await?;
        rp::spawn_poll_loop(ctx, r);
        Ok(())
    }
}

pub(crate) async fn setup_router(ctx: &mut SetupCtx) -> Result<Arc<Router<Fritz>>> {
    let host = clean_host(&ctx.opt_str("host").unwrap_or_else(|| DEFAULT_HOST.to_owned()))?;
    let password = ctx.opt_str("password").ok_or_else(|| anyhow!("the FRITZ!Box password is required"))?;
    let user = ctx.opt_str("username").unwrap_or_default();
    let port = ctx.opt_f64("port").map(|p| p as u16).unwrap_or(DEFAULT_PORT);
    let timeout = ctx.opt_secs("timeout", 10.0, 1.0, 30.0);
    let base = if host.contains(':') { format!("http://{host}") } else { format!("http://{host}:{port}") };
    let src = Fritz::new(&base, user.trim(), &password, timeout);
    src.resolve_user().await;
    // First contact: rejected credentials fail setup; an unreachable box is retried in the background.
    let info = match src.clients().await {
        Ok(_) => src.info().await,
        Err(e @ FetchError::Auth(_)) | Err(e @ FetchError::RateLimited(_)) => bail!("{e}"),
        Err(e) => {
            tracing::warn!("fritz {host}: {e}; retrying in the background");
            Info::default()
        }
    };
    Ok(rp::build(ctx, BRAND, host, src, info))
}

#[cfg(test)]
mod tests {
    //! A mock FRITZ!Box on 127.0.0.1 with digest auth (never a real box).
    use super::*;
    use crate::integrations::router_presence::testkit::{ctx, hub, serve};
    use axum::extract::{Request, State as AxState};
    use axum::response::{IntoResponse, Response};

    const PHONE: &str = "02:00:5e:10:00:01";
    const TV: &str = "00:00:5e:00:53:02";
    const USER: &str = "fritz1234";
    const PASS: &str = "fake-pass";

    struct Mock {
        /// Grants the host-list document (needs "FRITZ!Box settings").
        rights: bool,
        hosts: Vec<(String, String, bool, &'static str)>,
        auth_fails: u32,
        requests: Vec<String>,
        /// The host-list document fails (HTTP 500) this many more times.
        list_glitches: u32,
    }
    type M = Arc<Mutex<Mock>>;

    fn soap_reply(action: &str, inner: &str) -> Response {
        ([("content-type", "text/xml")], format!(r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:{action}Response xmlns:u="x">{inner}</u:{action}Response></s:Body></s:Envelope>"#)).into_response()
    }
    fn fault(code: i64) -> Response {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("<s:Envelope><s:Body><s:Fault><detail><UPnPError><errorCode>{code}</errorCode></UPnPError></detail></s:Fault></s:Body></s:Envelope>"),
        )
            .into_response()
    }

    fn check_digest(h: &axum::http::HeaderMap, method: &str, uri: &str) -> bool {
        let Some(a) = h.get("authorization").and_then(|v| v.to_str().ok()) else { return false };
        let p = crate::integrations::digest::parse_params(a.trim_start_matches("Digest "));
        let g = |k: &str| p.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone()).unwrap_or_default();
        let ch = DigestChallenge { realm: "F!Box SOAP-Auth".into(), nonce: "n0nce".into(), opaque: None, algorithm: "MD5".into(), qop: Some("auth".into()) };
        let nc: u32 = u32::from_str_radix(&g("nc"), 16).unwrap_or(0);
        let expect = ch.respond(method, uri, USER, PASS, nc, &g("cnonce"));
        g("username") == USER && expect.contains(&format!("response=\"{}\"", g("response")))
    }

    async fn handle(AxState(m): AxState<M>, req: Request) -> Response {
        let path = req.uri().path().to_owned();
        // Digest signs the full request URI, query included.
        let uri = req.uri().path_and_query().map(|p| p.as_str().to_owned()).unwrap_or_else(|| path.clone());
        let method = req.method().as_str().to_owned();
        let h = req.headers().clone();
        let action = h.get("soapaction").and_then(|v| v.to_str().ok()).unwrap_or_default().rsplit('#').next().unwrap_or_default().to_owned();
        let body = String::from_utf8(axum::body::to_bytes(req.into_body(), 64 * 1024).await.unwrap().to_vec()).unwrap();
        let mut s = m.lock();
        s.requests.push(if action.is_empty() { path.clone() } else { action.clone() });
        if action == "X_AVM-DE_GetUserList" {
            return soap_reply(
                &action,
                &format!(
                    r#"<NewX_AVM-DE_UserList>&lt;List&gt;&lt;Username last_user="0"&gt;other&lt;/Username&gt;&lt;Username last_user="1"&gt;{USER}&lt;/Username&gt;&lt;/List&gt;</NewX_AVM-DE_UserList>"#
                ),
            );
        }
        if !check_digest(&h, &method, &uri) {
            if h.contains_key("authorization") {
                s.auth_fails += 1;
            }
            return (StatusCode::UNAUTHORIZED, [("www-authenticate", r#"Digest realm="F!Box SOAP-Auth", nonce="n0nce", algorithm=MD5, qop="auth""#)])
                .into_response();
        }
        let item = |i: usize, (mac, name, active, iface): &(String, String, bool, &str)| {
            format!("<Item><Index>{i}</Index><IPAddress>192.168.178.{}</IPAddress><MACAddress>{}</MACAddress><Active>{}</Active><HostName>{}</HostName><InterfaceType>{iface}</InterfaceType><X_AVM-DE_Guest>0</X_AVM-DE_Guest></Item>", 20 + i, mac.to_uppercase(), *active as u8, name)
        };
        match (path.as_str(), action.as_str()) {
            ("/upnp/control/hosts", "X_AVM-DE_GetHostListPath") if s.rights => {
                soap_reply(&action, "<NewX_AVM-DE_HostListPath>/devicehostlist.lua?sid=abc</NewX_AVM-DE_HostListPath>")
            }
            ("/upnp/control/hosts", "X_AVM-DE_GetHostListPath") => fault(606),
            ("/devicehostlist.lua", _) if s.list_glitches > 0 => {
                s.list_glitches -= 1;
                (StatusCode::INTERNAL_SERVER_ERROR, "busy").into_response()
            }
            ("/devicehostlist.lua", _) => format!("<List>{}</List>", s.hosts.iter().enumerate().map(|(i, x)| item(i, x)).collect::<String>()).into_response(),
            ("/upnp/control/hosts", "GetHostNumberOfEntries") => {
                soap_reply(&action, &format!("<NewHostNumberOfEntries>{}</NewHostNumberOfEntries>", s.hosts.len()))
            }
            ("/upnp/control/hosts", "GetGenericHostEntry") => {
                let i: usize = tag(&body, "NewIndex").and_then(|v| v.parse().ok()).unwrap_or(0);
                match s.hosts.get(i) {
                    Some((mac, name, active, iface)) => soap_reply(&action, &format!("<NewIPAddress>192.168.178.{}</NewIPAddress><NewAddressSource>DHCP</NewAddressSource><NewLeaseTimeRemaining>0</NewLeaseTimeRemaining><NewMACAddress>{}</NewMACAddress><NewInterfaceType>{iface}</NewInterfaceType><NewActive>{}</NewActive><NewHostName>{}</NewHostName>", 20 + i, mac.to_uppercase(), *active as u8, name)),
                    None => fault(713),
                }
            }
            ("/upnp/control/deviceinfo", "GetInfo") => {
                soap_reply(&action, "<NewModelName>FRITZ!Box 7590</NewModelName><NewSoftwareVersion>154.07.57</NewSoftwareVersion>")
            }
            ("/upnp/control/wancommonifconfig1", "GetCommonLinkProperties") => soap_reply(&action, "<NewPhysicalLinkStatus>Up</NewPhysicalLinkStatus>"),
            _ => fault(401),
        }
    }

    async fn start(rights: bool) -> (M, String) {
        let hosts = vec![(PHONE.to_owned(), "Annas-iPhone".to_owned(), true, "802.11"), (TV.to_owned(), "LG &amp; TV".to_owned(), false, "Ethernet")];
        let m = Arc::new(Mutex::new(Mock { rights, hosts, auth_fails: 0, requests: vec![], list_glitches: 0 }));
        let host = serve(axum::Router::new().fallback(handle).with_state(m.clone())).await;
        (m, host)
    }

    #[test]
    fn parses_tr064_answers() {
        let doc = "<List><Item><MACAddress>02:00:5E:10:00:01</MACAddress><IPAddress>192.168.178.20</IPAddress><Active>1</Active><HostName>iPhone</HostName><InterfaceType>802.11</InterfaceType><X_AVM-DE_FriendlyName>Anna &amp; phone</X_AVM-DE_FriendlyName></Item><Item><MACAddress></MACAddress></Item></List>";
        let c = parse_host_list(doc);
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].mac.as_str(), c[0].name.as_str(), c[0].online, c[0].conn), (PHONE, "Anna & phone", true, Conn::Wifi));
        assert_eq!(tag(r#"<s:Body><u:XResponse xmlns:u="x"><NewActive>0</NewActive></u:XResponse>"#, "XResponse").map(|t| t.contains("NewActive")), Some(true));
        assert_eq!(pick_user(r#"&lt;List&gt;&lt;Username last_user="1"&gt;fritz9&lt;/Username&gt;&lt;/List&gt;"#).as_deref(), Some("fritz9"));
        let reply = r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:X_AVM-DE_GetUserListResponse xmlns:u="x"><NewX_AVM-DE_UserList>&lt;List&gt;&lt;Username last_user="1"&gt;fritz1234&lt;/Username&gt;&lt;/List&gt;</NewX_AVM-DE_UserList></u:X_AVM-DE_GetUserListResponse></s:Body></s:Envelope>"#;
        assert_eq!(tag(reply, "NewX_AVM-DE_UserList").and_then(pick_user).as_deref(), Some("fritz1234"));
        assert!(
            envelope("urn:x", "GetGenericHostEntry", &[("NewIndex", "3".into())]).contains("<u:GetGenericHostEntry xmlns:u=\"urn:x\"><NewIndex>3</NewIndex>")
        );
    }

    #[test]
    fn discovered_over_ssdp() {
        use crate::discovery::matchers::{match_ssdp, Owner, SsdpRecord};
        let owners = vec![(Owner { domain: DOMAIN.into(), name: "FRITZ!Box".into(), kind: "builtin" }, FritzIntegration.discovery())];
        let mut rec = SsdpRecord { host: "192.168.178.1".into(), ..Default::default() };
        rec.headers.insert("st".into(), "urn:schemas-upnp-org:device:fritzbox:1".into());
        let f = match_ssdp(&owners, &rec, std::time::Duration::from_secs(60));
        assert_eq!(f[0].options["host"], "192.168.178.1");
    }

    #[tokio::test]
    async fn host_list_with_digest_auth_and_auto_user() {
        let (m, host) = start(true).await;
        let (h, _d) = hub();
        let mut c = ctx(&h, DOMAIN, json!({"host": host, "password": PASS, "track": format!("{PHONE}=Anna, {TV}=TV")}));
        let rt = setup_router(&mut c).await.unwrap();
        assert_eq!(rt.status()["user"], USER, "picked the box's last-used user");
        assert_eq!(rt.info.lock().model.as_deref(), Some("FRITZ!Box 7590"));
        rt.poll().await.unwrap();
        assert_eq!(h.states.get("device_tracker.anna").unwrap().state, "home");
        assert_eq!(h.states.get("device_tracker.anna").unwrap().attributes["connection"], "Wi-Fi");
        assert_eq!(h.states.get("device_tracker.tv").unwrap().state, "not_home", "inactive in the host list");
        assert_eq!(h.states.get("binary_sensor.router_internet").unwrap().state, "on");
        let n = m.lock().requests.iter().filter(|r| r.as_str() == "GetGenericHostEntry").count();
        assert_eq!(n, 0, "one document, no per-host requests");
        assert!(!format!("{:?} {}", rt.source, rt.status()).contains(PASS));
    }

    #[tokio::test]
    async fn without_rights_reads_hosts_one_by_one() {
        let (m, host) = start(false).await;
        let (h, _d) = hub();
        let mut c = ctx(&h, DOMAIN, json!({"host": host, "username": USER, "password": PASS, "track": PHONE, "router_sensors": false}));
        let rt = setup_router(&mut c).await.unwrap();
        rt.poll().await.unwrap();
        assert_eq!(rt.status()["host_list"], "one by one");
        let r = rt.list_clients("all").await.unwrap();
        assert_eq!(r["total"], 2);
        assert_eq!(r["clients"].as_array().unwrap().iter().find(|c| c["mac"] == TV).unwrap()["name"], "LG & TV");
        assert!(m.lock().requests.iter().filter(|r| r.as_str() == "GetGenericHostEntry").count() >= 2);
    }

    #[tokio::test]
    async fn host_list_glitch_does_not_downgrade_for_good() {
        let (m, host) = start(true).await;
        let (h, _d) = hub();
        let mut c = ctx(&h, DOMAIN, json!({"host": host, "username": USER, "password": PASS, "track": format!("{PHONE}=Anna"), "router_sensors": false}));
        let rt = setup_router(&mut c).await.unwrap();
        m.lock().list_glitches = 1;
        rt.poll().await.unwrap();
        assert_eq!(h.states.get("device_tracker.anna").map(|s| s.state).as_deref(), Some("home"));
        assert_eq!(rt.status()["host_list"], "document", "a transient failure keeps the document path");
        let before = m.lock().requests.iter().filter(|r| r.as_str() == "GetGenericHostEntry").count();
        assert!(before >= 2, "fell back to one-by-one for that poll");
        rt.poll().await.unwrap();
        let after = m.lock().requests.iter().filter(|r| r.as_str() == "GetGenericHostEntry").count();
        assert_eq!(after, before, "next poll uses the document again");
    }

    #[tokio::test]
    async fn wrong_password_fails_setup() {
        let (m, host) = start(true).await;
        let (h, _d) = hub();
        let mut c = ctx(&h, DOMAIN, json!({"host": host, "username": USER, "password": "nope-fake"}));
        let e = setup_router(&mut c).await.err().unwrap().to_string();
        assert!(e.contains("rejected the username or password"), "{e}");
        assert_eq!(m.lock().auth_fails, 1, "no retry storm against the box");
    }
}
