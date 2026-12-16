//! Test-only fake UPnP device (descriptions, SOAP control, GENA SUBSCRIBE /
//! NOTIFY) and a hub-side GENA callback server. Used by the Sonos and DLNA
//! end-to-end tests.

use super::gena;
use crate::util::xml;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// One SOAP call seen by the fake: (control path, action, args).
pub type Call = (String, String, BTreeMap<String, String>);

#[derive(Default)]
pub struct Inner {
    pub files: HashMap<String, String>,
    pub calls: Vec<Call>,
    /// action → out args (default: empty response).
    pub responses: HashMap<String, Vec<(String, String)>>,
    /// action → (UPnP error code, description).
    pub faults: HashMap<String, (u32, String)>,
    /// event path → (callback URL, SID).
    pub subs: HashMap<String, (String, String)>,
    pub unsubscribed: Vec<String>,
    pub sid_counter: u32,
}

#[derive(Clone)]
pub struct FakeDevice {
    pub base: String,
    pub inner: Arc<Mutex<Inner>>,
}

impl FakeDevice {
    pub async fn start(files: Vec<(&str, String)>) -> Self {
        let inner = Arc::new(Mutex::new(Inner { files: files.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(), ..Default::default() }));
        let app = axum::Router::new().fallback(handle).with_state(inner.clone());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", l.local_addr().expect("addr"));
        tokio::spawn(async move {
            let _ = axum::serve(l, app).await;
        });
        Self { base, inner }
    }
    pub fn respond(&self, action: &str, out: &[(&str, &str)]) {
        self.inner.lock().responses.insert(action.into(), out.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect());
    }
    pub fn fault(&self, action: &str, code: u32) {
        self.inner.lock().faults.insert(action.into(), (code, "fault".into()));
    }
    pub fn calls(&self) -> Vec<Call> {
        self.inner.lock().calls.clone()
    }
    pub fn actions(&self) -> Vec<String> {
        self.inner.lock().calls.iter().map(|c| c.1.clone()).collect()
    }
    pub fn clear(&self) {
        self.inner.lock().calls.clear();
    }
    pub fn last(&self, action: &str) -> Option<BTreeMap<String, String>> {
        self.inner.lock().calls.iter().rev().find(|c| c.1 == action).map(|c| c.2.clone())
    }
    pub fn subscribed(&self, event_path: &str) -> bool {
        self.inner.lock().subs.contains_key(event_path)
    }
    /// Send a GENA NOTIFY (property set with one property) to the subscriber of `event_path`.
    pub async fn notify(&self, event_path: &str, prop: &str, value: &str) -> u16 {
        let Some((cb, sid)) = self.inner.lock().subs.get(event_path).cloned() else { return 0 };
        let body = format!(
            "<e:propertyset xmlns:e=\"urn:schemas-upnp-org:event-1-0\"><e:property><{prop}>{}</{prop}></e:property></e:propertyset>",
            xml::escape(value)
        );
        let r = reqwest::Client::new()
            .request(reqwest::Method::from_bytes(b"NOTIFY").expect("m"), cb)
            .header("SID", sid)
            .header("SEQ", "1")
            .header("NT", "upnp:event")
            .header("NTS", "upnp:propchange")
            .body(body)
            .send()
            .await;
        r.map(|r| r.status().as_u16()).unwrap_or(0)
    }
}

/// LastChange XML with instance 0 values (`Volume` gets channel Master).
pub fn last_change(ns: &str, vals: &[(&str, &str)]) -> String {
    let mut s = format!("<Event xmlns=\"{ns}\"><InstanceID val=\"0\">");
    for (k, v) in vals {
        if matches!(*k, "Volume" | "Mute" | "Loudness") {
            s.push_str(&format!("<{k} channel=\"Master\" val=\"{}\"/>", xml::escape(v)));
        } else {
            s.push_str(&format!("<{k} val=\"{}\"/>", xml::escape(v)));
        }
    }
    s.push_str("</InstanceID></Event>");
    s
}

async fn handle(State(inner): State<Arc<Mutex<Inner>>>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let path = uri.path().to_owned();
    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
    match method.as_str() {
        "GET" => match inner.lock().files.get(&path) {
            Some(b) => ([("content-type", "text/xml")], b.clone()).into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        },
        "SUBSCRIBE" => {
            let mut g = inner.lock();
            let sid = if !h("sid").is_empty() {
                if !g.subs.values().any(|(_, s)| *s == h("sid")) {
                    return StatusCode::PRECONDITION_FAILED.into_response();
                }
                h("sid")
            } else {
                g.sid_counter += 1;
                let sid = format!("uuid:sub-{}", g.sid_counter);
                let cb = h("callback").trim_matches(|c| c == '<' || c == '>').to_owned();
                g.subs.insert(path.clone(), (cb, sid.clone()));
                sid
            };
            ([("sid", sid.as_str()), ("timeout", "Second-300")], "").into_response()
        }
        "UNSUBSCRIBE" => {
            let mut g = inner.lock();
            g.subs.retain(|_, (_, s)| *s != h("sid"));
            g.unsubscribed.push(path);
            StatusCode::OK.into_response()
        }
        "POST" => {
            let text = String::from_utf8_lossy(&body).into_owned();
            let Ok(root) = xml::parse_ci(&text) else { return StatusCode::BAD_REQUEST.into_response() };
            let Some(act) = root.find("Body").and_then(|b| b.children.first()) else { return StatusCode::BAD_REQUEST.into_response() };
            let action = act.name.clone();
            let args: BTreeMap<String, String> = act.children.iter().map(|c| (c.name.clone(), c.text.clone())).collect();
            let st = act.prefix.as_deref().and_then(|p| act.attr(p)).unwrap_or("urn:x").to_owned();
            let mut g = inner.lock();
            g.calls.push((path, action.clone(), args.clone()));
            if let Some((code, d)) = g.faults.get(&action) {
                let body = format!("<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body><s:Fault><faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail><UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\"><errorCode>{code}</errorCode><errorDescription>{d}</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>");
                return (StatusCode::INTERNAL_SERVER_ERROR, body).into_response();
            }
            // `Browse:<ObjectID>:<BrowseFlag>` overrides the plain action response.
            let key =
                format!("{action}:{}:{}", args.get("ObjectID").map(String::as_str).unwrap_or(""), args.get("BrowseFlag").map(String::as_str).unwrap_or(""));
            let out: Vec<(String, String)> = g.responses.get(&key).or_else(|| g.responses.get(&action)).cloned().unwrap_or_default();
            let mut inner_xml = String::new();
            for (k, v) in out {
                inner_xml.push_str(&format!("<{k}>{}</{k}>", xml::escape(&v)));
            }
            let body = format!("<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body><u:{action}Response xmlns:u=\"{st}\">{inner_xml}</u:{action}Response></s:Body></s:Envelope>");
            ([("content-type", "text/xml")], body).into_response()
        }
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}

/// Hub-side callback server forwarding NOTIFYs to [`gena::dispatch`] (the
/// real route lives in `api/media.rs`). Returns its base URL.
pub async fn callback_server() -> String {
    async fn cb(method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
        if method.as_str() != "NOTIFY" {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        let token = uri.path().rsplit('/').next().unwrap_or("").to_owned();
        let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
        let st = gena::dispatch(&token, &h("sid"), h("seq").parse().ok(), &String::from_utf8_lossy(&body));
        StatusCode::from_u16(st).unwrap_or(StatusCode::OK).into_response()
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", l.local_addr().expect("addr"));
    tokio::spawn(async move {
        let _ = axum::serve(l, axum::Router::new().fallback(cb)).await;
    });
    base
}

/// Poll until `f` holds (5 s).
pub async fn wait_for(mut f: impl FnMut() -> bool) {
    for _ in 0..250 {
        if f() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(f(), "condition not met in time");
}
