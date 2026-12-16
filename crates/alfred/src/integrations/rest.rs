//! REST: sensors polling an HTTP endpoint, and the `rest.call` service
//! (registered by the auto-set-up `rest_command` integration).

use super::{Integration, Meta, SetupCtx};
use crate::core::{Attributes, Context, Hub};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use once_cell::sync::Lazy;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

/// Max response body we keep (protects small devices from huge responses).
const MAX_BODY: usize = 1024 * 1024;

static CLIENT: Lazy<reqwest::Client> = Lazy::new(|| build_client(true, false));
static CLIENT_INSECURE: Lazy<reqwest::Client> = Lazy::new(|| build_client(false, false));
static CLIENT_GUARDED: Lazy<reqwest::Client> = Lazy::new(|| build_client(true, true));
static CLIENT_GUARDED_INSECURE: Lazy<reqwest::Client> = Lazy::new(|| build_client(false, true));

fn build_client(verify: bool, guarded: bool) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(10))
        .danger_accept_invalid_certs(!verify)
        .user_agent(concat!("Alfred/", env!("CARGO_PKG_VERSION")));
    if guarded {
        // Every hostname (incl. redirect targets) is resolved through the guard; IP
        // literals in redirects are checked by the policy. No env proxies (they would
        // bypass the resolver).
        b = b.no_proxy().dns_resolver(Arc::new(GuardedResolver)).redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if literal_blocked(attempt.url()) {
                attempt.error("redirect to a loopback/link-local address blocked (set allow_local: true to permit)")
            } else {
                attempt.follow()
            }
        }));
    }
    // Fallback keeps the timeouts and, when guarded, the resolver guard (and follows no redirects).
    let mut f =
        reqwest::Client::builder().timeout(Duration::from_secs(20)).connect_timeout(Duration::from_secs(10)).redirect(reqwest::redirect::Policy::none());
    if guarded {
        f = f.no_proxy().dns_resolver(Arc::new(GuardedResolver));
    }
    crate::integrations::http_client_or(b, f)
}

/// Loopback, unspecified (0.0.0.0 / ::, which reach this host) and link-local
/// (169.254.0.0/16 incl. cloud metadata, fe80::/10) addresses.
pub fn blocked_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    let ip = ip.to_canonical();
    ip.is_loopback()
        || ip.is_unspecified()
        || match ip {
            IpAddr::V4(v) => v.is_link_local(),
            IpAddr::V6(v) => (v.segments()[0] & 0xffc0) == 0xfe80,
        }
}

/// `e: cause: cause…` (reqwest's Display omits the underlying reason).
pub(crate) fn error_chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(c) = src {
        let m = c.to_string();
        if !s.contains(&m) {
            s.push_str(": ");
            s.push_str(&m);
        }
        src = c.source();
    }
    s
}

fn url_host(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| "the server".into())
}

fn literal_blocked(u: &url::Url) -> bool {
    match u.host() {
        Some(url::Host::Ipv4(v)) => blocked_ip(v.into()),
        Some(url::Host::Ipv6(v)) => blocked_ip(v.into()),
        _ => false,
    }
}

/// DNS resolver dropping blocked addresses (so DNS names pointing at 127.0.0.1 or the
/// metadata service, and DNS rebinding, are covered too).
struct GuardedResolver;

impl reqwest::dns::Resolve for GuardedResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.filter(|a| !blocked_ip(a.ip())).collect();
            if addrs.is_empty() {
                return Err(format!("{host} resolves to a loopback/link-local address (set allow_local: true to permit)").into());
            }
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// A client that refuses loopback / link-local targets (by literal, DNS or redirect):
/// for URLs that come from devices or other untrusted data. LAN hosts stay reachable.
pub fn guarded_client(verify_ssl: bool) -> &'static reqwest::Client {
    if verify_ssl {
        &CLIENT_GUARDED
    } else {
        &CLIENT_GUARDED_INSECURE
    }
}

/// The URL is an IP literal in a blocked range ([`blocked_ip`]).
pub fn url_blocked(u: &url::Url) -> bool {
    literal_blocked(u)
}

pub fn client(verify_ssl: bool) -> &'static reqwest::Client {
    if verify_ssl {
        &CLIENT
    } else {
        &CLIENT_INSECURE
    }
}

/// Headers given either as a JSON object or a JSON string encoding one.
pub fn parse_headers(v: Option<&Value>) -> Result<Vec<(String, String)>> {
    let obj = match v {
        None | Some(Value::Null) => return Ok(vec![]),
        Some(Value::String(s)) if s.trim().is_empty() => return Ok(vec![]),
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).map_err(|e| anyhow!("headers: invalid JSON: {e}"))?,
        Some(v) => v.clone(),
    };
    let o = obj.as_object().ok_or_else(|| anyhow!("headers must be a JSON object"))?;
    Ok(o.iter()
        .map(|(k, v)| {
            let v = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            (k.clone(), v)
        })
        .collect())
}

/// Perform a request; returns (status, body text). Local targets allowed (integrations
/// configured by an admin talk to LAN/localhost devices).
pub async fn request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<String>,
    verify_ssl: bool,
    timeout: Option<Duration>,
) -> Result<(u16, String)> {
    request_guarded(method, url, headers, body, verify_ssl, timeout, true).await
}

/// Like [`request`]; with `allow_local = false`, loopback/link-local targets (also via
/// DNS or redirects) are refused.
pub async fn request_guarded(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<String>,
    verify_ssl: bool,
    timeout: Option<Duration>,
    allow_local: bool,
) -> Result<(u16, String)> {
    let u = url::Url::parse(url).map_err(|e| anyhow!("invalid url: {e}"))?;
    if !matches!(u.scheme(), "http" | "https") {
        bail!("only http(s) URLs are supported");
    }
    if !allow_local && literal_blocked(&u) {
        bail!("requests to loopback/link-local addresses are blocked (set allow_local: true to permit)");
    }
    let m = reqwest::Method::from_bytes(method.to_uppercase().as_bytes()).map_err(|_| anyhow!("invalid method {method}"))?;
    let c = match (allow_local, verify_ssl) {
        (true, _) => client(verify_ssl),
        (false, true) => &*CLIENT_GUARDED,
        (false, false) => &*CLIENT_GUARDED_INSECURE,
    };
    let mut rb = c.request(m, u);
    for (k, v) in headers {
        rb = rb.header(k, v);
    }
    if let Some(t) = timeout {
        rb = rb.timeout(t);
    }
    if let Some(b) = body {
        rb = rb.body(b);
    }
    // The URL may carry a secret (a bot token in the path, a webhook key): errors name the host only.
    let host = url_host(url);
    let mut resp = rb.send().await.map_err(|e| anyhow!("request to {host} failed: {}", error_chain(&e.without_url())))?;
    let status = resp.status().as_u16();
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| anyhow!("reading response: {e}"))? {
        let room = MAX_BODY.saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if buf.len() >= MAX_BODY {
            break;
        }
    }
    Ok((status, String::from_utf8_lossy(&buf).into_owned()))
}

/// Turn a response body into (state, extra attributes).
pub fn body_to_state(hub: &Arc<Hub>, body: &str, template: Option<&str>, json_attributes: &[String]) -> Result<(String, Attributes)> {
    let json: Option<Value> = serde_json::from_str(body).ok();
    let state = match template {
        Some(t) => {
            let mut vars = Map::new();
            vars.insert("value".into(), json!(body));
            if let Some(j) = &json {
                vars.insert("value_json".into(), j.clone());
            }
            crate::template::render(hub, t, &vars)?
        }
        None => body.to_owned(),
    };
    let mut attrs = Attributes::new();
    if let Some(Value::Object(o)) = &json {
        for k in json_attributes {
            if let Some(v) = o.get(k) {
                attrs.insert(k.clone(), v.clone());
            }
        }
    }
    let mut state = state.trim().to_owned();
    // States are short strings; avoid dumping whole documents into the state machine.
    if state.len() > 255 {
        let mut cut = 255;
        while !state.is_char_boundary(cut) {
            cut -= 1;
        }
        state.truncate(cut);
    }
    Ok((state, attrs))
}

pub struct Rest;

const REST_META: Meta =
    Meta::new("rest", "REST sensor", "A sensor that polls an HTTP endpoint and extracts a value (optionally with a template over value_json)");

#[async_trait]
impl Integration for Rest {
    fn meta(&self) -> &Meta {
        &REST_META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name", "url"],
            "properties": {
                "name": { "type": "string", "title": "Name" },
                "url": { "type": "string", "title": "URL", "format": "uri" },
                "method": { "type": "string", "title": "Method", "enum": ["GET", "POST"], "default": "GET" },
                "headers": { "type": "string", "title": "Headers (JSON object)", "examples": ["{\"Authorization\": \"Bearer ...\"}"] },
                "payload": { "type": "string", "title": "Request body (POST)" },
                "value_template": { "type": "string", "title": "Value template (value / value_json)", "format": "template", "examples": ["{{ value_json.temperature }}"] },
                "json_attributes": { "type": "string", "title": "JSON keys to expose as attributes (comma separated)" },
                "unit": { "type": "string", "title": "Unit of measurement" },
                "device_class": { "type": "string", "title": "Device class" },
                "icon": { "type": "string", "title": "Icon" },
                "interval": { "type": "integer", "title": "Poll interval (seconds)", "default": 60, "minimum": 5 },
                "verify_ssl": { "type": "boolean", "title": "Verify TLS certificate", "default": true }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let url = ctx.opt_str("url").ok_or_else(|| anyhow!("url is required"))?;
        url::Url::parse(&url).map_err(|e| anyhow!("invalid url: {e}"))?;
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let method = ctx.opt_str("method").unwrap_or_else(|| "GET".into());
        let headers = parse_headers(ctx.entry.options.get("headers"))?;
        let payload = ctx.opt_str("payload");
        let template = ctx.opt_str("value_template");
        let json_attrs: Vec<String> =
            ctx.opt_str("json_attributes").unwrap_or_default().split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
        let interval = Duration::from_secs(ctx.opt_f64("interval").unwrap_or(60.0).max(5.0) as u64);
        let verify = ctx.opt_bool("verify_ssl").unwrap_or(true);
        let mut base = Attributes::new();
        base.insert("friendly_name".into(), json!(name));
        for (opt, attr) in [("unit", "unit_of_measurement"), ("device_class", "device_class"), ("icon", "icon")] {
            if let Some(v) = ctx.opt_str(opt) {
                base.insert(attr.into(), json!(v));
            }
        }
        if base.contains_key("unit_of_measurement") {
            base.insert("state_class".into(), json!("measurement"));
        }
        let id = ctx.add_entity("sensor", "sensor", &name, None, None, None);
        let hub = ctx.hub.clone();
        ctx.spawn(async move {
            let mut tick = tokio::time::interval(interval);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let res = request(&method, &url, &headers, payload.clone(), verify, None).await.and_then(|(status, body)| {
                    if !(200..300).contains(&status) {
                        bail!("HTTP {status}");
                    }
                    body_to_state(&hub, &body, template.as_deref(), &json_attrs)
                });
                let mut a = base.clone();
                let st = match res {
                    Ok((st, extra)) => {
                        a.extend(extra);
                        st
                    }
                    Err(e) => {
                        tracing::warn!("rest sensor {id}: {e:#}");
                        crate::core::STATE_UNAVAILABLE.to_owned()
                    }
                };
                hub.set_state(&id, &st, a, Context::new());
            }
        });
        Ok(())
    }
}

/// Registers `rest.call` (set up automatically).
pub struct RestCommand;

const REST_COMMAND_META: Meta =
    Meta::new("rest_command", "REST command", "Provides the rest.call service to call HTTP endpoints from automations").single().auto_setup();

#[async_trait]
impl Integration for RestCommand {
    fn meta(&self) -> &Meta {
        &REST_COMMAND_META
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        // Any HTTP request from inside the network: sensitive.
        ctx.add_service_access(
            crate::core::Access::Sensitive,
            "rest",
            "call",
            "Call REST endpoint",
            "Send an HTTP request; returns {status, body, json}",
            json!({
                "url": { "description": "URL", "example": "http://192.168.1.20/api/relay", "required": true },
                "method": { "description": "GET, POST, PUT, PATCH or DELETE (default GET)", "example": "POST" },
                "payload": { "description": "Request body; objects are sent as JSON", "example": "{\"on\": true}" },
                "headers": { "description": "Headers object", "example": {"Authorization": "Bearer ..."} },
                "content_type": { "description": "Content-Type header", "example": "application/json" },
                "timeout": { "description": "Timeout in seconds (default 10)", "example": 10 },
                "verify_ssl": { "description": "Verify TLS certificate (default true)", "example": true },
                "allow_local": { "description": "Allow loopback / link-local targets (127.0.0.0/8, ::1, 169.254.0.0/16, fe80::/10); default false. LAN addresses are always allowed.", "example": false }
            }),
            crate::service_fn!(|_hub, call| {
                let url = call.get_str("url").ok_or_else(|| anyhow!("url required"))?.to_owned();
                let method = call.get_str("method").unwrap_or("GET").to_owned();
                let mut headers = parse_headers(call.data.get("headers"))?;
                let body = match call.data.get("payload") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(v) => {
                        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
                            headers.push(("Content-Type".into(), "application/json".into()));
                        }
                        Some(v.to_string())
                    }
                };
                if let Some(ct) = call.get_str("content_type") {
                    headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
                    headers.push(("Content-Type".into(), ct.to_owned()));
                }
                let timeout = Duration::from_secs_f64(call.get_f64("timeout").unwrap_or(10.0).clamp(1.0, 300.0));
                let verify = call.data.get("verify_ssl").and_then(Value::as_bool).unwrap_or(true);
                let allow_local = call.data.get("allow_local").and_then(Value::as_bool).unwrap_or(false);
                let (status, body) = request_guarded(&method, &url, &headers, body, verify, Some(timeout), allow_local).await?;
                let json = serde_json::from_str::<Value>(&body).unwrap_or(Value::Null);
                Ok(json!({ "status": status, "body": body, "json": json }))
            }),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::Storage;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn headers_from_object_or_string() {
        assert_eq!(parse_headers(Some(&json!({"A": "1", "B": 2}))).unwrap(), vec![("A".to_owned(), "1".to_owned()), ("B".to_owned(), "2".to_owned())]);
        assert_eq!(parse_headers(Some(&json!("{\"X\": \"y\"}"))).unwrap(), vec![("X".to_owned(), "y".to_owned())]);
        assert!(parse_headers(Some(&json!("nope"))).is_err());
        assert!(parse_headers(None).unwrap().is_empty());
    }

    #[tokio::test]
    async fn body_template_and_attributes() {
        let (s, d) = Storage::temp();
        let h = Hub::new(s, d.path().to_owned()).unwrap();
        let (st, a) =
            body_to_state(&h, r#"{"main": {"temp": 12.34}, "name": "Ams"}"#, Some("{{ value_json.main.temp | round(1) }}"), &["name".into()]).unwrap();
        assert_eq!(st, "12.3");
        assert_eq!(a["name"], "Ams");
        assert_eq!(body_to_state(&h, " 42\n", None, &[]).unwrap().0, "42");
    }

    #[tokio::test]
    async fn request_against_local_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = if req.starts_with("POST /x") && req.contains("x-test: 1") { r#"{"ok":true}"# } else { r#"{"ok":false}"# };
            let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            sock.write_all(resp.as_bytes()).await.unwrap();
        });
        let (status, body) = request("post", &format!("http://{addr}/x"), &[("x-test".into(), "1".into())], Some("hi".into()), true, None).await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, r#"{"ok":true}"#);
        assert!(request("GET", "file:///etc/passwd", &[], None, true, None).await.is_err());
    }

    #[tokio::test]
    async fn guarded_requests_block_local_targets() {
        for u in [
            "http://127.0.0.1:9/",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]:9/",
            "http://0.0.0.0:9/",
            "http://[fe80::1]/",
            "http://localhost:9/",
            "http://[::ffff:127.0.0.1]:9/",
        ] {
            let e = request_guarded("GET", u, &[], None, true, Some(Duration::from_secs(2)), false).await.unwrap_err();
            assert!(format!("{e:#}").contains("loopback/link-local"), "{u}: {e:#}");
        }
        assert!(!blocked_ip("192.168.1.20".parse().unwrap()), "LAN stays allowed");
        assert!(!blocked_ip("8.8.8.8".parse().unwrap()));
    }

    #[tokio::test]
    async fn guarded_requests_block_redirect_to_local() {
        // A "public" server (reached with allow_local for the test) redirecting to loopback.
        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let taddr = target.local_addr().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await.unwrap();
            let resp = format!("HTTP/1.1 302 Found\r\nLocation: http://{taddr}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            sock.write_all(resp.as_bytes()).await.unwrap();
        });
        let c = build_client(true, true);
        // Policy check alone (the initial hop is local here, so call the client directly).
        let e = c.get(format!("http://{addr}/")).send().await.unwrap_err();
        assert!(error_chain(&e).contains("loopback/link-local"), "{}", error_chain(&e));
    }
}
