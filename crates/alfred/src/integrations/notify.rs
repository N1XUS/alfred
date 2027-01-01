//! Notifications: `notify.persistent_notification`, `notify.notify` (fan-out)
//! and one `notify.<name>` service per configured target (ntfy, Telegram,
//! Pushover, generic webhook). Every target is also a `notify.*` entity
//! (state: time of the last message) for `notify.send_message`, like HA's
//! notify entities; the UI itself is `notify.alfred_ui`.

use super::{Integration, Meta, SetupCtx};
use crate::core::{slugify, Context, EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// `allow_local`: the server may be on this hub itself (loopback / its own addresses).
    Ntfy {
        url: String,
        topic: String,
        token: Option<String>,
        allow_local: bool,
    },
    Telegram {
        bot_token: String,
        chat_id: String,
    },
    Pushover {
        user_key: String,
        api_token: String,
    },
    Webhook {
        url: String,
        allow_local: bool,
    },
}

impl Target {
    /// Where the target's requests may go (`net_guard`): Telegram / Pushover are fixed public
    /// services; ntfy and webhook URLs reach public and home-network addresses, this hub itself
    /// (loopback, its own addresses) only with `allow_local`; link-local / cloud metadata never.
    pub fn reach(&self) -> crate::net_guard::Reach {
        use crate::net_guard::Reach;
        match self {
            Target::Telegram { .. } | Target::Pushover { .. } => Reach::Public,
            Target::Ntfy { allow_local, .. } | Target::Webhook { allow_local, .. } => {
                if *allow_local {
                    Reach::Local
                } else {
                    Reach::Lan
                }
            }
        }
    }
}

/// A message ready to send.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub message: String,
    pub title: Option<String>,
    pub data: Map<String, Value>,
}

/// HTTP request for a target: (url, headers, body).
pub fn build_request(t: &Target, m: &Message) -> (String, Vec<(String, String)>, String) {
    let json_ct = ("Content-Type".to_owned(), "application/json".to_owned());
    match t {
        Target::Ntfy { url, topic, token, .. } => {
            // JSON publishing (handles non-ASCII titles, unlike headers).
            let mut h = vec![json_ct];
            if let Some(tk) = token {
                h.push(("Authorization".into(), format!("Bearer {tk}")));
            }
            let mut body = m.data.clone();
            if let Some(p) = body.get("priority").and_then(Value::as_str) {
                let n = match p {
                    "min" => 1,
                    "low" => 2,
                    "high" => 4,
                    "max" | "urgent" => 5,
                    other => other.parse().unwrap_or(3),
                };
                body.insert("priority".into(), json!(n));
            }
            if let Some(t) = body.get("tags").and_then(Value::as_str) {
                let tags: Vec<&str> = t.split(',').map(str::trim).filter(|x| !x.is_empty()).collect();
                body.insert("tags".into(), json!(tags));
            }
            body.insert("topic".into(), json!(topic));
            body.insert("message".into(), json!(m.message));
            if let Some(t) = &m.title {
                body.insert("title".into(), json!(t));
            }
            (url.trim_end_matches('/').to_owned(), h, Value::Object(body).to_string())
        }
        Target::Telegram { bot_token, chat_id } => {
            let text = match &m.title {
                Some(t) => format!("{t}\n{}", m.message),
                None => m.message.clone(),
            };
            let mut body = m.data.clone();
            body.insert("chat_id".into(), json!(chat_id));
            body.insert("text".into(), json!(text));
            (format!("https://api.telegram.org/bot{bot_token}/sendMessage"), vec![json_ct], Value::Object(body).to_string())
        }
        Target::Pushover { user_key, api_token } => {
            let mut body = m.data.clone();
            body.insert("token".into(), json!(api_token));
            body.insert("user".into(), json!(user_key));
            body.insert("message".into(), json!(m.message));
            if let Some(t) = &m.title {
                body.insert("title".into(), json!(t));
            }
            ("https://api.pushover.net/1/messages.json".into(), vec![json_ct], Value::Object(body).to_string())
        }
        Target::Webhook { url, .. } => (url.clone(), vec![json_ct], json!({ "title": m.title, "message": m.message, "data": m.data }).to_string()),
    }
}

/// One guarded client per reach (20 s timeout, redirects re-checked, no env proxies).
fn client(reach: crate::net_guard::Reach) -> &'static reqwest::Client {
    use crate::net_guard::{client_reach, Reach};
    static PUBLIC: Lazy<reqwest::Client> = Lazy::new(|| client_reach(Reach::Public, std::time::Duration::from_secs(20)));
    static LAN: Lazy<reqwest::Client> = Lazy::new(|| client_reach(Reach::Lan, std::time::Duration::from_secs(20)));
    static LOCAL: Lazy<reqwest::Client> = Lazy::new(|| client_reach(Reach::Local, std::time::Duration::from_secs(20)));
    match reach {
        Reach::Public => &PUBLIC,
        Reach::Lan => &LAN,
        Reach::Local => &LOCAL,
    }
}

pub async fn send(t: &Target, m: &Message) -> Result<()> {
    let (url, headers, body) = build_request(t, m);
    let u = url::Url::parse(&url).map_err(|e| anyhow!("invalid url: {e}"))?;
    if !matches!(u.scheme(), "http" | "https") {
        bail!("only http(s) URLs are supported");
    }
    let reach = t.reach();
    crate::net_guard::check_url_reach(&u, reach)?;
    // The URL may carry a secret (a bot token in the path, a webhook key): errors name the host only.
    let host = u.host_str().unwrap_or("the server").to_owned();
    let mut rb = client(reach).post(u).body(body);
    for (k, v) in &headers {
        rb = rb.header(k, v);
    }
    let mut res = rb.send().await.map_err(|e| match crate::net_guard::msg_in(&e) {
        Some(m) => crate::i18n::error(m),
        None => anyhow!("request to {host} failed: {}", super::rest::error_chain(&e.without_url())),
    })?;
    let status = res.status().as_u16();
    if !(200..300).contains(&status) {
        bail!("HTTP {status}: {}", snippet(&mut res).await);
    }
    Ok(())
}

/// The start of an error page: at most 200 characters, whatever the server sends.
async fn snippet(res: &mut reqwest::Response) -> String {
    let mut buf = vec![];
    while let Ok(Some(chunk)) = res.chunk().await {
        buf.extend_from_slice(&chunk[..chunk.len().min(1024 - buf.len())]);
        if buf.len() >= 1024 {
            break;
        }
    }
    String::from_utf8_lossy(&buf).chars().take(200).collect()
}

/// Configured targets: entry id → (service name, target).
static TARGETS: Lazy<Mutex<BTreeMap<String, (String, Target)>>> = Lazy::new(Default::default);

fn message_from(call: &crate::core::ServiceCall) -> Result<Message> {
    let message = match call.data.get("message") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(v) if !v.is_null() && !v.is_string() => v.to_string(),
        _ => bail!("message required"),
    };
    Ok(Message {
        message,
        title: call.get_str("title").map(str::to_owned),
        data: call.data.get("data").and_then(Value::as_object).cloned().unwrap_or_default(),
    })
}

fn fields() -> Value {
    json!({
        "message": { "description": "Message text", "example": "The washing machine is done", "required": true },
        "title": { "description": "Title", "example": "Laundry" },
        "data": { "description": "Extra, target specific options", "example": {"priority": "high"} }
    })
}

/// The user's title, else "Notification" from the hub catalog (title key in `i18n`; the message is the user's).
fn title_or_default(title: Option<String>) -> (String, Option<Value>) {
    match title {
        Some(t) => (t, None),
        None => {
            let m = crate::i18n::Msg::new("integrations.notify.default_title");
            (m.en(), Some(crate::i18n::fields(&[("title", &m)])))
        }
    }
}

/// A UI (inbox) notification for a notify call without a target.
fn notify_ui(hub: &Arc<Hub>, m: &Message) {
    let (title, i18n) = title_or_default(m.title.clone());
    hub.notify_with(crate::core::notifications::NewNotification { title, message: m.message.clone(), source: "hub".into(), i18n, ..Default::default() });
}

/// HA's `persistent_notification.create / dismiss / dismiss_all / mark_read` over the hub's notification store.
fn register_persistent_notification_services(hub: &Arc<Hub>) {
    use crate::core::notifications::NewNotification;
    let id_field = || json!({ "description": "Id: a new notification with the same id replaces the old one", "example": "washer_done" });
    hub.register_service_access(
        crate::core::Access::Home,
        "persistent_notification",
        "create",
        "Create notification",
        "Show a notification in the Alfred inbox until it is dismissed",
        json!({
            "message": { "description": "Message text", "example": "The washing machine is done", "required": true },
            "title": { "description": "Title", "example": "Laundry" },
            "notification_id": id_field(),
            "link": { "description": "Where to look: a UI route (#/energy) or a web link", "example": "#/energy" }
        }),
        crate::service_fn!(|hub, call| {
            let m = message_from(&call)?;
            // A user's call (not an automation) cannot overwrite hub notices.
            if call.context.user_id.is_some() && call.get_str("notification_id").is_some_and(|id| !hub.notifications.user_may_replace(id)) {
                anyhow::bail!("that notification cannot be replaced");
            }
            let (title, i18n) = title_or_default(m.title);
            let n = hub.notify_with(NewNotification {
                id: call.get_str("notification_id").map(str::to_owned),
                title,
                message: m.message,
                source: "service".into(),
                link: call.get_str("link").map(str::to_owned),
                audience: Default::default(),
                i18n,
            });
            Ok(json!({ "notification_id": n.notification_id }))
        }),
    );
    // Dismiss / mark read act on the shared inbox for everyone: admins (members
    // dismiss and mark read for themselves through the notifications API).
    hub.register_service(
        "persistent_notification",
        "dismiss",
        "Dismiss notification",
        "Remove a notification from the inbox",
        json!({ "notification_id": { "description": "Id of the notification", "example": "washer_done", "required": true } }),
        crate::service_fn!(|hub, call| {
            let id = call.get_str("notification_id").ok_or_else(|| anyhow!("notification_id required"))?;
            Ok(json!({ "dismissed": hub.notifications.dismiss(id) }))
        }),
    );
    hub.register_service(
        "persistent_notification",
        "dismiss_all",
        "Dismiss all notifications",
        "Remove every notification from the inbox",
        json!({}),
        crate::service_fn!(|hub, _call| Ok(json!({ "dismissed": hub.notifications.dismiss_all() }))),
    );
    hub.register_service(
        "persistent_notification",
        "mark_read",
        "Mark notification read",
        "Mark one notification (or all, without an id) as read",
        json!({ "notification_id": { "description": "Id of the notification; all when empty", "example": "washer_done" } }),
        crate::service_fn!(|hub, call| Ok(json!({ "marked": hub.notifications.mark_read(call.get_str("notification_id")) }))),
    );
}

/// Send to every configured target (ntfy, Telegram, Pushover, webhook), not the UI: `{sent, errors}`.
pub async fn send_everywhere(m: &Message) -> Value {
    let targets: Vec<(String, Target)> = TARGETS.lock().values().cloned().collect();
    let results = futures::future::join_all(targets.iter().map(|(name, t)| async move { (name.clone(), send(t, m).await) })).await;
    let errors: Vec<String> = results.into_iter().filter_map(|(n, r)| r.err().map(|e| format!("{n}: {e:#}"))).collect();
    if !errors.is_empty() {
        tracing::warn!("notify.notify: {}", errors.join("; "));
    }
    json!({ "sent": targets.len() - errors.len(), "errors": errors })
}

fn register_base_services(hub: &Arc<Hub>) {
    if hub.services.handler("notify", "notify").is_some() {
        return;
    }
    register_persistent_notification_services(hub);
    hub.register_service_access(
        crate::core::Access::Home,
        "notify",
        "persistent_notification",
        "Persistent notification",
        "Show a notification in the Alfred UI",
        fields(),
        crate::service_fn!(|hub, call| {
            let m = message_from(&call)?;
            notify_ui(&hub, &m);
            Ok(Value::Null)
        }),
    );
    hub.register_service_access(
        crate::core::Access::Home,
        "notify",
        "notify",
        "Notify everywhere",
        "Send to every configured notification target and the UI",
        fields(),
        crate::service_fn!(|hub, call| {
            let m = message_from(&call)?;
            notify_ui(&hub, &m);
            Ok(send_everywhere(&m).await)
        }),
    );
}

/// A notify entity: `notify.send_message` delivers to its target (or the UI).
struct NotifyEntity {
    owner: String,
    target: Option<Target>,
}

#[async_trait]
impl EntityOwner for NotifyEntity {
    fn owner_name(&self) -> String {
        self.owner.clone()
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        if call.service != "send_message" {
            bail!("notify entities only support send_message");
        }
        let m = message_from(&call)?;
        match &self.target {
            Some(t) => send(t, &m).await?,
            None => notify_ui(&hub, &m),
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        for id in &call.entity_ids {
            let attrs = hub.states.get(id).map(|s| s.attributes).unwrap_or_default();
            hub.set_state(id, &now, attrs, call.context.clone());
        }
        Ok(Value::Null)
    }
}

fn add_notify_entity(ctx: &mut SetupCtx, unique_id: &str, name: &str, target: Option<Target>) {
    let owner: Arc<dyn EntityOwner> = Arc::new(NotifyEntity { owner: format!("notify:{}", ctx.entry.entry_id), target });
    let id = ctx.add_entity(unique_id, "notify", name, None, None, Some(owner));
    let attrs = crate::integrations::helpers_ext::base_attrs(name, None);
    ctx.hub.set_state(&id, "unknown", attrs, Context::new());
}

/// Removes the target from the fan-out list when the entry unloads.
struct TargetGuard(String);

impl Drop for TargetGuard {
    fn drop(&mut self) {
        TARGETS.lock().remove(&self.0);
    }
}

pub fn target_from_options(o: &Map<String, Value>) -> Result<Target> {
    let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
    let need = |k: &str| s(k).ok_or_else(|| anyhow!("'{k}' is required"));
    let allow_local = o.get("allow_local").and_then(Value::as_bool).unwrap_or(false);
    Ok(match s("kind").as_deref() {
        Some("ntfy") => Target::Ntfy { url: s("url").unwrap_or_else(|| "https://ntfy.sh".into()), topic: need("topic")?, token: s("token"), allow_local },
        Some("telegram") => Target::Telegram {
            bot_token: need("bot_token")?,
            chat_id: o
                .get("chat_id")
                .and_then(|v| v.as_str().map(str::to_owned).or_else(|| v.as_i64().map(|i| i.to_string())))
                .ok_or_else(|| anyhow!("'chat_id' is required"))?,
        },
        Some("pushover") => Target::Pushover { user_key: need("user_key")?, api_token: need("api_token")? },
        Some("webhook") => {
            let url = need("url")?;
            url::Url::parse(&url).map_err(|e| anyhow!("invalid url: {e}"))?;
            Target::Webhook { url, allow_local }
        }
        Some(k) => bail!("unknown kind '{k}'"),
        None => bail!("'kind' is required"),
    })
}

pub struct Notify;

const META: Meta = Meta::new(
    "notify",
    "Notifications",
    "Send notifications via ntfy, Telegram, Pushover or a webhook. Each target becomes a notify.<name> service; notify.notify sends to all.",
)
.auto_setup();

#[async_trait]
impl Integration for Notify {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "kind": { "type": "string", "title": "Service", "enum": ["ntfy", "telegram", "pushover", "webhook"] },
                "name": { "type": "string", "title": "Name (service becomes notify.<name>)" },
                "url": { "type": "string", "title": "URL (ntfy server, default https://ntfy.sh; webhook URL)", "format": "uri" },
                "topic": { "type": "string", "title": "ntfy topic" },
                "token": { "type": "string", "title": "ntfy access token", "format": "password" },
                "bot_token": { "type": "string", "title": "Telegram bot token", "format": "password" },
                "chat_id": { "type": "string", "title": "Telegram chat id" },
                "user_key": { "type": "string", "title": "Pushover user key", "format": "password" },
                "api_token": { "type": "string", "title": "Pushover API token", "format": "password" },
                "allow_local": { "type": "boolean", "title": "Allow addresses on this hub", "default": false, "description": "Needed only for an ntfy server or webhook running on this hub itself (localhost). Home network addresses work without it." }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        register_base_services(&ctx.hub);
        if ctx.opt_str("kind").is_none() {
            // The automatically created entry provides the base services and the UI entity.
            add_notify_entity(ctx, "alfred_ui", "Alfred UI", None);
            return Ok(());
        }
        let target = target_from_options(&ctx.entry.options)?;
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let service = slugify(&name);
        if matches!(service.as_str(), "notify" | "persistent_notification") {
            bail!("'{name}' is a reserved notify service name");
        }
        let entry_id = ctx.entry.entry_id.clone();
        if TARGETS.lock().iter().any(|(id, (s, _))| *s == service && *id != entry_id) {
            bail!("notify.{service} already exists");
        }
        TARGETS.lock().insert(entry_id.clone(), (service.clone(), target.clone()));
        add_notify_entity(ctx, "target", &name, Some(target.clone()));
        let guard = TargetGuard(entry_id);
        ctx.spawn(async move {
            let _guard = guard;
            futures::future::pending::<()>().await;
        });
        ctx.add_service_access(
            crate::core::Access::Home,
            "notify",
            &service,
            &format!("Notify {name}"),
            &format!("Send a notification via {name}"),
            fields(),
            Arc::new(move |_hub: Arc<Hub>, call: crate::core::ServiceCall| {
                let target = target.clone();
                Box::pin(async move {
                    let m = message_from(&call)?;
                    send(&target, &m).await?;
                    Ok(Value::Null)
                }) as futures::future::BoxFuture<'static, Result<Value>>
            }),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg() -> Message {
        let mut data = Map::new();
        data.insert("priority".into(), json!("high"));
        data.insert("tags".into(), json!(["warning", "house"]));
        Message { message: "Door open".into(), title: Some("Alert".into()), data }
    }

    #[tokio::test]
    async fn a_long_error_page_in_any_language_is_cut() {
        // Byte 200 is in the middle of a letter.
        let body = format!("x{}", "ж".repeat(4000));
        let res = axum::http::Response::builder().status(500).body(body).unwrap();
        let got = snippet(&mut res.into()).await;
        assert_eq!(got.chars().count(), 200);
        assert!(got.starts_with("xж"));
    }

    #[test]
    fn builds_target_requests() {
        let (url, h, body) =
            build_request(&Target::Ntfy { url: "https://ntfy.sh/".into(), topic: "home".into(), token: Some("tk".into()), allow_local: false }, &msg());
        assert_eq!(url, "https://ntfy.sh");
        assert!(h.contains(&("Authorization".into(), "Bearer tk".into())));
        let b: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(b, json!({"topic": "home", "message": "Door open", "title": "Alert", "priority": 4, "tags": ["warning", "house"]}));

        let (url, _, body) = build_request(&Target::Telegram { bot_token: "123:abc".into(), chat_id: "42".into() }, &msg());
        assert_eq!(url, "https://api.telegram.org/bot123:abc/sendMessage");
        let b: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(b["chat_id"], "42");
        assert_eq!(b["text"], "Alert\nDoor open");

        let (_, _, body) = build_request(&Target::Pushover { user_key: "u".into(), api_token: "t".into() }, &msg());
        let b: Value = serde_json::from_str(&body).unwrap();
        assert_eq!((b["user"].as_str(), b["token"].as_str(), b["title"].as_str(), b["priority"].as_str()), (Some("u"), Some("t"), Some("Alert"), Some("high")));

        let (url, _, body) = build_request(&Target::Webhook { url: "http://x/hook".into(), allow_local: false }, &msg());
        assert_eq!(url, "http://x/hook");
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["message"], "Door open");
    }

    #[test]
    fn targets_from_options() {
        let o = |v: Value| v.as_object().cloned().unwrap();
        assert_eq!(
            target_from_options(&o(json!({"kind": "ntfy", "topic": "t"}))).unwrap(),
            Target::Ntfy { url: "https://ntfy.sh".into(), topic: "t".into(), token: None, allow_local: false }
        );
        assert_eq!(
            target_from_options(&o(json!({"kind": "telegram", "bot_token": "b", "chat_id": 5}))).unwrap(),
            Target::Telegram { bot_token: "b".into(), chat_id: "5".into() }
        );
        assert!(target_from_options(&o(json!({"kind": "pushover", "user_key": "u"}))).is_err());
        assert!(target_from_options(&o(json!({"kind": "webhook", "url": "not a url"}))).is_err());
    }

    /// HTTP server on 127.0.0.1 answering 200 to every request; counts requests.
    async fn hook_server() -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = l.accept().await else { return };
                h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let _ = s.read(&mut buf).await;
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
                });
            }
        });
        (port, hits)
    }

    #[tokio::test]
    async fn targets_cannot_reach_this_hub_unless_allowed() {
        let (port, hits) = hook_server().await;
        let m = msg();
        for url in
            [format!("http://127.0.0.1:{port}/api/webhook/x"), format!("http://localhost:{port}/hook"), "http://169.254.169.254/latest/meta-data/".into()]
        {
            let hook = Target::Webhook { url: url.clone(), allow_local: false };
            assert!(send(&hook, &m).await.is_err(), "{url}");
            let ntfy = Target::Ntfy { url: url.clone(), topic: "t".into(), token: None, allow_local: false };
            assert!(send(&ntfy, &m).await.is_err(), "{url}");
        }
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing on this hub was called");
        // Link-local stays refused even when this hub's addresses are allowed.
        assert!(send(&Target::Webhook { url: "http://169.254.169.254/".into(), allow_local: true }, &m).await.is_err());
        // The switch allows a server on this hub.
        send(&Target::Webhook { url: format!("http://127.0.0.1:{port}/hook"), allow_local: true }, &m).await.unwrap();
        send(&Target::Ntfy { url: format!("http://localhost:{port}"), topic: "t".into(), token: None, allow_local: true }, &m).await.unwrap();
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
        let o = |v: Value| v.as_object().cloned().unwrap();
        assert_eq!(target_from_options(&o(json!({"kind": "webhook", "url": "http://x/"}))).unwrap().reach(), crate::net_guard::Reach::Lan);
        assert_eq!(
            target_from_options(&o(json!({"kind": "webhook", "url": "http://x/", "allow_local": true}))).unwrap().reach(),
            crate::net_guard::Reach::Local
        );
    }

    #[tokio::test]
    async fn ui_notify_entity_sends_message() {
        use crate::integrations::helpers_ext::testutil::{call, hub, setup, state};
        let (hub, _d) = hub();
        let _ctx = setup(&hub, &Notify, "notify", "base", json!({})).await.unwrap();
        assert_eq!(state(&hub, "notify.alfred_ui"), "unknown");
        call(&hub, "notify", "send_message", json!({"entity_id": "notify.alfred_ui", "message": "Door left open", "title": "Hall"})).await.unwrap();
        let st = state(&hub, "notify.alfred_ui");
        assert!(chrono::DateTime::parse_from_rfc3339(&st).is_ok(), "{st}");
        assert!(call(&hub, "notify", "send_message", json!({"entity_id": "notify.alfred_ui"})).await.is_err());
        // The UI target lands in the inbox.
        assert_eq!(hub.notifications.list()[0].message, "Door left open");
    }

    #[tokio::test]
    async fn persistent_notification_services() {
        use crate::integrations::helpers_ext::testutil::{call, hub, setup};
        let (hub, _d) = hub();
        let _ctx = setup(&hub, &Notify, "notify", "base", json!({})).await.unwrap();
        call(&hub, "persistent_notification", "create", json!({"message": "Washer done", "title": "Laundry", "notification_id": "washer", "link": "#/energy"}))
            .await
            .unwrap();
        call(&hub, "persistent_notification", "create", json!({"message": "Dryer done"})).await.unwrap();
        let l = hub.notifications.list();
        assert_eq!(l.len(), 2);
        assert_eq!(
            (l[1].notification_id.as_str(), l[1].title.as_str(), l[1].link.as_deref(), l[1].source.as_str()),
            ("washer", "Laundry", Some("#/energy"), "service")
        );
        assert_eq!(l[0].title, "Notification");
        // The default title is translatable; the user's own title and message are not.
        assert_eq!(l[0].i18n, Some(json!({ "title": "integrations.notify.default_title" })));
        assert_eq!(l[1].i18n, None);
        call(&hub, "persistent_notification", "mark_read", json!({})).await.unwrap();
        assert_eq!(hub.notifications.unread(), 0);
        call(&hub, "persistent_notification", "dismiss", json!({"notification_id": "washer"})).await.unwrap();
        assert_eq!(hub.notifications.list().len(), 1);
        assert!(call(&hub, "persistent_notification", "dismiss", json!({})).await.is_err());
        call(&hub, "persistent_notification", "dismiss_all", json!({})).await.unwrap();
        assert!(hub.notifications.list().is_empty());
    }
}
