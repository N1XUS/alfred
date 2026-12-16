//! HAP-over-IP server: HTTP/1.1 on plain TCP until pair-verify completes,
//! then ChaCha20-Poly1305 frames both ways. Endpoints: `/pair-setup`,
//! `/pair-verify`, `/pairings`, `/accessories`, `/characteristics` (GET/PUT,
//! `ev` subscriptions → `EVENT/1.0` notifications), `/identify`, `/prepare`.

use super::bridge::Bridge;
use super::crypto::Cipher;
use super::pairing::{self, PairingsOutcome, SetupOutcome, SetupSession, VerifySession};
use super::tlv;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

const MAX_CONNECTIONS: usize = 32;
const MAX_HEADER: usize = 16 * 1024;
const MAX_BODY: usize = 256 * 1024;

pub const HAP_JSON: &str = "application/hap+json";
pub const TLV8: &str = "application/pairing+tlv8";

// HAP status codes.
const OK: i64 = 0;
const INSUFFICIENT_PRIVILEGES: i64 = -70401;
const RESOURCE_BUSY: i64 = -70403;
const READ_ONLY: i64 = -70404;
const WRITE_ONLY: i64 = -70405;
const NO_NOTIFY: i64 = -70406;
const NOT_FOUND: i64 = -70409;
const INVALID_VALUE: i64 = -70410;

/// Accept loop. Connection tasks live in a `JoinSet`, so aborting this task
/// (entry unload) closes every session.
pub async fn serve(bridge: Arc<Bridge>, listener: TcpListener) {
    let mut conns = JoinSet::new();
    loop {
        tokio::select! {
            r = listener.accept() => match r {
                Ok((stream, peer)) => {
                    if conns.len() >= MAX_CONNECTIONS {
                        tracing::debug!("homekit {}: too many connections, refusing {peer}", bridge.name);
                        continue;
                    }
                    let _ = stream.set_nodelay(true);
                    let b = bridge.clone();
                    conns.spawn(async move { Conn::new(b).run(stream).await });
                }
                Err(e) => {
                    tracing::warn!("homekit {}: accept: {e}", bridge.name);
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
            },
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
        }
    }
}

pub struct Request {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Parse one complete request from the front of `buf` (consumed).
pub fn parse_request(buf: &mut Vec<u8>) -> Result<Option<Request>, &'static str> {
    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if buf.len() > MAX_HEADER { Err("header too large") } else { Ok(None) };
    };
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| "bad header")?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().ok_or("empty request")?.split(' ');
    let method = first.next().ok_or("no method")?.to_owned();
    let target = first.next().ok_or("no path")?.to_owned();
    let mut len = 0usize;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().map_err(|_| "bad content-length")?;
            }
        }
    }
    if len > MAX_BODY {
        return Err("body too large");
    }
    if buf.len() < end + 4 + len {
        return Ok(None);
    }
    let body = buf[end + 4..end + 4 + len].to_vec();
    buf.drain(..end + 4 + len);
    let (path, q) = target.split_once('?').unwrap_or((&target, ""));
    let query = url::form_urlencoded::parse(q.as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    Ok(Some(Request { method, path: path.to_owned(), query, body }))
}

pub fn response(status: u16, content_type: &str, body: &[u8]) -> Vec<u8> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        207 => "Multi-Status",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        422 => "Unprocessable Entity",
        470 => "Connection Authorization Required",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    if status == 204 {
        return b"HTTP/1.1 204 No Content\r\n\r\n".to_vec();
    }
    let mut out = format!("HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(body);
    out
}

fn json_response(status: u16, v: &Value) -> Vec<u8> {
    response(status, HAP_JSON, v.to_string().as_bytes())
}

pub fn event_message(changes: &[(u64, u64, Value)]) -> Vec<u8> {
    let chars: Vec<Value> = changes.iter().map(|(a, i, v)| json!({ "aid": a, "iid": i, "value": v })).collect();
    let body = json!({ "characteristics": chars }).to_string();
    let mut out = format!("EVENT/1.0 200 OK\r\nContent-Type: {HAP_JSON}\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend(body.into_bytes());
    out
}

struct Session {
    read: Cipher,
    write: Cipher,
    controller: String,
}

pub struct Conn {
    bridge: Arc<Bridge>,
    id: u64,
    setup: Option<SetupSession>,
    verify: Option<VerifySession>,
    session: Option<Session>,
    subs: HashSet<(u64, u64)>,
}

/// Idle limit for connections that have not completed pair-verify.
pub const IDLE_BEFORE_VERIFY: std::time::Duration = std::time::Duration::from_secs(30);

impl Drop for Conn {
    fn drop(&mut self) {
        self.bridge.sessions.lock().remove(&self.id);
        let mut owner = self.bridge.setup_owner.lock();
        if *owner == Some(self.id) {
            *owner = None;
        }
    }
}

impl Conn {
    pub fn new(bridge: Arc<Bridge>) -> Self {
        let id = bridge.next_conn.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self { bridge, id, setup: None, verify: None, session: None, subs: HashSet::new() }
    }

    async fn run(mut self, stream: TcpStream) {
        let (mut rd, mut wr) = stream.into_split();
        let mut events = self.bridge.events.subscribe();
        let mut kicks = self.bridge.kicks.subscribe();
        let mut raw: Vec<u8> = Vec::new();
        let mut plain: Vec<u8> = Vec::new();
        let mut tmp = vec![0u8; 4096];
        // Until pair-verify succeeds a silent client is dropped after IDLE_BEFORE_VERIFY
        // (a stalled pair-setup would otherwise hold `setup_owner` and block everyone).
        let limit = std::time::Duration::from_millis(self.bridge.idle_before_verify_ms.load(std::sync::atomic::Ordering::Relaxed));
        let idle = tokio::time::sleep(limit);
        tokio::pin!(idle);
        loop {
            tokio::select! {
                () = &mut idle, if self.session.is_none() => {
                    tracing::debug!("homekit {}: closing idle unverified connection", self.bridge.name);
                    break;
                }
                r = rd.read(&mut tmp) => {
                    let n = match r { Ok(0) | Err(_) => break, Ok(n) => n };
                    idle.as_mut().reset(tokio::time::Instant::now() + limit);
                    if let Some(s) = self.session.as_mut() {
                        raw.extend_from_slice(&tmp[..n]);
                        match s.read.decrypt(&mut raw) {
                            Ok(p) => plain.extend(p),
                            Err(_) => break,
                        }
                    } else {
                        plain.extend_from_slice(&tmp[..n]);
                    }
                    loop {
                        let req = match parse_request(&mut plain) {
                            Ok(Some(r)) => r,
                            Ok(None) => break,
                            Err(_) => {
                                let _ = self.send(&mut wr, response(400, HAP_JSON, b"")).await;
                                return self.close();
                            }
                        };
                        let (resp, upgrade) = self.handle(req);
                        if self.send(&mut wr, resp).await.is_err() {
                            return self.close();
                        }
                        if let Some(v) = upgrade {
                            self.bridge.sessions.lock().insert(self.id, v.controller.clone());
                            self.session = Some(Session { read: Cipher::new(v.read_key), write: Cipher::new(v.write_key), controller: v.controller });
                            // Bytes after the verify request (unlikely) were plaintext-parsed; keep framing clean.
                            raw = std::mem::take(&mut plain);
                        }
                    }
                }
                ev = events.recv(), if self.session.is_some() => {
                    match ev {
                        Ok(batch) => {
                            let (origin, changes) = &*batch;
                            if *origin == self.id { continue; }
                            let mine: Vec<_> = changes.iter().filter(|(a, i, _)| self.subs.contains(&(*a, *i))).cloned().collect();
                            if !mine.is_empty() && self.send(&mut wr, event_message(&mine)).await.is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(_) => break,
                    }
                }
                k = kicks.recv() => {
                    if let Ok(id) = k {
                        if self.session.as_ref().is_some_and(|s| s.controller == id) {
                            break;
                        }
                    }
                }
            }
        }
        self.close();
    }

    fn close(self) {
        // Cleanup is in Drop, so an aborted connection task releases too.
    }

    async fn send(&mut self, wr: &mut tokio::net::tcp::OwnedWriteHalf, data: Vec<u8>) -> std::io::Result<()> {
        let out = match self.session.as_mut() {
            Some(s) => s.write.encrypt(&data),
            None => data,
        };
        wr.write_all(&out).await
    }

    /// Handle one request. Returns the response and, after a successful
    /// pair-verify, the keys to switch to (after the response is sent).
    pub fn handle(&mut self, req: Request) -> (Vec<u8>, Option<pairing::Verified>) {
        let b = self.bridge.clone();
        match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/pair-setup") => {
                {
                    let mut owner = b.setup_owner.lock();
                    match *owner {
                        Some(o) if o != self.id => {
                            return (response(200, TLV8, &tlv::encode(&[(tlv::STATE, &[2]), (tlv::ERROR, &[tlv::ERR_BUSY])])), None);
                        }
                        _ => *owner = Some(self.id),
                    }
                }
                let SetupOutcome::Reply { body, paired, changed } = {
                    let mut p = b.persist.lock();
                    pairing::pair_setup(&mut p, &mut self.setup, &req.body)
                };
                if self.setup.is_none() {
                    *b.setup_owner.lock() = None;
                }
                if changed && !paired {
                    b.save();
                }
                if paired {
                    b.save();
                    b.advertise();
                    tracing::info!("homekit {}: paired with a controller", b.name);
                    b.hub.notify_msg(
                        crate::i18n::Msg::new("integrations.homekit.paired.title"),
                        crate::i18n::Msg::new("integrations.homekit.paired.message").p("name", b.name.clone()),
                    );
                }
                (response(200, TLV8, &body), None)
            }
            ("POST", "/pair-verify") => {
                let (body, verified) = {
                    let p = b.persist.lock();
                    pairing::pair_verify(&p, &mut self.verify, &req.body)
                };
                (response(200, TLV8, &body), verified)
            }
            ("POST", "/identify") => {
                if b.persist.lock().is_paired() {
                    (json_response(400, &json!({ "status": INSUFFICIENT_PRIVILEGES })), None)
                } else {
                    (response(204, HAP_JSON, b""), None)
                }
            }
            _ if self.session.is_none() => (json_response(470, &json!({ "status": INSUFFICIENT_PRIVILEGES })), None),
            ("POST", "/pairings") => {
                let controller = self.session.as_ref().map(|s| s.controller.clone()).unwrap_or_default();
                let out = {
                    let mut p = b.persist.lock();
                    pairing::pairings(&mut p, &controller, &req.body)
                };
                let body = match out {
                    PairingsOutcome::Reply(body) => body,
                    PairingsOutcome::Changed { body, removed } => {
                        b.save();
                        b.advertise();
                        for id in removed {
                            let _ = b.kicks.send(id);
                        }
                        body
                    }
                };
                (response(200, TLV8, &body), None)
            }
            ("GET", "/accessories") => {
                let db = b.db.read().clone();
                let accs: Vec<Value> = db.accessories.iter().map(|a| a.to_json(&|c| b.value(a, c))).collect();
                (json_response(200, &json!({ "accessories": accs })), None)
            }
            ("GET", "/characteristics") => (self.get_chars(&req), None),
            ("PUT", "/characteristics") => (self.put_chars(&req), None),
            ("PUT", "/prepare") => (json_response(200, &json!({ "status": OK })), None),
            (_, "/accessories" | "/characteristics" | "/pairings" | "/prepare") => (response(405, HAP_JSON, b""), None),
            _ => (response(404, HAP_JSON, b""), None),
        }
    }

    fn get_chars(&self, req: &Request) -> Vec<u8> {
        let q = |k: &str| req.query.iter().find(|(x, _)| x == k).map(|(_, v)| v.as_str());
        let flag = |k: &str| q(k) == Some("1");
        let Some(ids) = q("id") else { return json_response(400, &json!({ "status": INVALID_VALUE })) };
        let db = self.bridge.db.read().clone();
        let mut any_err = false;
        let mut out = vec![];
        for pair in ids.split(',') {
            let Some((a, i)) = pair.split_once('.').and_then(|(a, i)| Some((a.trim().parse::<u64>().ok()?, i.trim().parse::<u64>().ok()?))) else {
                return json_response(400, &json!({ "status": INVALID_VALUE }));
            };
            let mut o = Map::new();
            o.insert("aid".into(), json!(a));
            o.insert("iid".into(), json!(i));
            match db.get(a).and_then(|acc| acc.char(i).map(|c| (acc, c))) {
                None => {
                    any_err = true;
                    o.insert("status".into(), json!(NOT_FOUND));
                }
                Some((_, c)) if !c.readable() => {
                    any_err = true;
                    o.insert("status".into(), json!(WRITE_ONLY));
                }
                Some((acc, c)) => {
                    o.insert("value".into(), self.bridge.value(acc, c));
                    if flag("meta") {
                        c.meta(&mut o);
                    }
                    if flag("perms") {
                        o.insert("perms".into(), c.perms_json());
                    }
                    if flag("type") {
                        o.insert("type".into(), json!(c.ty));
                    }
                    if flag("ev") {
                        o.insert("ev".into(), json!(self.subs.contains(&(a, i))));
                    }
                    o.insert("status".into(), json!(OK));
                }
            }
            out.push(Value::Object(o));
        }
        if !any_err {
            for o in &mut out {
                if let Some(m) = o.as_object_mut() {
                    m.remove("status");
                }
            }
        }
        json_response(if any_err { 207 } else { 200 }, &json!({ "characteristics": out }))
    }

    fn put_chars(&mut self, req: &Request) -> Vec<u8> {
        let Ok(body) = serde_json::from_slice::<Value>(&req.body) else { return json_response(400, &json!({ "status": INVALID_VALUE })) };
        let Some(items) = body.get("characteristics").and_then(Value::as_array) else { return json_response(400, &json!({ "status": INVALID_VALUE })) };
        let db = self.bridge.db.read().clone();
        let mut statuses = vec![];
        let mut writes = vec![];
        for it in items {
            let (Some(a), Some(i)) = (it.get("aid").and_then(Value::as_u64), it.get("iid").and_then(Value::as_u64)) else {
                statuses.push((0, 0, INVALID_VALUE));
                continue;
            };
            let Some(c) = db.get(a).and_then(|acc| acc.char(i)) else {
                statuses.push((a, i, NOT_FOUND));
                continue;
            };
            let mut status = OK;
            if let Some(ev) = it.get("ev") {
                let on = ev.as_bool().unwrap_or_else(|| ev.as_u64() == Some(1));
                if !c.notifies() {
                    status = NO_NOTIFY;
                } else if on {
                    self.subs.insert((a, i));
                } else {
                    self.subs.remove(&(a, i));
                }
            }
            if let Some(v) = it.get("value") {
                if !c.writable() {
                    status = READ_ONLY;
                } else {
                    match c.accept(v) {
                        Some(v) => writes.push((a, i, v)),
                        None => status = INVALID_VALUE,
                    }
                }
            }
            statuses.push((a, i, status));
        }
        if !writes.is_empty() {
            if self.bridge.sessions.lock().len() > MAX_CONNECTIONS {
                return json_response(
                    207,
                    &json!({ "characteristics": writes.iter().map(|(a, i, _)| json!({"aid": a, "iid": i, "status": RESOURCE_BUSY})).collect::<Vec<_>>() }),
                );
            }
            for (a, i) in self.bridge.write(self.id, writes) {
                if let Some(st) = statuses.iter_mut().find(|(sa, si, _)| *sa == a && *si == i) {
                    st.2 = INSUFFICIENT_PRIVILEGES;
                }
            }
        }
        if statuses.iter().all(|(_, _, s)| *s == OK) {
            return response(204, HAP_JSON, b"");
        }
        let chars: Vec<Value> = statuses.iter().map(|(a, i, s)| json!({ "aid": a, "iid": i, "status": s })).collect();
        json_response(207, &json!({ "characteristics": chars }))
    }
}
