//! The owner's browser shell (docs/terminal.md): who may use it, from where, and the
//! WebSocket it runs on.
//!
//! - `GET /api/terminal` (owner): on / off, and why it cannot be used here.
//! - `POST /api/terminal/enable` `{password, code?}`, `POST /api/terminal/disable`.
//! - `POST /api/terminal/ticket` `{password, code?}` → a one-time ticket (30 s).
//! - `DELETE /api/terminal/session`: end the running session.
//! - `GET /api/terminal/ws`: the terminal; its first message carries the access token and
//!   the ticket (never the URL).
//!
//! Every refusal is decided here on the server and goes to the access log; what is typed
//! or shown never does. When it is not certain that a request comes straight from the
//! home network, it counts as away.

use super::{via_relay, ApiError, AppState, ClientIp, MsgApiError};
use crate::auth::audit::{kind, AccessEntry, Outcome};
use crate::auth::security::Reauth;
use crate::auth::{Role, User};
use crate::i18n::Msg;
use crate::terminal::End;
use axum::extract::{ConnectInfo, FromRequestParts, State};
use axum::http::{header, request::Parts, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::{IpAddr, SocketAddr};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/terminal", get(status))
        .route("/api/terminal/enable", post(enable))
        .route("/api/terminal/disable", post(disable))
        .route("/api/terminal/ticket", post(ticket))
        .route("/api/terminal/session", delete(end))
        .route("/api/terminal/ws", get(open))
}

// ------------------------------------------------------------------ where from

/// Headers that only a proxy or tunnel adds.
fn is_proxy_header(name: &str) -> bool {
    name.starts_with("x-forwarded")
        || name.starts_with("cf-")
        || matches!(
            name,
            "forwarded" | "via" | "x-real-ip" | "x-client-ip" | "x-cluster-client-ip" | "x-original-forwarded-for" | "true-client-ip" | "cdn-loop"
        )
}

/// Private or loopback address. Link-local and CGNAT / Tailscale ranges are not.
fn is_home_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => v.is_private() || v.is_loopback(),
        IpAddr::V6(v) => v.is_loopback() || (v.segments()[0] & 0xfe00) == 0xfc00,
    }
}

/// `host[:port]` of the request: exactly one `Host` (or the HTTP/2 authority).
fn host_of(parts: &Parts) -> Option<String> {
    let mut hosts = parts.headers.get_all(header::HOST).iter();
    match (hosts.next(), hosts.next()) {
        (Some(h), None) => h.to_str().ok().map(str::to_owned),
        (None, _) => parts.uri.authority().map(|a| a.to_string()),
        _ => None,
    }
}

fn is_home_host(u: &url::Url) -> bool {
    match u.host() {
        Some(url::Host::Ipv4(v)) => is_home_ip(v.into()),
        Some(url::Host::Ipv6(v)) => is_home_ip(v.into()),
        // `alfred.local`, `hub.lan`, or a bare `alfred`.
        Some(url::Host::Domain(d)) => !d.contains('.') || crate::tls::name_allowed(d),
        None => false,
    }
}

/// Why this request does not certainly come straight from the home network (`None`: it does).
fn away(parts: &Parts, trusted_proxies: &[String]) -> Option<&'static str> {
    if parts.extensions.get::<crate::remote::cloudflare::TunnelOrigin>().is_some() {
        return Some("through the tunnel port");
    }
    // The relay / Cloudflare markers themselves (not the general away decision, which
    // also covers the cases below and would hide the specific reason in the access log).
    if parts.headers.contains_key(alfred_tunnel::proto::VIA_HEADER) || parts.headers.contains_key("cf-connecting-ip") {
        return Some("through remote access");
    }
    if parts.headers.keys().any(|k| is_proxy_header(k.as_str())) {
        return Some("through a proxy");
    }
    let Some(peer) = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_canonical()) else {
        return Some("unknown address");
    };
    if !is_home_ip(peer) {
        return Some("not a home network address");
    }
    // The default list holds loopback for a proxy on this machine; that one shows in the headers.
    if !peer.is_loopback() && trusted_proxies.iter().any(|t| t.parse::<IpAddr>().is_ok_and(|t| t.to_canonical() == peer)) {
        return Some("through a proxy");
    }
    // A public host name means something forwards to the hub, whatever headers it left out.
    match host_of(parts).and_then(|h| url::Url::parse(&format!("http://{h}/")).ok()) {
        Some(u) if is_home_host(&u) => None,
        _ => Some("not a home network host name"),
    }
}

/// The page that sent this request was served by this very listener: one `Origin`, same
/// scheme, host and port. Extra CORS origins do not count.
fn same_origin(parts: &Parts) -> bool {
    let mut origins = parts.headers.get_all(header::ORIGIN).iter();
    let (Some(o), None) = (origins.next(), origins.next()) else { return false };
    let Some(origin) = o.to_str().ok().and_then(|o| url::Url::parse(o).ok()) else { return false };
    let tls = parts.extensions.get::<ConnectInfo<crate::tls::TlsPeer>>().is_some();
    let scheme = if tls { "https" } else { "http" };
    let Some(host) = host_of(parts).and_then(|h| url::Url::parse(&format!("{scheme}://{h}/")).ok()) else { return false };
    origin.scheme() == scheme && origin.host().is_some() && origin.host() == host.host() && origin.port_or_known_default() == host.port_or_known_default()
}

/// Where a request comes from and whether its page is the hub's own.
#[derive(Clone)]
struct From {
    away: Option<&'static str>,
    same_origin: bool,
    ip: String,
    relay: bool,
}

impl From {
    async fn of(parts: &mut Parts, s: &AppState) -> From {
        let ip = ClientIp::from_request_parts(parts, s).await.map_or_else(|_| "unknown".into(), |c| c.0);
        From { away: away(parts, &s.cfg.http.trusted_proxies), same_origin: same_origin(parts), ip, relay: via_relay(&parts.headers) }
    }

    fn entry(&self, outcome: Outcome, action: &str) -> AccessEntry {
        AccessEntry::new(kind::TERMINAL, outcome).from(self.relay, Some(&self.ip)).surface("rest").action(action)
    }

    /// Log a refusal (the same one at most once a minute) and answer 403.
    fn refuse(&self, s: &AppState, user: Option<&User>, action: &str, no: &Refusal) -> Response {
        let mut e = self.entry(Outcome::Denied, action).reason(&no.reason);
        if let Some(u) = user {
            e = e.user(u);
        }
        let who = user.map_or("", |u| u.id.as_str());
        s.auth.audit.record_limited(&format!("terminal|{who}|{}|{action}|{}", self.ip, no.reason), e);
        MsgApiError::msg(no.status, Msg::new(no.key)).into_response()
    }
}

/// Why the terminal is refused: for the log, for the person, and for the UI (`blocked`).
struct Refusal {
    status: StatusCode,
    reason: String,
    key: &'static str,
    code: &'static str,
}

fn no(code: &'static str, key: &'static str, reason: impl Into<String>) -> Refusal {
    Refusal { status: StatusCode::FORBIDDEN, reason: reason.into(), key, code }
}

// ------------------------------------------------------------------ who

/// The caller and how they signed in. Only for the owner; everyone else is refused (and
/// logged) here, whatever kind of token they use.
struct OwnerCall {
    user: User,
    token: String,
    /// Signed in with the password in a browser (not a long-lived, app or phone token).
    interactive: bool,
    from: From,
}

impl FromRequestParts<AppState> for OwnerCall {
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, Response> {
        let from = From::of(parts, s).await;
        let found = super::bearer(parts).and_then(|t| s.auth.validate_scoped(&t).map(|(u, i)| (t, u, i)));
        let Some((token, user, info)) = found else {
            return Err(ApiError(StatusCode::UNAUTHORIZED, "invalid or expired token".into()).into_response());
        };
        let action = match parts.uri.path().rsplit('/').next() {
            Some("enable") => "enable",
            Some("disable") => "disable",
            Some("ticket") => "open",
            Some("session") => "end",
            _ => "status",
        };
        if user.role != Role::Owner {
            return Err(from.refuse(s, Some(&user), action, &no("owner", "terminal.error.owner", "owner only")));
        }
        // MCP / OAuth tokens never work outside the MCP endpoint, not even for the status.
        if info.grant.is_some() || info.kind == crate::auth::TokenKind::OauthAccess {
            return Err(from.refuse(s, Some(&user), action, &not_interactive()));
        }
        Ok(OwnerCall { user, token, interactive: info.interactive(), from })
    }
}

fn not_interactive() -> Refusal {
    no("session", "terminal.error.session", "not an interactive sign-in")
}

/// What stands in the way here, whatever the password (`None`: it may be turned on / opened).
fn blocked(s: &AppState, from: &From, interactive: bool) -> Option<Refusal> {
    if !s.terminal.allowed() {
        return Some(no("config", "terminal.error.config", "switched off in the hub's configuration"));
    }
    if !s.terminal.available() {
        return Some(no("unsupported", "terminal.error.unsupported", "not available on this system"));
    }
    if let Some(why) = from.away {
        return Some(no("away", "terminal.error.away", why));
    }
    if !interactive {
        return Some(not_interactive());
    }
    None
}

impl OwnerCall {
    /// Everything but the password: for turning on and opening.
    fn check(&self, s: &AppState) -> Option<Refusal> {
        blocked(s, &self.from, self.interactive)
            .or_else(|| (!self.from.same_origin).then(|| no("origin", "terminal.error.origin", "request from another page or site")))
    }

    /// The fresh password (and code). Wrong ones are logged and throttled.
    async fn reauthenticate(&self, s: &AppState, action: &str, r: Reentry) -> Result<(), Response> {
        let (auth, id, ip) = (s.auth.clone(), self.user.id.clone(), self.from.ip.clone());
        let res = {
            let _one = s.terminal.checking.lock().await;
            // Argon2 is CPU heavy: off the async workers.
            tokio::task::spawn_blocking(move || auth.reauthenticate(&id, &r.password, &r.code, &ip))
                .await
                .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?
        };
        let (status, msg, reason) = match res {
            Ok(()) => return Ok(()),
            Err(Reauth::Incomplete) => return Err(MsgApiError::msg(StatusCode::BAD_REQUEST, Msg::new("terminal.error.incomplete")).into_response()),
            // Not 401: a wrong password must not sign the app out.
            Err(Reauth::Mismatch) => (StatusCode::BAD_REQUEST, Msg::new("terminal.error.mismatch"), "wrong password or code"),
            Err(Reauth::Throttled(s)) => (StatusCode::TOO_MANY_REQUESTS, Msg::new("terminal.error.throttled").p("s", s), "too many attempts"),
        };
        s.auth.audit.record(self.from.entry(Outcome::Failed, action).user(&self.user).reason(reason));
        Err(MsgApiError::msg(status, msg).into_response())
    }
}

/// Password, plus a current authenticator code with two-factor on.
#[derive(Deserialize)]
struct Reentry {
    #[serde(default)]
    password: String,
    #[serde(default)]
    code: String,
}

// ------------------------------------------------------------------ REST

fn view(s: &AppState, c: &OwnerCall) -> Value {
    let t = &s.terminal;
    json!({
        "enabled": t.enabled_for(&c.user.id),
        "blocked": blocked(s, &c.from, c.interactive).map(|r| r.code),
        "code_required": c.user.mfa,
        "active": t.active(),
        "idle_secs": t.limits.idle.as_secs(),
        "max_secs": t.limits.max.as_secs(),
    })
}

async fn status(State(s): State<AppState>, c: OwnerCall) -> Json<Value> {
    Json(view(&s, &c))
}

async fn enable(State(s): State<AppState>, c: OwnerCall, Json(r): Json<Reentry>) -> Result<Json<Value>, Response> {
    if let Some(no) = c.check(&s) {
        return Err(c.from.refuse(&s, Some(&c.user), "enable", &no));
    }
    c.reauthenticate(&s, "enable", r).await?;
    s.terminal.enable(&c.user.id).map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")).into_response())?;
    tracing::warn!("terminal: turned on by {}", c.user.username);
    s.auth.audit.record(c.from.entry(Outcome::Ok, "enable").user(&c.user));
    Ok(Json(view(&s, &c)))
}

/// Turning it off only makes the hub safer: no password, and also from away.
async fn disable(State(s): State<AppState>, c: OwnerCall) -> Result<Json<Value>, Response> {
    if !c.interactive {
        return Err(c.from.refuse(&s, Some(&c.user), "disable", &not_interactive()));
    }
    s.terminal.disable().map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")).into_response())?;
    s.auth.audit.record(c.from.entry(Outcome::Ok, "disable").user(&c.user));
    Ok(Json(view(&s, &c)))
}

/// End the running session from another window (no password, as for turning it off).
async fn end(State(s): State<AppState>, c: OwnerCall) -> Result<Json<Value>, Response> {
    if !c.interactive {
        return Err(c.from.refuse(&s, Some(&c.user), "end", &not_interactive()));
    }
    Ok(Json(json!({ "ended": s.terminal.end(End::Closed) })))
}

async fn ticket(State(s): State<AppState>, c: OwnerCall, Json(r): Json<Reentry>) -> Result<Json<Value>, Response> {
    let refusal = c.check(&s).or_else(|| (!s.terminal.enabled_for(&c.user.id)).then(|| no("disabled", "terminal.error.disabled", "turned off")));
    let refusal = refusal.or_else(|| s.terminal.active().map(|_| busy()));
    if let Some(no) = refusal {
        return Err(c.from.refuse(&s, Some(&c.user), "open", &no));
    }
    c.reauthenticate(&s, "open", r).await?;
    let ticket = s.terminal.issue(&c.user, &c.token);
    Ok(Json(json!({ "ticket": ticket, "expires_in": s.terminal.limits.ticket.as_secs() })))
}

fn busy() -> Refusal {
    Refusal { status: StatusCode::CONFLICT, ..no("busy", "terminal.error.busy", "another session is open") }
}

// ------------------------------------------------------------------ WebSocket

/// The WebSocket handshake. No token is known yet (browsers cannot send one here), so only
/// what does not depend on the person is checked; the rest follows the first message.
async fn open(State(s): State<AppState>, req: axum::extract::Request) -> Response {
    let (mut parts, _) = req.into_parts();
    let from = From::of(&mut parts, &s).await;
    let refusal = blocked(&s, &from, true)
        .or_else(|| (!from.same_origin).then(|| no("origin", "terminal.error.origin", "request from another page or site")))
        // Secrets belong in the first message; a URL ends up in logs and history.
        .or_else(|| parts.uri.query().map(|_| no("origin", "terminal.error.origin", "parameters in the address")));
    if let Some(no) = refusal {
        return from.refuse(&s, None, "open", &no);
    }
    let Ok(waiting) = s.terminal.waiting.clone().try_acquire_owned() else {
        return ApiError(StatusCode::TOO_MANY_REQUESTS, "too many connections are waiting".into()).into_response();
    };
    let ws = match axum::extract::ws::WebSocketUpgrade::from_request_parts(&mut parts, &s).await {
        Ok(ws) => ws.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE),
        Err(e) => return e.into_response(),
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return ws.on_upgrade(move |sock| session::run(s, sock, from, waiting));
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        drop((ws, waiting));
        StatusCode::NOT_IMPLEMENTED.into_response()
    }
}

/// Largest message a browser may send (pastes are sent in pieces).
const MAX_MESSAGE: usize = 64 * 1024;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod session {
    //! One terminal session over its WebSocket.
    //!
    //! Browser → hub: text `{"type":"open","access_token","ticket","cols","rows"}` first, then
    //! binary = typed bytes, text `{"type":"resize","cols","rows"}` and `{"type":"ack","bytes"}`
    //! (output the terminal has drawn). Hub → browser: binary = output, text `{"type":"ready"}`
    //! and `{"type":"exit","reason"}`.
    //!
    //! Memory is bounded: one read buffer, one message being typed, and output is only read
    //! from the shell while less than `limits.window` is unacknowledged. A flood then blocks
    //! the program that writes it.

    use super::*;
    use crate::core::notifications::{Audience, NewNotification};
    use crate::terminal::pty::{Pty, Shell, Size};
    use crate::terminal::{Limits, Slot};
    use axum::extract::ws::{Message, WebSocket};
    use futures::stream::{SplitSink, SplitStream};
    use futures::{SinkExt as _, StreamExt as _};
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    use std::time::Duration;
    use tokio::sync::Notify;
    use tokio::time::{sleep_until, timeout, Instant};

    type Sink = SplitSink<WebSocket, Message>;

    const READ_BUFFER: usize = 16 * 1024;
    /// A browser that takes no data for this long is gone.
    const SEND_TIMEOUT: Duration = Duration::from_secs(30);

    #[derive(Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum FromBrowser {
        Open { access_token: String, ticket: String, cols: u16, rows: u16 },
        Resize { cols: u16, rows: u16 },
        Ack { bytes: usize },
    }

    /// Shared by the two directions of the connection.
    struct Flow {
        /// Output sent and not yet acknowledged.
        unacked: AtomicUsize,
        acked: Notify,
        typed: Mutex<Instant>,
        heard: Mutex<Instant>,
        /// Typed input is waiting for a program to read it: nothing is heard meanwhile.
        stalled: AtomicBool,
    }

    pub async fn run(s: AppState, mut sock: WebSocket, from: From, waiting: tokio::sync::OwnedSemaphorePermit) {
        // Before any check, so a change during them is not missed.
        let changes = s.auth.changes();
        let first = match timeout(s.terminal.limits.hello, sock.recv()).await {
            Ok(Some(Ok(Message::Text(t)))) => serde_json::from_str::<FromBrowser>(&t).ok(),
            _ => None,
        };
        let Some(FromBrowser::Open { access_token, ticket, cols, rows }) = first else {
            return reject(&s, sock, &from, None, no("ticket", "terminal.error.ticket", "no ticket in the first message")).await;
        };
        let Some(user) = s.auth.owner_session(&access_token) else {
            let who = s.auth.validate_scoped(&access_token).map(|(u, _)| u);
            let why = if who.as_ref().is_some_and(|u| u.role != Role::Owner) { no("owner", "terminal.error.owner", "owner only") } else { not_interactive() };
            return reject(&s, sock, &from, who.as_ref(), why).await;
        };
        if !s.terminal.redeem(&ticket, &user, &access_token) {
            return reject(&s, sock, &from, Some(&user), no("ticket", "terminal.error.ticket", "ticket unknown, used or expired")).await;
        }
        let Some(mut slot) = s.terminal.claim(&user, &from.ip) else {
            let why = if s.terminal.active().is_some() { busy() } else { no("disabled", "terminal.error.disabled", "turned off") };
            return reject(&s, sock, &from, Some(&user), why).await;
        };
        // Held until here, so refused connections saying goodbye are bounded too.
        drop(waiting);
        let shell = s.terminal.shell.as_deref().ok_or_else(|| std::io::Error::other("no shell"));
        let mut shell = match shell.and_then(|sh| Shell::spawn(sh, &s.terminal.home, Size::clamped(cols, rows))) {
            Ok(sh) => sh,
            Err(e) => {
                tracing::error!("terminal: starting the shell failed: {e}");
                s.auth.audit.record(from.entry(Outcome::Failed, "open").surface("ws").user(&user).reason("the shell did not start"));
                return tell(&mut sock, json!({ "type": "exit", "reason": "failed" })).await;
            }
        };
        tracing::warn!("terminal: opened by {} from {}", user.username, from.ip);
        s.auth.audit.record(from.entry(Outcome::Ok, "open").surface("ws").user(&user));
        notify_owner(&s, &user, &from.ip);

        let started = Instant::now();
        let (mut sink, mut stream) = sock.split();
        let why = serve(&s, &mut sink, &mut stream, &mut shell, &mut slot, &user, &access_token, changes, started).await;
        // Kill and reap first; the browser hears about it after.
        shell.terminate().await;
        let mins = started.elapsed().as_secs() / 60;
        s.auth.audit.record(from.entry(Outcome::Ok, "close").surface("ws").user(&user).reason(format!("{}, {mins} min", why.as_str())));
        tracing::info!("terminal: closed ({})", why.as_str());
        drop(slot);
        if let Ok(mut sock) = sink.reunite(stream) {
            tell(&mut sock, json!({ "type": "exit", "reason": why })).await;
        }
    }

    /// Last message, then close. What the browser still sends is read and dropped until it closes
    /// too: hanging up on unread data resets the connection, and the reset can overtake the message.
    async fn tell(sock: &mut WebSocket, v: Value) {
        let _ = timeout(Duration::from_secs(2), async {
            let _ = sock.send(Message::Text(v.to_string().into())).await;
            let _ = sock.close().await;
            while let Some(Ok(_)) = sock.recv().await {}
        })
        .await;
    }

    async fn reject(s: &AppState, mut sock: WebSocket, from: &From, user: Option<&User>, no: Refusal) {
        let _ = from.refuse(s, user, "open", &no);
        tell(
            &mut sock,
            json!({ "type": "exit", "reason": "refused", "message": Msg::new(no.key).en(), "i18n": crate::i18n::fields(&[("message", &Msg::new(no.key))]) }),
        )
        .await;
    }

    fn notify_owner(s: &AppState, user: &User, ip: &str) {
        let (title, message) = (Msg::new("terminal.opened.title"), Msg::new("terminal.opened.message").p("name", user.display_name()).p("ip", ip.to_owned()));
        s.hub.notify_with(NewNotification {
            id: Some("terminal_opened".into()),
            title: title.en(),
            message: message.en(),
            source: "hub".into(),
            link: Some("#/settings/security".into()),
            audience: Audience::Users(vec![user.id.clone()]),
            i18n: Some(crate::i18n::fields(&[("title", &title), ("message", &message)])),
        });
    }

    /// Run the session until something ends it.
    #[allow(clippy::too_many_arguments)]
    async fn serve(
        s: &AppState,
        sink: &mut Sink,
        stream: &mut SplitStream<WebSocket>,
        shell: &mut Shell,
        slot: &mut Slot,
        user: &User,
        token: &str,
        changes: tokio::sync::watch::Receiver<()>,
        started: Instant,
    ) -> End {
        let limits = &s.terminal.limits;
        let flow = Flow {
            unacked: AtomicUsize::new(0),
            acked: Notify::new(),
            typed: Mutex::new(started),
            heard: Mutex::new(started),
            stalled: AtomicBool::new(false),
        };
        let Shell { pty, proc } = shell;
        tokio::select! {
            // What ends it from outside is looked at first, however busy the terminal is.
            biased;
            why = slot.stopped() => why,
            () = s.hub.shutdown_wait() => End::Shutdown,
            () = signed_out(s, user, token, changes) => End::SignedOut,
            () = sleep_until(started + limits.max) => End::MaxTime,
            () = idle(&flow, limits.idle) => End::Idle,
            why = input(pty, stream, &flow) => why,
            why = output(pty, sink, &flow, limits) => why,
            () = async {
                proc.wait().await;
                // Its last output is still on the way; background jobs may keep the terminal open.
                tokio::time::sleep(Duration::from_millis(300)).await;
            } => End::Exited,
        }
    }

    /// Resolves once this sign-in may no longer have a terminal: signed out, revoked or
    /// expired, not the owner any more, or the password changed (which keeps the session
    /// that changed it signed in). Checked on every account change, and now and then.
    async fn signed_out(s: &AppState, user: &User, token: &str, mut changes: tokio::sync::watch::Receiver<()>) {
        while s.auth.owner_session(token).is_some_and(|u| u.id == user.id && u.password_hash == user.password_hash) {
            let _ = timeout(s.terminal.limits.recheck, changes.changed()).await;
        }
    }

    async fn idle(flow: &Flow, limit: Duration) {
        loop {
            let until = *flow.typed.lock() + limit;
            if until <= Instant::now() {
                return;
            }
            sleep_until(until).await;
        }
    }

    async fn input(pty: &Pty, stream: &mut SplitStream<WebSocket>, flow: &Flow) -> End {
        while let Some(Ok(m)) = stream.next().await {
            *flow.heard.lock() = Instant::now();
            match m {
                Message::Binary(b) => {
                    *flow.typed.lock() = Instant::now();
                    flow.stalled.store(true, SeqCst);
                    let r = pty.write_all(&b).await;
                    flow.stalled.store(false, SeqCst);
                    *flow.heard.lock() = Instant::now();
                    if r.is_err() {
                        // Nothing is left to type into: the shell's end is noticed elsewhere.
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        return End::Exited;
                    }
                }
                Message::Text(t) => match serde_json::from_str(&t) {
                    Ok(FromBrowser::Resize { cols, rows }) => {
                        let _ = pty.resize(Size::clamped(cols, rows));
                    }
                    Ok(FromBrowser::Ack { bytes }) => {
                        let _ = flow.unacked.fetch_update(SeqCst, SeqCst, |n| Some(n.saturating_sub(bytes)));
                        flow.acked.notify_one();
                    }
                    Ok(FromBrowser::Open { .. }) | Err(_) => {}
                },
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => {}
            }
        }
        End::Disconnected
    }

    async fn send(sink: &mut Sink, m: Message) -> bool {
        matches!(timeout(SEND_TIMEOUT, sink.send(m)).await, Ok(Ok(())))
    }

    async fn output(pty: &Pty, sink: &mut Sink, flow: &Flow, limits: &Limits) -> End {
        if !send(sink, Message::Text(json!({ "type": "ready" }).to_string().into())).await {
            return End::Disconnected;
        }
        let mut buf = vec![0u8; READ_BUFFER];
        let mut ping = tokio::time::interval(limits.ping);
        loop {
            let full = flow.unacked.load(SeqCst) >= limits.window;
            let m = tokio::select! {
                _ = ping.tick() => {
                    if !flow.stalled.load(SeqCst) && flow.heard.lock().elapsed() > limits.ping * 3 {
                        return End::Disconnected;
                    }
                    Message::Ping(Default::default())
                }
                () = flow.acked.notified(), if full => continue,
                r = pty.read(&mut buf), if !full => match r {
                    Ok(n) if n > 0 => {
                        flow.unacked.fetch_add(n, SeqCst);
                        Message::Binary(buf[..n].to_vec().into())
                    }
                    _ => return End::Exited,
                },
            };
            if !send(sink, m).await {
                return End::Disconnected;
            }
        }
    }
}
