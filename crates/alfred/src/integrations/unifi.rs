//! UniFi Network presence: home/away from the controller's connected-client
//! list. Works with UniFi OS consoles (UDM, UCG, UDR, Cloud Key Gen2+) and the
//! classic self-hosted controller (port 8443), signed in with a local
//! account, or with an API key on UniFi OS (Network → Settings → Control
//! Plane → Integrations). Tracking, sensors and services: [`super::router_presence`].
//!
//! Wire format (from aiounifi, the library behind Home Assistant's UniFi
//! integration): `GET /` tells UniFi OS (200, no `<base href="/manage/">`)
//! from classic; login `POST /api/auth/login` (UniFi OS) or `/api/login`
//! with `{username, password, rememberMe}`; then the session cookie and the
//! `x-csrf-token` header go with every request; clients at
//! `[/proxy/network]/api/s/{site}/stat/sta` → `{meta:{rc}, data:[…]}`.
//! API key: `X-API-KEY` on `/proxy/network/integration/v1/sites[/{id}/clients]`.

use super::router_presence::{self as rp, Brand, Client, Conn, FetchError, Info, Router, Source};
use super::tvcommon::{clean_host, norm_mac};
use super::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use reqwest::{header, StatusCode};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

pub const DOMAIN: &str = "unifi";
const BRAND: Brand = Brand {
    domain: DOMAIN,
    label: "UniFi controller",
    manufacturer: "Ubiquiti",
    note: "Names are the ones set in UniFi (Client → name), else the device's host name.",
};
const MAX_PAGES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    /// UniFi OS console: `/api/auth/login`, Network app under `/proxy/network`.
    UnifiOs,
    /// Self-hosted Network application.
    Classic,
    /// UniFi OS integration API with an API key.
    ApiKey,
}

impl Flavor {
    fn label(self) -> &'static str {
        match self {
            Flavor::UnifiOs => "UniFi OS",
            Flavor::Classic => "classic controller",
            Flavor::ApiKey => "API key",
        }
    }
}

#[derive(Clone)]
struct Session {
    cookie: String,
    csrf: Option<String>,
}

pub struct Unifi {
    http: reqwest::Client,
    base: String,
    site: String,
    username: String,
    password: String,
    api_key: Option<String>,
    flavor: Mutex<Option<Flavor>>,
    session: Mutex<Option<Session>>,
    site_id: Mutex<Option<String>>,
}

impl std::fmt::Debug for Unifi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Unifi")
            .field("base", &self.base)
            .field("site", &self.site)
            .field("flavor", &*self.flavor.lock())
            .field("logged_in", &self.session.lock().is_some())
            .finish_non_exhaustive()
    }
}

fn net_err(e: reqwest::Error) -> FetchError {
    if e.is_timeout() {
        FetchError::Unreachable("timed out".into())
    } else if e.is_connect() {
        FetchError::Unreachable("cannot connect".into())
    } else {
        FetchError::Unreachable(e.without_url().to_string())
    }
}

/// `Set-Cookie` headers → one `Cookie` header value (name=value pairs only).
fn cookies(h: &header::HeaderMap) -> String {
    h.get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|v| v.split(';').next())
        .map(str::trim)
        .filter(|c| c.contains('='))
        .collect::<Vec<_>>()
        .join("; ")
}

/// UniFi OS when the root page answers 200 without the classic controller's base href.
pub fn is_unifi_os(status: u16, body: &str) -> bool {
    status == 200 && !body.contains(r#"<base href="/manage/">"#)
}

/// `stat/sta` → clients. `last_seen` (unix s) becomes the client's seen time.
pub fn parse_sta(v: &Value) -> Result<Vec<Client>, FetchError> {
    let rc = v.pointer("/meta/rc").and_then(Value::as_str).unwrap_or("ok");
    if rc != "ok" {
        let msg = v.pointer("/meta/msg").and_then(Value::as_str).unwrap_or("error");
        return Err(match msg {
            "api.err.LoginRequired" => FetchError::Auth("session expired".into()),
            "api.err.NoPermission" => FetchError::Other("this UniFi account may not read clients; give it at least view access to the Network app".into()),
            m => FetchError::Other(format!("UniFi error: {m}")),
        });
    }
    let list = v.get("data").and_then(Value::as_array).ok_or_else(|| FetchError::Other("unexpected UniFi answer (no data list)".into()))?;
    let mut out = vec![];
    for d in list {
        let s = |k: &str| d.get(k).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty());
        let Some(mac) = s("mac").and_then(norm_mac) else { continue };
        let mut c = Client::new(mac, s("name").or(s("hostname")));
        c.ip = s("ip").map(str::to_owned);
        c.conn = if d.get("is_wired").and_then(Value::as_bool) == Some(true) {
            Conn::Wired
        } else if d.get("is_guest").and_then(Value::as_bool) == Some(true) {
            Conn::Guest
        } else {
            match s("radio") {
                Some("ng") => Conn::Wifi24,
                Some("na") => Conn::Wifi5,
                Some("6e") => Conn::Wifi6,
                _ => Conn::Wifi,
            }
        };
        // `signal` is dBm (negative); `rssi` is a positive quality figure.
        c.signal = d.get("signal").and_then(Value::as_i64);
        c.connected_s = d.get("uptime").and_then(Value::as_u64);
        c.seen_at = d.get("last_seen").and_then(Value::as_i64).and_then(|t| DateTime::<Utc>::from_timestamp(t, 0));
        out.push(c);
    }
    Ok(out)
}

/// Integration API `…/clients` page → (clients, totalCount).
pub fn parse_integration_clients(v: &Value) -> (Vec<Client>, usize) {
    let mut out = vec![];
    for d in v.get("data").and_then(Value::as_array).into_iter().flatten() {
        let s = |k: &str| d.get(k).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty());
        let Some(mac) = s("macAddress").and_then(norm_mac) else { continue };
        let mut c = Client::new(mac, s("name"));
        c.ip = s("ipAddress").map(str::to_owned);
        c.conn = match s("type") {
            Some("WIRED") => Conn::Wired,
            Some("WIRELESS") => Conn::Wifi,
            _ => Conn::Unknown,
        };
        out.push(c);
    }
    let total = v.get("totalCount").and_then(Value::as_u64).unwrap_or(out.len() as u64) as usize;
    (out, total)
}

impl Unifi {
    pub fn new(host: &str, site: &str, username: &str, password: &str, api_key: Option<String>, verify_ssl: bool, timeout: Duration) -> Self {
        let http = crate::integrations::http_client(
            reqwest::Client::builder()
                .timeout(timeout)
                .connect_timeout(timeout.min(Duration::from_secs(5)))
                // Consoles ship a self-signed certificate; turn verification on in the options when yours has a real one.
                .danger_accept_invalid_certs(!verify_ssl)
                .redirect(reqwest::redirect::Policy::none()),
            Some(timeout),
        );
        let base = if host.starts_with("http://") || host.starts_with("https://") { host.trim_end_matches('/').to_owned() } else { format!("https://{host}") };
        Self {
            http,
            base,
            site: site.to_owned(),
            username: username.to_owned(),
            password: password.to_owned(),
            api_key,
            flavor: Mutex::new(None),
            session: Mutex::new(None),
            site_id: Mutex::new(None),
        }
    }

    fn flavor(&self) -> Option<Flavor> {
        *self.flavor.lock()
    }

    async fn detect(&self) -> Result<Flavor, FetchError> {
        if self.api_key.is_some() {
            *self.flavor.lock() = Some(Flavor::ApiKey);
            return Ok(Flavor::ApiKey);
        }
        if let Some(f) = self.flavor() {
            return Ok(f);
        }
        let r = self.http.get(format!("{}/", self.base)).send().await.map_err(net_err)?;
        let status = r.status().as_u16();
        let body = r.text().await.unwrap_or_default();
        let f = if is_unifi_os(status, &body) { Flavor::UnifiOs } else { Flavor::Classic };
        *self.flavor.lock() = Some(f);
        Ok(f)
    }

    /// Sign in with the local account (counts against the shared login budget).
    pub async fn login(&self) -> Result<(), FetchError> {
        let flavor = self.detect().await?;
        if flavor == Flavor::ApiKey {
            return Ok(());
        }
        rp::may_login(&self.base)?;
        let path = if flavor == Flavor::UnifiOs { "/api/auth/login" } else { "/api/login" };
        // A stale cookie sent without its CSRF token fails the login: start clean.
        *self.session.lock() = None;
        let r = self
            .http
            .post(format!("{}{path}", self.base))
            .json(&json!({ "username": self.username, "password": self.password, "rememberMe": true }))
            .send()
            .await
            .map_err(net_err)?;
        let status = r.status();
        let headers = r.headers().clone();
        let body: Value = r.json().await.unwrap_or(Value::Null);
        let msg = body.pointer("/meta/msg").and_then(Value::as_str).unwrap_or_default();
        if status.as_u16() == 499 || msg == "api.err.Ubic2faTokenRequired" {
            rp::login_done(&self.base, true);
            return Err(FetchError::Auth("this UniFi account uses two-step sign-in; make a local account without it for Alfred (or use an API key)".into()));
        }
        match status {
            s if s.is_success() => {
                let cookie = cookies(&headers);
                if cookie.is_empty() {
                    return Err(FetchError::Other("UniFi accepted the login but sent no session cookie".into()));
                }
                let csrf = headers.get("x-csrf-token").and_then(|v| v.to_str().ok()).map(str::to_owned);
                *self.session.lock() = Some(Session { cookie, csrf });
                rp::login_done(&self.base, false);
                Ok(())
            }
            StatusCode::TOO_MANY_REQUESTS => Err(FetchError::RateLimited(300)),
            StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                rp::login_done(&self.base, true);
                Err(FetchError::Auth("the UniFi controller rejected the username or password".into()))
            }
            s => Err(FetchError::Other(format!("UniFi login failed: HTTP {}", s.as_u16()))),
        }
    }

    /// GET a JSON document with the session (or API key); one re-login on an expired session.
    async fn get(&self, path: &str) -> Result<Value, FetchError> {
        for attempt in 0..2 {
            let mut req = self.http.get(format!("{}{path}", self.base)).header(header::ACCEPT, "application/json");
            if let Some(k) = &self.api_key {
                req = req.header("X-API-KEY", k);
            } else {
                if self.session.lock().is_none() {
                    self.login().await?;
                }
                let Some(sess) = self.session.lock().clone() else { return Err(FetchError::Other("not signed in".into())) };
                req = req.header(header::COOKIE, sess.cookie);
                if let Some(c) = sess.csrf {
                    req = req.header("x-csrf-token", c);
                }
            }
            let r = req.send().await.map_err(net_err)?;
            let status = r.status();
            if let Some(c) = r.headers().get("x-updated-csrf-token").and_then(|v| v.to_str().ok()) {
                if let Some(s) = self.session.lock().as_mut() {
                    s.csrf = Some(c.to_owned());
                }
            }
            match status {
                StatusCode::UNAUTHORIZED if self.api_key.is_some() => return Err(FetchError::Auth("UniFi rejected the API key".into())),
                StatusCode::UNAUTHORIZED if attempt == 0 => {
                    *self.session.lock() = None;
                    continue;
                }
                StatusCode::UNAUTHORIZED => return Err(FetchError::Auth("the UniFi session keeps expiring; check the account".into())),
                StatusCode::FORBIDDEN => {
                    return Err(FetchError::Other("this UniFi account may not read clients; give it at least view access to the Network app".into()))
                }
                StatusCode::TOO_MANY_REQUESTS => {
                    let wait = r.headers().get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(300);
                    return Err(FetchError::RateLimited(wait));
                }
                StatusCode::NOT_FOUND => {
                    return Err(FetchError::Other(format!("UniFi has no {path}: check the site name (Settings → Site, usually \"default\")")))
                }
                s if !s.is_success() => return Err(FetchError::Other(format!("UniFi answered HTTP {}", s.as_u16()))),
                _ => {}
            }
            let v: Value = r.json().await.map_err(|_| FetchError::Other("unexpected UniFi answer (not JSON)".into()))?;
            if attempt == 0 && v.pointer("/meta/msg").and_then(Value::as_str) == Some("api.err.LoginRequired") {
                *self.session.lock() = None;
                continue;
            }
            return Ok(v);
        }
        Err(FetchError::Auth("the UniFi session keeps expiring; check the account".into()))
    }

    async fn integration_site(&self) -> Result<String, FetchError> {
        if let Some(id) = self.site_id.lock().clone() {
            return Ok(id);
        }
        let v = self.get("/proxy/network/integration/v1/sites").await?;
        let sites = v.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
        let pick = sites
            .iter()
            .find(|s| [s.get("internalReference"), s.get("name")].into_iter().flatten().any(|n| n.as_str().is_some_and(|n| n.eq_ignore_ascii_case(&self.site))))
            .or_else(|| sites.first())
            .and_then(|s| s.get("id").and_then(Value::as_str))
            .ok_or_else(|| FetchError::Other("the UniFi API key sees no sites".into()))?
            .to_owned();
        *self.site_id.lock() = Some(pick.clone());
        Ok(pick)
    }
}

#[async_trait]
impl Source for Unifi {
    async fn clients(&self) -> Result<Vec<Client>, FetchError> {
        match self.detect().await? {
            Flavor::ApiKey => {
                let site = self.integration_site().await?;
                let mut all = vec![];
                for _ in 0..MAX_PAGES {
                    // The console may return fewer than asked: continue from what arrived.
                    let v = self.get(&format!("/proxy/network/integration/v1/sites/{site}/clients?offset={}&limit=200", all.len())).await?;
                    let (mut cs, total) = parse_integration_clients(&v);
                    let n = cs.len();
                    all.append(&mut cs);
                    if n == 0 || all.len() >= total {
                        break;
                    }
                }
                Ok(all)
            }
            f => {
                let prefix = if f == Flavor::UnifiOs { "/proxy/network" } else { "" };
                let v = self.get(&format!("{prefix}/api/s/{}/stat/sta", self.site)).await?;
                parse_sta(&v)
            }
        }
    }

    fn status(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("api".into(), json!(self.flavor().map(Flavor::label)));
        m.insert("site".into(), json!(self.site));
        m.insert(
            "login".into(),
            json!(if self.api_key.is_some() {
                "api_key"
            } else if self.session.lock().is_some() {
                "ok"
            } else {
                "logged_out"
            }),
        );
        m
    }
}

pub struct UnifiIntegration;

const META: Meta = Meta::new(
    DOMAIN,
    "UniFi Network (presence)",
    "Home/away from a UniFi console or controller's connected clients (UDM, UCG, Cloud Key, self-hosted). Needs a local UniFi account or an API key.",
);

#[async_trait]
impl Integration for UnifiIntegration {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        let mut props = Map::new();
        props.insert("host".into(), json!({ "type": "string", "title": "Console or controller address (add :8443 for a self-hosted controller)", "examples": ["192.168.1.1", "unifi.local:8443"] }));
        props.insert("username".into(), json!({ "type": "string", "title": "Local UniFi account (not your Ubiquiti cloud login)" }));
        props.insert("password".into(), json!({ "type": "string", "title": "Password", "format": "password" }));
        props.insert(
            "api_key".into(),
            json!({ "type": "string", "title": "Or an API key (UniFi OS: Network → Settings → Control Plane → Integrations)", "format": "password" }),
        );
        props.insert("site".into(), json!({ "type": "string", "title": "Site", "default": "default" }));
        props.insert(
            "verify_ssl".into(),
            json!({ "type": "boolean", "title": "Check the console's HTTPS certificate (off for the usual self-signed one)", "default": false }),
        );
        rp::common_schema(&mut props);
        json!({ "type": "object", "required": ["host"], "properties": props })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let r = setup_router(ctx).await?;
        rp::spawn_poll_loop(ctx, r);
        Ok(())
    }
}

pub(crate) async fn setup_router(ctx: &mut SetupCtx) -> Result<Arc<Router<Unifi>>> {
    let host = clean_host(&ctx.opt_str("host").ok_or_else(|| anyhow!("the console or controller address is required"))?)?;
    let api_key = ctx.opt_str("api_key").filter(|k| !k.trim().is_empty());
    let username = ctx.opt_str("username").unwrap_or_default();
    let password = ctx.opt_str("password").unwrap_or_default();
    if api_key.is_none() && (username.is_empty() || password.is_empty()) {
        bail!("enter a local UniFi account and password, or an API key");
    }
    let site = ctx.opt_str("site").filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "default".into());
    let timeout = ctx.opt_secs("timeout", 10.0, 1.0, 30.0);
    // Tests reach the mock over plain HTTP.
    let host_url = if ctx.opt_bool("insecure_http").unwrap_or(false) { format!("http://{host}") } else { host.clone() };
    let src = Unifi::new(&host_url, &site, &username, &password, api_key, ctx.opt_bool("verify_ssl").unwrap_or(false), timeout);
    // First contact: rejected credentials fail setup; an unreachable console is retried in the background.
    rp::first_login(src.login().await, "unifi", &host)?;
    let info = Info { model: src.flavor().map(|f| format!("UniFi Network ({})", f.label())), ..Default::default() };
    Ok(rp::build(ctx, BRAND, host, src, info))
}

#[cfg(test)]
mod tests {
    //! Mock UniFi controllers on 127.0.0.1 (never a real console).
    use super::*;
    use crate::integrations::router_presence::testkit::{ctx, hub, serve};
    use axum::extract::{Request, State as AxState};
    use axum::http::Method;
    use axum::response::{IntoResponse, Response};
    use axum::Json;

    const PHONE: &str = "02:00:5e:10:00:01";
    const TV: &str = "00:00:5e:00:53:02";

    fn sta(now: i64) -> Value {
        json!({"meta": {"rc": "ok"}, "data": [
            {"mac": "02:00:5E:10:00:01", "hostname": "Annas-iPhone", "name": "Anna's iPhone", "ip": "192.168.1.20", "is_wired": false, "radio": "na", "signal": -61, "rssi": 35, "last_seen": now - 20, "uptime": 3600, "essid": "Home"},
            {"mac": TV, "hostname": "LG-TV", "ip": "192.168.1.30", "is_wired": true, "last_seen": now},
            {"hostname": "no-mac"}
        ]})
    }

    struct Mock {
        os: bool,
        logins: Vec<bool>,
        session: Option<String>,
        clients: Value,
        key: Option<String>,
    }
    type M = Arc<Mutex<Mock>>;

    async fn handle(AxState(m): AxState<M>, req: Request) -> Response {
        let path = req.uri().path().to_owned();
        let q = req.uri().query().unwrap_or_default().to_owned();
        let h = req.headers().clone();
        let method = req.method().clone();
        let body: Value = axum::body::to_bytes(req.into_body(), 64 * 1024).await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        let mut s = m.lock();
        if path == "/" {
            return if s.os { "<html>unifi os</html>".into_response() } else { (StatusCode::FOUND, r#"<base href="/manage/">"#).into_response() };
        }
        let login = if s.os { "/api/auth/login" } else { "/api/login" };
        if method == Method::POST && path == login {
            let ok = body["username"] == "alfred" && body["password"] == "fake-pass";
            s.logins.push(ok);
            if !ok {
                return if s.os {
                    StatusCode::FORBIDDEN.into_response()
                } else {
                    (StatusCode::BAD_REQUEST, Json(json!({"meta": {"rc": "error", "msg": "api.err.Invalid"}}))).into_response()
                };
            }
            let t = format!("tok{}", s.logins.len());
            s.session = Some(t.clone());
            return ([("set-cookie", format!("TOKEN={t}; Path=/; HttpOnly")), ("x-csrf-token", "csrf1".into())], Json(json!({"meta": {"rc": "ok"}})))
                .into_response();
        }
        if let Some(k) = &s.key {
            if h.get("x-api-key").and_then(|v| v.to_str().ok()) != Some(k) {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            return match path.as_str() {
                "/proxy/network/integration/v1/sites" => {
                    Json(json!({"data": [{"id": "uuid-1", "name": "Default", "internalReference": "default"}]})).into_response()
                }
                "/proxy/network/integration/v1/sites/uuid-1/clients" => {
                    let offset: usize = q.split('&').find_map(|kv| kv.strip_prefix("offset=")).and_then(|v| v.parse().ok()).unwrap_or(0);
                    let all = [
                        json!({"id": "c1", "name": "Pixel 8", "type": "WIRELESS", "macAddress": PHONE, "ipAddress": "192.168.1.20"}),
                        json!({"id": "c2", "name": "NAS", "type": "WIRED", "macAddress": TV}),
                    ];
                    let page: Vec<Value> = all.iter().skip(offset).take(1).cloned().collect();
                    Json(json!({"offset": offset, "limit": 1, "totalCount": 2, "data": page})).into_response()
                }
                _ => StatusCode::NOT_FOUND.into_response(),
            };
        }
        let want = if s.os { "/proxy/network/api/s/default/stat/sta" } else { "/api/s/default/stat/sta" };
        if path != want {
            return StatusCode::NOT_FOUND.into_response();
        }
        let cookie_ok = s.session.as_ref().is_some_and(|t| h.get("cookie").and_then(|v| v.to_str().ok()) == Some(&format!("TOKEN={t}")));
        let csrf_ok = !s.os || h.get("x-csrf-token").and_then(|v| v.to_str().ok()) == Some("csrf1");
        if !cookie_ok || !csrf_ok {
            return if s.os {
                StatusCode::UNAUTHORIZED.into_response()
            } else {
                Json(json!({"meta": {"rc": "error", "msg": "api.err.LoginRequired"}, "data": []})).into_response()
            };
        }
        Json(s.clients.clone()).into_response()
    }

    async fn start(os: bool, key: Option<&str>) -> (M, String) {
        let m = Arc::new(Mutex::new(Mock { os, logins: vec![], session: None, clients: sta(Utc::now().timestamp()), key: key.map(str::to_owned) }));
        let host = serve(axum::Router::new().fallback(handle).with_state(m.clone())).await;
        (m, host)
    }

    #[test]
    fn parses_stat_sta() {
        let now = Utc::now().timestamp();
        let c = parse_sta(&sta(now)).unwrap();
        assert_eq!(c.len(), 2, "entries without a MAC are skipped");
        assert_eq!((c[0].mac.as_str(), c[0].name.as_str(), c[0].conn, c[0].signal), (PHONE, "Anna's iPhone", Conn::Wifi5, Some(-61)));
        assert_eq!(c[0].seen_at.unwrap().timestamp(), now - 20);
        assert_eq!((c[1].name.as_str(), c[1].conn), ("LG-TV", Conn::Wired));
        assert!(matches!(parse_sta(&json!({"meta": {"rc": "error", "msg": "api.err.LoginRequired"}})), Err(FetchError::Auth(_))));
        assert!(is_unifi_os(200, "<html>"));
        assert!(!is_unifi_os(200, r#"<base href="/manage/">"#));
        assert!(!is_unifi_os(302, ""));
    }

    #[tokio::test]
    async fn unifi_os_login_tracks_and_relogs_in() {
        let (m, host) = start(true, None).await;
        let (h, _d) = hub();
        let mut c = ctx(
            &h,
            DOMAIN,
            json!({"host": host, "insecure_http": true, "username": "alfred", "password": "fake-pass", "track": format!("{PHONE}=Anna"), "consider_home": 60}),
        );
        let rt = setup_router(&mut c).await.unwrap();
        assert_eq!(rt.source.flavor(), Some(Flavor::UnifiOs));
        rt.poll().await.unwrap();
        let st = h.states.get("device_tracker.anna").unwrap();
        assert_eq!(st.state, "home");
        assert_eq!(st.attributes["connection"], "5 GHz");
        assert_eq!(st.attributes["signal"], -61);
        assert_eq!(h.states.get("sensor.router_connected_clients").unwrap().state, "2");
        assert!(h.states.get("binary_sensor.router_internet").is_none(), "UniFi has no WAN sensor here");
        // Session rotated on the console: one silent re-login.
        m.lock().session = Some("other".into());
        rt.poll().await.unwrap();
        assert_eq!(m.lock().logins, vec![true, true]);
        let r = h
            .call_service(DOMAIN, "list_clients", Default::default(), json!({"filter": "phones"}).as_object().cloned().unwrap(), crate::core::Context::new())
            .await
            .unwrap()
            .response;
        assert_eq!(r["clients"][0]["mac"], PHONE);
        assert!(!format!("{:?} {}", rt.source, rt.status()).contains("fake-pass"));
    }

    #[tokio::test]
    async fn classic_controller_and_wrong_password() {
        let (m, host) = start(false, None).await;
        let (h, _d) = hub();
        let mut bad = ctx(&h, DOMAIN, json!({"host": host, "insecure_http": true, "username": "alfred", "password": "nope"}));
        let e = setup_router(&mut bad).await.err().unwrap().to_string();
        assert!(e.contains("rejected the username or password"), "{e}");
        let mut c = ctx(&h, DOMAIN, json!({"host": host, "insecure_http": true, "username": "alfred", "password": "fake-pass", "track": TV}));
        let rt = setup_router(&mut c).await.unwrap();
        assert_eq!(rt.source.flavor(), Some(Flavor::Classic));
        rt.poll().await.unwrap();
        // Classic answers 200 + LoginRequired when the session is gone.
        m.lock().session = None;
        rt.poll().await.unwrap();
        assert_eq!(m.lock().logins, vec![false, true, true]);
        let id = h.states.domain("device_tracker")[0].entity_id.clone();
        assert_eq!(h.states.get(&id).unwrap().state, "home");
    }

    #[tokio::test]
    async fn api_key_pages_through_clients() {
        let (_m, host) = start(true, Some("fake-key")).await;
        let (h, _d) = hub();
        let mut c = ctx(&h, DOMAIN, json!({"host": host, "insecure_http": true, "api_key": "fake-key", "track": PHONE}));
        let rt = setup_router(&mut c).await.unwrap();
        rt.poll().await.unwrap();
        let r = rt.list_clients("all").await.unwrap();
        assert_eq!(r["total"], 2, "both pages read");
        assert_eq!(r["clients"][0]["name"], "Pixel 8");
        let id = h.states.domain("device_tracker")[0].entity_id.clone();
        assert_eq!(h.states.get(&id).unwrap().state, "home");
        let mut bad = ctx(&h, DOMAIN, json!({"host": host, "insecure_http": true, "api_key": "wrong-key"}));
        let rt = setup_router(&mut bad).await.unwrap();
        assert!(matches!(rt.poll().await, Err(FetchError::Auth(_))));
    }
}
