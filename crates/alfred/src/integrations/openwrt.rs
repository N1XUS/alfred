//! OpenWrt presence over ubus JSON-RPC (`POST /ubus`, served by
//! uhttpd-mod-ubus, which LuCI installs): Wi-Fi stations associated right now,
//! named from LuCI's host hints / DHCP leases. Wired devices are not seen.
//! Tracking, sensors and services: [`super::router_presence`].
//!
//! Wire format (rpcd, uhttpd, LuCI sources): login
//! `call ["000…0", "session", "login", {username, password}]` → `result:
//! [0, {ubus_rpc_session}]` (`[6]` = wrong password); every call answers
//! `result: [status]` or `[status, data]`, or JSON-RPC error -32002 when the
//! session expired or its ACL forbids the call. Stations: `iwinfo devices` +
//! `iwinfo assoclist {device}` (rpcd-mod-iwinfo), else `hostapd.<iface>
//! get_clients`. Names: `luci-rpc getHostHints`, else `getDHCPLeases`.

use super::router_presence::{self as rp, Brand, Client, Conn, FetchError, Info, Router, Source};
use super::tvcommon::{clean_host, norm_mac};
use super::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

pub const DOMAIN: &str = "openwrt";
pub const DEFAULT_HOST: &str = "192.168.1.1";
const NULL_SESSION: &str = "00000000000000000000000000000000";
const BRAND: Brand = Brand {
    domain: DOMAIN,
    label: "OpenWrt router",
    manufacturer: "OpenWrt",
    note: "Only Wi-Fi devices connected to this router's own radios are seen (not wired ones, not other access points).",
};
const DENIED_HELP: &str = "the OpenWrt user may not read Wi-Fi clients: use root, or give the user LuCI's \"luci-mod-status-index-wifi\" access";

#[derive(Debug, PartialEq)]
enum Ubus {
    /// ubus status code (4 = not found, 6 = permission denied, …).
    Status(i64),
    /// JSON-RPC -32002: expired session or ACL denies the call.
    Denied,
    /// JSON-RPC -32000: object not found (package not installed).
    NoObject,
    Fetch(FetchError),
}

pub struct Openwrt {
    http: reqwest::Client,
    url: String,
    username: String,
    password: String,
    sid: Mutex<Option<String>>,
    /// Which station source works ("iwinfo" | "hostapd"), once known.
    via: Mutex<Option<&'static str>>,
    seq: std::sync::atomic::AtomicU64,
}

impl std::fmt::Debug for Openwrt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Openwrt")
            .field("url", &self.url)
            .field("username", &self.username)
            .field("logged_in", &self.sid.lock().is_some())
            .finish_non_exhaustive()
    }
}

/// Did the connection fail because the router's certificate was refused?
fn bad_certificate(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut next = Some(e);
    while let Some(e) = next {
        if matches!(e.downcast_ref(), Some(rustls::Error::InvalidCertificate(_))) {
            return true;
        }
        // `source()` of an I/O error skips the error it wraps.
        let wrapped = e.downcast_ref::<std::io::Error>().and_then(std::io::Error::get_ref);
        next = match wrapped {
            Some(w) => Some(w),
            None => e.source(),
        };
    }
    false
}

fn net_err(e: reqwest::Error) -> FetchError {
    if bad_certificate(&e) {
        FetchError::Certificate(
            "the router's HTTPS certificate could not be verified. If it is self-signed, turn off the certificate check in this integration's settings".into(),
        )
    } else if e.is_timeout() {
        FetchError::Unreachable("timed out".into())
    } else if e.is_connect() {
        FetchError::Unreachable("cannot connect".into())
    } else {
        FetchError::Unreachable(e.without_url().to_string())
    }
}

/// A JSON-RPC answer → the call's data (`{}` when the call returns none).
fn decode(v: &Value) -> Result<Value, Ubus> {
    if let Some(e) = v.get("error") {
        return Err(match e.get("code").and_then(Value::as_i64) {
            Some(-32002) => Ubus::Denied,
            Some(-32000) => Ubus::NoObject,
            c => Ubus::Fetch(FetchError::Other(format!("ubus error {}", c.unwrap_or(0)))),
        });
    }
    match v.get("result") {
        Some(Value::Array(a)) => match a.first().and_then(Value::as_i64) {
            Some(0) => Ok(a.get(1).cloned().unwrap_or_else(|| json!({}))),
            Some(4) => Err(Ubus::NoObject),
            Some(c) => Err(Ubus::Status(c)),
            None => Err(Ubus::Fetch(FetchError::Other("unexpected ubus answer".into()))),
        },
        // `list` answers with the object map itself.
        Some(other) => Ok(other.clone()),
        None => Err(Ubus::Fetch(FetchError::Other("unexpected ubus answer".into()))),
    }
}

/// `iwinfo assoclist` → stations.
pub fn parse_assoclist(v: &Value) -> Vec<Client> {
    v.get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let mut c = Client::new(r.get("mac").and_then(Value::as_str).and_then(norm_mac)?, None);
            c.conn = Conn::Wifi;
            c.signal = r.get("signal").and_then(Value::as_i64);
            c.connected_s = r.get("connected_time").and_then(Value::as_u64);
            Some(c)
        })
        .collect()
}

/// `hostapd.<iface> get_clients` → stations (band from the radio frequency).
pub fn parse_hostapd(v: &Value) -> Vec<Client> {
    let conn = match v.get("freq").and_then(Value::as_i64) {
        Some(f) if (2400..2500).contains(&f) => Conn::Wifi24,
        Some(f) if (5000..5925).contains(&f) => Conn::Wifi5,
        Some(f) if (5925..7200).contains(&f) => Conn::Wifi6,
        _ => Conn::Wifi,
    };
    v.get("clients")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(mac, d)| {
            let mut c = Client::new(norm_mac(mac)?, None);
            c.conn = conn;
            c.signal = d.get("signal").and_then(Value::as_i64);
            Some(c)
        })
        .collect()
}

/// `getHostHints` → mac → (name, ip).
pub fn parse_host_hints(v: &Value) -> BTreeMap<String, (Option<String>, Option<String>)> {
    v.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(mac, d)| {
            let name = d.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
            let ip = d.get("ipaddrs").and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_str).map(str::to_owned);
            Some((norm_mac(mac)?, (name, ip)))
        })
        .collect()
}

/// `getDHCPLeases` → mac → (name, ip).
pub fn parse_leases(v: &Value) -> BTreeMap<String, (Option<String>, Option<String>)> {
    v.get("dhcp_leases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|l| {
            let name = l.get("hostname").and_then(Value::as_str).filter(|s| !s.is_empty() && *s != "*").map(str::to_owned);
            let ip = l.get("ipaddr").and_then(Value::as_str).map(str::to_owned);
            Some((l.get("macaddr").and_then(Value::as_str).and_then(norm_mac)?, (name, ip)))
        })
        .collect()
}

impl Openwrt {
    pub fn new(url: &str, username: &str, password: &str, verify_ssl: bool, timeout: Duration) -> Self {
        let http = crate::integrations::http_client(
            reqwest::Client::builder().timeout(timeout).connect_timeout(timeout.min(Duration::from_secs(5))).danger_accept_invalid_certs(!verify_ssl),
            Some(timeout),
        );
        Self {
            http,
            url: url.to_owned(),
            username: username.to_owned(),
            password: password.to_owned(),
            sid: Mutex::new(None),
            via: Mutex::new(None),
            seq: Default::default(),
        }
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value, Ubus> {
        let id = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let r = self
            .http
            .post(&self.url)
            .json(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .send()
            .await
            .map_err(|e| Ubus::Fetch(net_err(e)))?;
        if r.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(Ubus::Fetch(FetchError::Other("no /ubus on this router: install uhttpd-mod-ubus (LuCI includes it)".into())));
        }
        if !r.status().is_success() {
            return Err(Ubus::Fetch(FetchError::Other(format!("router answered HTTP {}", r.status().as_u16()))));
        }
        let v: Value = r.json().await.map_err(|_| Ubus::Fetch(FetchError::Other("unexpected ubus answer (not JSON)".into())))?;
        decode(&v)
    }

    pub async fn login(&self) -> Result<(), FetchError> {
        rp::may_login(&self.url)?;
        match self.rpc("call", json!([NULL_SESSION, "session", "login", { "username": self.username, "password": self.password }])).await {
            Ok(v) => {
                let sid = v.get("ubus_rpc_session").and_then(Value::as_str).ok_or_else(|| FetchError::Other("login answer without a session".into()))?;
                *self.sid.lock() = Some(sid.to_owned());
                rp::login_done(&self.url, false);
                Ok(())
            }
            Err(Ubus::Status(6)) | Err(Ubus::Denied) => {
                rp::login_done(&self.url, true);
                Err(FetchError::Auth("the router rejected the username or password".into()))
            }
            Err(Ubus::Fetch(e)) => Err(e),
            Err(e) => Err(FetchError::Other(format!("login failed: {e:?}"))),
        }
    }

    /// `call` with the session; one re-login when the session has expired.
    async fn call(&self, object: &str, method: &str, args: Value) -> Result<Value, Ubus> {
        for attempt in 0..2 {
            if self.sid.lock().is_none() {
                self.login().await.map_err(Ubus::Fetch)?;
            }
            let sid = self.sid.lock().clone().unwrap_or_default();
            match self.rpc("call", json!([sid, object, method, args])).await {
                Err(Ubus::Denied) if attempt == 0 => *self.sid.lock() = None,
                r => return r,
            }
        }
        Err(Ubus::Denied)
    }

    /// `list` with the session, with the same re-login as [`Self::call`].
    /// uhttpd filters `list` by the session's ACL, so an expired session can
    /// answer an empty list instead of "access denied": an empty answer is
    /// only trusted after a fresh login.
    async fn list(&self, pattern: &str) -> Result<Vec<String>, Ubus> {
        let mut fresh = false;
        for attempt in 0..2 {
            if self.sid.lock().is_none() {
                self.login().await.map_err(Ubus::Fetch)?;
                fresh = true;
            }
            let sid = self.sid.lock().clone().unwrap_or_default();
            match self.rpc("list", json!([sid, pattern])).await {
                Err(Ubus::Denied) if attempt == 0 => *self.sid.lock() = None,
                Ok(v) => {
                    let keys: Vec<String> = v.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
                    if keys.is_empty() && !fresh && attempt == 0 {
                        *self.sid.lock() = None;
                        continue;
                    }
                    return Ok(keys);
                }
                Err(e) => return Err(e),
            }
        }
        Err(Ubus::Denied)
    }

    async fn via_iwinfo(&self) -> Result<Vec<Client>, Ubus> {
        let devs = self.call("iwinfo", "devices", json!({})).await?;
        let mut out = vec![];
        for d in devs.get("devices").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            out.extend(parse_assoclist(&self.call("iwinfo", "assoclist", json!({ "device": d })).await?));
        }
        Ok(out)
    }

    async fn via_hostapd(&self) -> Result<Vec<Client>, Ubus> {
        let mut out = vec![];
        for obj in self.list("hostapd.*").await? {
            out.extend(parse_hostapd(&self.call(&obj, "get_clients", json!({})).await?));
        }
        Ok(out)
    }

    async fn names(&self) -> BTreeMap<String, (Option<String>, Option<String>)> {
        match self.call("luci-rpc", "getHostHints", json!({})).await {
            Ok(v) => parse_host_hints(&v),
            Err(_) => self.call("luci-rpc", "getDHCPLeases", json!({ "family": 4 })).await.map(|v| parse_leases(&v)).unwrap_or_default(),
        }
    }
}

fn ubus_to_fetch(e: Ubus) -> FetchError {
    match e {
        Ubus::Fetch(f) => f,
        Ubus::Denied | Ubus::Status(6) => FetchError::Other(DENIED_HELP.into()),
        Ubus::NoObject => FetchError::Other("this router has neither rpcd-mod-iwinfo nor hostapd over ubus: install rpcd-mod-iwinfo".into()),
        Ubus::Status(c) => FetchError::Other(format!("ubus status {c}")),
    }
}

#[async_trait]
impl Source for Openwrt {
    async fn clients(&self) -> Result<Vec<Client>, FetchError> {
        let via = *self.via.lock();
        let mut stations = match via {
            Some("hostapd") => self.via_hostapd().await.map_err(ubus_to_fetch)?,
            Some(_) => self.via_iwinfo().await.map_err(ubus_to_fetch)?,
            None => match self.via_iwinfo().await {
                Ok(c) => {
                    *self.via.lock() = Some("iwinfo");
                    c
                }
                Err(Ubus::Fetch(e)) => return Err(e),
                Err(first) => {
                    let c = self.via_hostapd().await.map_err(|_| ubus_to_fetch(first))?;
                    *self.via.lock() = Some("hostapd");
                    c
                }
            },
        };
        // A phone on two radios at once (band steering) counts once.
        stations.sort_by(|a, b| a.mac.cmp(&b.mac));
        stations.dedup_by(|a, b| a.mac == b.mac);
        let names = self.names().await;
        for c in &mut stations {
            if let Some((name, ip)) = names.get(&c.mac) {
                if let Some(n) = name {
                    c.name = n.chars().take(64).collect();
                }
                c.ip = ip.clone();
            }
        }
        Ok(stations)
    }

    fn status(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("login".into(), json!(if self.sid.lock().is_some() { "ok" } else { "logged_out" }));
        m.insert("stations_via".into(), json!(*self.via.lock()));
        m.insert("user".into(), json!(self.username));
        m
    }
}

pub struct OpenwrtIntegration;

const META: Meta = Meta::new(DOMAIN, "OpenWrt (presence)", "Home/away from the Wi-Fi devices connected to an OpenWrt router or access point (needs LuCI or uhttpd-mod-ubus). Sign in with the router's user (usually root).");

#[async_trait]
impl Integration for OpenwrtIntegration {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        let mut props = Map::new();
        props.insert("host".into(), json!({ "type": "string", "title": "Router address", "default": DEFAULT_HOST, "examples": [DEFAULT_HOST] }));
        props.insert("username".into(), json!({ "type": "string", "title": "User", "default": "root" }));
        props.insert("password".into(), json!({ "type": "string", "title": "Password", "format": "password" }));
        props.insert("https".into(), json!({ "type": "boolean", "title": "Use HTTPS (LuCI with a certificate)", "default": false }));
        props.insert(
            "verify_ssl".into(),
            json!({ "type": "boolean", "title": "Check the router's HTTPS certificate (turn off for a self-signed one)", "default": true }),
        );
        rp::common_schema(&mut props);
        json!({ "type": "object", "required": ["password"], "properties": props })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let r = setup_router(ctx).await?;
        rp::spawn_poll_loop(ctx, r);
        Ok(())
    }
}

pub(crate) async fn setup_router(ctx: &mut SetupCtx) -> Result<Arc<Router<Openwrt>>> {
    let host = clean_host(&ctx.opt_str("host").unwrap_or_else(|| DEFAULT_HOST.to_owned()))?;
    let password = ctx.opt_str("password").ok_or_else(|| anyhow!("the router password is required"))?;
    let username = ctx.opt_str("username").filter(|u| !u.trim().is_empty()).unwrap_or_else(|| "root".into());
    let scheme = if ctx.opt_bool("https").unwrap_or(false) { "https" } else { "http" };
    let timeout = ctx.opt_secs("timeout", 10.0, 1.0, 30.0);
    let src = Openwrt::new(&format!("{scheme}://{host}/ubus"), username.trim(), &password, ctx.opt_bool("verify_ssl").unwrap_or(true), timeout);
    rp::first_login(src.login().await, "openwrt", &host)?;
    Ok(rp::build(ctx, BRAND, host, src, Info { model: Some("OpenWrt".into()), ..Default::default() }))
}

#[cfg(test)]
mod tests {
    //! A mock OpenWrt ubus endpoint on 127.0.0.1 (never a real router).
    use super::*;
    use crate::integrations::router_presence::testkit::{ctx, hub, serve};
    use axum::extract::State as AxState;
    use axum::Json;

    const PHONE: &str = "02:00:5e:10:00:01";
    const LAPTOP: &str = "00:00:5e:00:53:02";

    struct Mock {
        iwinfo: bool,
        sid: Option<String>,
        logins: Vec<bool>,
        stations: Vec<&'static str>,
        /// Like uhttpd: `list` with an expired session answers `{}` (ACL-filtered) instead of an error.
        list_filters: bool,
    }
    type M = Arc<Mutex<Mock>>;

    async fn handle(AxState(m): AxState<M>, Json(req): Json<Value>) -> Json<Value> {
        let id = req["id"].clone();
        let ok = |data: Value| Json(json!({"jsonrpc": "2.0", "id": id, "result": [0, data]}));
        let err = |code: i64| Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": "Access denied"}}));
        let p = req["params"].as_array().cloned().unwrap_or_default();
        let mut s = m.lock();
        if req["method"] == "list" {
            if p[0].as_str() != s.sid.as_deref() {
                return if s.list_filters { Json(json!({"jsonrpc": "2.0", "id": id, "result": {}})) } else { err(-32002) };
            }
            return Json(json!({"jsonrpc": "2.0", "id": id, "result": {"hostapd.phy0-ap0": {"get_clients": {}}}}));
        }
        let (sid, obj, method, args) = (p[0].as_str().unwrap_or_default(), p[1].as_str().unwrap_or_default(), p[2].as_str().unwrap_or_default(), p[3].clone());
        if (obj, method) == ("session", "login") {
            let good = sid == NULL_SESSION && args["username"] == "root" && args["password"] == "fake-pass";
            s.logins.push(good);
            if !good {
                return Json(json!({"jsonrpc": "2.0", "id": id, "result": [6]}));
            }
            let t = format!("{:032x}", s.logins.len());
            s.sid = Some(t.clone());
            return ok(json!({"ubus_rpc_session": t, "timeout": 300}));
        }
        if Some(sid) != s.sid.as_deref() {
            return err(-32002);
        }
        let macs: Vec<&str> = s.stations.clone();
        match (obj, method) {
            ("iwinfo", _) if !s.iwinfo => err(-32000),
            ("iwinfo", "devices") => ok(json!({"devices": ["phy0-ap0", "phy1-ap0"]})),
            ("iwinfo", "assoclist") if args["device"] == "phy0-ap0" => {
                ok(json!({"results": macs.iter().map(|m| json!({"mac": m.to_uppercase(), "signal": -55, "connected_time": 120})).collect::<Vec<_>>()}))
            }
            ("iwinfo", "assoclist") => ok(json!({"results": macs.iter().take(1).map(|m| json!({"mac": m.to_uppercase(), "signal": -70})).collect::<Vec<_>>()})),
            ("hostapd.phy0-ap0", "get_clients") => {
                ok(json!({"freq": 5180, "clients": macs.iter().map(|m| (m.to_string(), json!({"signal": -50}))).collect::<Map<String, Value>>()}))
            }
            ("luci-rpc", "getHostHints") => ok(json!({"02:00:5E:10:00:01": {"ipaddrs": ["192.168.1.20"], "name": "Annas-iPhone"}})),
            _ => Json(json!({"jsonrpc": "2.0", "id": id, "result": [4]})),
        }
    }

    async fn start(iwinfo: bool) -> (M, String) {
        let m = Arc::new(Mutex::new(Mock { iwinfo, sid: None, logins: vec![], stations: vec![PHONE, LAPTOP], list_filters: false }));
        let host = serve(axum::Router::new().route("/ubus", axum::routing::post(handle)).with_state(m.clone())).await;
        (m, host)
    }

    #[test]
    fn decodes_ubus_answers() {
        assert_eq!(decode(&json!({"result": [0, {"a": 1}]})).unwrap()["a"], 1);
        assert_eq!(decode(&json!({"result": [0]})).unwrap(), json!({}));
        assert_eq!(decode(&json!({"result": [6]})), Err(Ubus::Status(6)));
        assert_eq!(decode(&json!({"error": {"code": -32002}})), Err(Ubus::Denied));
        let c = parse_hostapd(&json!({"freq": 2412, "clients": {"02:00:5e:10:00:01": {"signal": -40}}}));
        assert_eq!((c[0].conn, c[0].signal), (Conn::Wifi24, Some(-40)));
        let l = parse_leases(&json!({"dhcp_leases": [{"macaddr": "02:00:5E:10:00:01", "hostname": "phone", "ipaddr": "192.168.1.20", "expires": 3600}]}));
        assert_eq!(l[PHONE].0.as_deref(), Some("phone"));
    }

    #[tokio::test]
    async fn iwinfo_stations_named_from_host_hints() {
        let (m, host) = start(true).await;
        let (h, _d) = hub();
        let mut c = ctx(&h, DOMAIN, json!({"host": host, "password": "fake-pass", "track": format!("{PHONE}=Anna")}));
        let rt = setup_router(&mut c).await.unwrap();
        rt.poll().await.unwrap();
        let st = h.states.get("device_tracker.anna").unwrap();
        assert_eq!(st.state, "home");
        assert_eq!((st.attributes["ip"].as_str(), st.attributes["host_name"].as_str()), (Some("192.168.1.20"), Some("Annas-iPhone")));
        assert_eq!(h.states.get("sensor.router_connected_clients").unwrap().state, "2", "phone on both radios counts once");
        // Session expired on the router: one re-login, then the call works.
        m.lock().sid = Some("expired".into());
        rt.poll().await.unwrap();
        assert_eq!(m.lock().logins, vec![true, true]);
        assert_eq!(rt.status()["stations_via"], "iwinfo");
        assert!(!format!("{:?} {}", rt.source, rt.status()).contains("fake-pass"));
    }

    #[tokio::test]
    async fn falls_back_to_hostapd_and_rejects_bad_password() {
        let (m, host) = start(false).await;
        let (h, _d) = hub();
        let e = setup_router(&mut ctx(&h, DOMAIN, json!({"host": host, "password": "nope-fake"}))).await.err().unwrap().to_string();
        assert!(e.contains("rejected the username or password"), "{e}");
        let mut c = ctx(&h, DOMAIN, json!({"host": host, "password": "fake-pass", "track": LAPTOP}));
        let rt = setup_router(&mut c).await.unwrap();
        rt.poll().await.unwrap();
        assert_eq!(rt.status()["stations_via"], "hostapd");
        let id = h.states.domain("device_tracker")[0].entity_id.clone();
        assert_eq!(h.states.get(&id).unwrap().attributes["connection"], "5 GHz");
        // Expired session: `list` re-logs in (denied or ACL-filtered empty answer) instead of
        // reporting "nobody connected" as a fresh success.
        for filters in [false, true] {
            let before = m.lock().logins.len();
            {
                let mut s = m.lock();
                s.sid = Some("expired".into());
                s.list_filters = filters;
            }
            rt.poll().await.unwrap();
            assert_eq!(m.lock().logins.len(), before + 1, "one re-login (list_filters={filters})");
            assert_eq!(h.states.get(&id).unwrap().state, "home");
            assert_eq!(rt.list_clients("all").await.unwrap()["total"], 2);
        }
        m.lock().stations.clear();
        let r = rt.list_clients("all").await.unwrap();
        assert_eq!(r["total"], 2, "cached list until the next poll");
    }

    /// The mock router behind HTTPS with a self-signed certificate, like LuCI out of the box.
    async fn start_https() -> (M, String) {
        let m = Arc::new(Mutex::new(Mock { iwinfo: true, sid: None, logins: vec![], stations: vec![PHONE], list_filters: false }));
        let app = axum::Router::new().route("/ubus", axum::routing::post(handle)).with_state(m.clone());
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cert = rustls::pki_types::CertificateDer::from(include_bytes!("cast/fixtures/test_cert.der").to_vec());
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(include_bytes!("cast/fixtures/test_key.der").to_vec().into());
        let cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap();
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = tcp.local_addr().unwrap().to_string();
        let tls = crate::tls::TlsListener::new(tcp, Arc::new(cfg)).unwrap();
        tokio::spawn(async move { axum::serve(tls, app).await });
        (m, host)
    }

    #[tokio::test]
    async fn https_checks_the_certificate_unless_told_not_to() {
        let (m, host) = start_https().await;
        let (h, _d) = hub();
        let opts = |verify: Option<bool>| {
            let mut o = json!({"host": host, "password": "fake-pass", "https": true, "track": format!("{PHONE}=Anna")});
            if let Some(v) = verify {
                o["verify_ssl"] = json!(v);
            }
            o
        };
        // Checked by default, and the cause stays visible however often setup is retried.
        for verify in [None, Some(true), None, None, None] {
            let e = setup_router(&mut ctx(&h, DOMAIN, opts(verify))).await.err().expect("an unknown certificate is refused").to_string();
            assert!(e.contains("certificate"), "{e}");
        }
        assert!(m.lock().logins.is_empty(), "the password never left the hub");
        let rt = setup_router(&mut ctx(&h, DOMAIN, opts(Some(false)))).await.unwrap();
        rt.poll().await.unwrap();
        assert_eq!(m.lock().logins, vec![true]);
        assert_eq!(h.states.get("device_tracker.anna").unwrap().state, "home");
    }
}
