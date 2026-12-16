//! SOAP 1.2 transport for ONVIF: WS-Security UsernameToken (PasswordDigest)
//! with the device clock offset applied, HTTP digest fallback on 401, and
//! SOAP Fault decoding. Passwords and credentialed URLs are never logged.

use crate::integrations::camera::http::{clean, redact_url};
use crate::integrations::digest::DigestChallenge;
use crate::util::xml::{self, escape, Element};
use anyhow::{anyhow, bail, Result};
use base64::Engine;
use parking_lot::Mutex;
use rand::RngCore;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE};
use reqwest::StatusCode;
use sha1::{Digest, Sha1};
use std::time::Duration;

pub const NS_DEVICE: &str = "http://www.onvif.org/ver10/device/wsdl";
pub const NS_MEDIA: &str = "http://www.onvif.org/ver10/media/wsdl";
pub const NS_MEDIA2: &str = "http://www.onvif.org/ver20/media/wsdl";
pub const NS_PTZ: &str = "http://www.onvif.org/ver20/ptz/wsdl";
pub const NS_EVENTS: &str = "http://www.onvif.org/ver10/events/wsdl";

/// Largest SOAP response accepted.
const MAX_BODY: usize = 4 * 1024 * 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

const NAMESPACES: &str = concat!(
    r#"xmlns:s="http://www.w3.org/2003/05/soap-envelope" "#,
    r#"xmlns:tds="http://www.onvif.org/ver10/device/wsdl" "#,
    r#"xmlns:trt="http://www.onvif.org/ver10/media/wsdl" "#,
    r#"xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" "#,
    r#"xmlns:tev="http://www.onvif.org/ver10/events/wsdl" "#,
    r#"xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2" "#,
    r#"xmlns:wsa="http://www.w3.org/2005/08/addressing" "#,
    r#"xmlns:tt="http://www.onvif.org/ver10/schema""#
);

/// A SOAP Fault returned by the device.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub code: String,
    pub subcode: Option<String>,
    pub reason: String,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let code = self.subcode.as_deref().unwrap_or(&self.code);
        if self.reason.is_empty() {
            write!(f, "SOAP fault {code}")
        } else {
            write!(f, "SOAP fault {code}: {}", self.reason)
        }
    }
}

impl std::error::Error for Fault {}

impl Fault {
    pub fn not_authorized(&self) -> bool {
        let all = format!("{} {} {}", self.code, self.subcode.as_deref().unwrap_or(""), self.reason).to_ascii_lowercase();
        all.contains("notauthorized") || all.contains("not authorized") || all.contains("failedauthentication") || all.contains("unauthorized")
    }
}

/// HTTP 401 that digest auth could not resolve.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpUnauthorized;

impl std::fmt::Display for HttpUnauthorized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not authorized (HTTP 401)")
    }
}

impl std::error::Error for HttpUnauthorized {}

/// Whether an error means the credentials were rejected.
pub fn is_auth_error(e: &anyhow::Error) -> bool {
    e.downcast_ref::<HttpUnauthorized>().is_some() || e.downcast_ref::<Fault>().is_some_and(Fault::not_authorized)
}

/// Decode a SOAP 1.2 (or 1.1) Fault anywhere in the document.
pub fn parse_fault(doc: &Element) -> Option<Fault> {
    let f = if doc.name == "Fault" { doc } else { doc.find("Fault")? };
    let strip = |s: &str| s.rsplit_once(':').map(|(_, l)| l.to_owned()).unwrap_or_else(|| s.to_owned());
    if let Some(code) = f.child("Code") {
        // SOAP 1.2: innermost Subcode value is the most specific.
        let mut sub = None;
        let mut cur = code.child("Subcode");
        while let Some(s) = cur {
            if let Some(v) = s.child("Value") {
                sub = Some(strip(v.text()));
            }
            cur = s.child("Subcode");
        }
        let reason = f.child("Reason").and_then(|r| r.child("Text")).map(|t| t.text().to_owned()).unwrap_or_default();
        return Some(Fault { code: code.child("Value").map(|v| strip(v.text())).unwrap_or_default(), subcode: sub, reason });
    }
    // SOAP 1.1
    Some(Fault {
        code: f.child("faultcode").map(|c| strip(c.text())).unwrap_or_default(),
        subcode: None,
        reason: f.child("faultstring").map(|t| t.text().to_owned()).unwrap_or_default(),
    })
}

/// The WS-Security PasswordDigest: Base64(SHA1(nonce + created + password)).
pub fn password_digest(nonce: &[u8], created: &str, password: &str) -> String {
    let mut h = Sha1::new();
    h.update(nonce);
    h.update(created.as_bytes());
    h.update(password.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

/// The `wsse:Security` header block for a UsernameToken.
pub fn security_header(username: &str, password: &str, nonce: &[u8], created: &str) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(nonce);
    format!(
        concat!(
            r#"<wsse:Security s:mustUnderstand="1" xmlns:wsse="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd" "#,
            r#"xmlns:wsu="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd">"#,
            "<wsse:UsernameToken><wsse:Username>{}</wsse:Username>",
            r#"<wsse:Password Type="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordDigest">{}</wsse:Password>"#,
            r#"<wsse:Nonce EncodingType="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary">{}</wsse:Nonce>"#,
            "<wsu:Created>{}</wsu:Created></wsse:UsernameToken></wsse:Security>"
        ),
        escape(username),
        password_digest(nonce, created, password),
        b64,
        created
    )
}

/// Build a complete envelope.
pub fn envelope(header: &str, body: &str) -> String {
    format!(r#"<?xml version="1.0" encoding="UTF-8"?><s:Envelope {NAMESPACES}><s:Header>{header}</s:Header><s:Body>{body}</s:Body></s:Envelope>"#)
}

pub fn random_uuid() -> String {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// SOAP client for one device (all its service endpoints).
pub struct Soap {
    client: reqwest::Client,
    username: String,
    password: String,
    /// Device clock minus local clock (ms), applied to `Created`.
    offset_ms: Mutex<i64>,
}

impl std::fmt::Debug for Soap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Soap").field("username", &self.username).finish_non_exhaustive()
    }
}

impl Soap {
    pub fn new(username: &str, password: &str) -> Self {
        let client = crate::integrations::http_client(
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(concat!("Alfred/", env!("CARGO_PKG_VERSION"))),
            None,
        );
        Self { client, username: username.to_owned(), password: password.to_owned(), offset_ms: Mutex::new(0) }
    }

    pub fn set_time_offset(&self, offset: chrono::Duration) {
        *self.offset_ms.lock() = offset.num_milliseconds();
    }

    pub fn time_offset(&self) -> chrono::Duration {
        chrono::Duration::milliseconds(*self.offset_ms.lock())
    }

    fn created(&self) -> String {
        (chrono::Utc::now() + self.time_offset()).format("%Y-%m-%dT%H:%M:%SZ").to_string()
    }

    fn header(&self, auth: bool, extra: &str) -> String {
        let mut h = String::new();
        if auth && !self.username.is_empty() {
            let mut nonce = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut nonce);
            h.push_str(&security_header(&self.username, &self.password, &nonce, &self.created()));
        }
        h.push_str(extra);
        h
    }

    /// Call an operation with WS-Security; returns the first element of the Body.
    pub async fn call(&self, url: &str, action: &str, body: &str) -> Result<Element> {
        self.request(url, action, body, true, "", DEFAULT_TIMEOUT).await
    }

    /// Call without a UsernameToken (GetSystemDateAndTime).
    pub async fn call_anonymous(&self, url: &str, action: &str, body: &str) -> Result<Element> {
        self.request(url, action, body, false, "", DEFAULT_TIMEOUT).await
    }

    /// Call with WS-Addressing headers (event service), custom timeout.
    pub async fn call_wsa(&self, url: &str, action: &str, body: &str, timeout: Duration) -> Result<Element> {
        let wsa =
            format!("<wsa:Action>{}</wsa:Action><wsa:MessageID>urn:uuid:{}</wsa:MessageID><wsa:To>{}</wsa:To>", escape(action), random_uuid(), escape(url));
        self.request(url, action, body, true, &wsa, timeout).await
    }

    async fn request(&self, url: &str, action: &str, body: &str, auth: bool, extra_header: &str, timeout: Duration) -> Result<Element> {
        let parsed = url::Url::parse(url).map_err(|_| anyhow!("invalid service URL {}", redact_url(url)))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            bail!("unsupported service URL scheme {}", parsed.scheme());
        }
        let ct = format!("application/soap+xml; charset=utf-8; action=\"{action}\"");
        let send = |authz: Option<String>| {
            // A fresh nonce for every attempt.
            let env = envelope(&self.header(auth, extra_header), body);
            let mut req = self.client.post(parsed.clone()).timeout(timeout).header(CONTENT_TYPE, ct.clone()).body(env);
            if let Some(a) = authz {
                req = req.header(AUTHORIZATION, a);
            }
            req.send()
        };
        let mut res = send(None).await.map_err(clean)?;
        if res.status() == StatusCode::UNAUTHORIZED {
            let challenge = res.headers().get_all(WWW_AUTHENTICATE).iter().filter_map(|h| h.to_str().ok()).find_map(DigestChallenge::parse);
            match challenge {
                Some(ch) if !self.username.is_empty() => {
                    let path = match parsed.query() {
                        Some(q) => format!("{}?{q}", parsed.path()),
                        None => parsed.path().to_owned(),
                    };
                    let authz = ch.respond("POST", &path, &self.username, &self.password, 1, &crate::integrations::digest::cnonce());
                    res = send(Some(authz)).await.map_err(clean)?;
                }
                _ => {}
            }
        }
        let status = res.status();
        if let Some(len) = res.content_length() {
            if len as usize > MAX_BODY {
                bail!("SOAP response too large");
            }
        }
        let bytes = res.bytes().await.map_err(clean)?;
        if bytes.len() > MAX_BODY {
            bail!("SOAP response too large");
        }
        let text = String::from_utf8_lossy(&bytes);
        let doc = xml::parse(&text).ok();
        if let Some(f) = doc.as_ref().and_then(parse_fault) {
            return Err(f.into());
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(HttpUnauthorized.into());
        }
        if !status.is_success() {
            bail!("HTTP {status} from {}", redact_url(url));
        }
        let doc = doc.ok_or_else(|| anyhow!("invalid XML from {}", redact_url(url)))?;
        body_child(doc).ok_or_else(|| anyhow!("empty SOAP body from {}", redact_url(url)))
    }
}

/// The first element inside `Envelope/Body`.
pub fn body_child(doc: Element) -> Option<Element> {
    let body = if doc.name == "Envelope" { doc.children.into_iter().find(|c| c.name == "Body")? } else { doc };
    body.children.into_iter().next()
}
