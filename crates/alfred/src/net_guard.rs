//! Outbound URL guard for admin-configured fetchers (calendar feeds, CalDAV, AI provider,
//! WebDAV backups, plugin registries, address search, tunnel self-test): docs/security.md.
//!
//! - Never: link-local (169.254.0.0/16 incl. cloud metadata, fe80::/10), unspecified
//!   (0.0.0.0, ::), multicast, broadcast.
//! - `allow_local = false` (default for new settings): public addresses only
//!   ([`crate::automation::blueprint::is_public_ip`]).
//! - `allow_local = true` ("Allow local network addresses"): LAN, CGNAT, unique-local
//!   **and loopback** (Ollama / Nextcloud on the same machine) too.
//!
//! Enforced on the URL literal, on every DNS answer (the client connects only to the
//! addresses the resolver returned, so DNS rebinding cannot swap them) and on every
//! redirect hop. Env proxies are ignored (they would bypass the resolver).

use crate::automation::blueprint::is_public_ip;
use crate::i18n::Msg;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

/// Redirect hops followed by guarded clients.
const MAX_REDIRECTS: usize = 5;

/// Never reachable, whatever the setting.
fn never(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => v.is_unspecified() || v.is_link_local() || v.is_multicast() || v.is_broadcast(),
        IpAddr::V6(v) => {
            let s = v.segments();
            // 6to4 embeds an IPv4 address: judge that one.
            if s[0] == 0x2002 {
                let [a, b] = s[1].to_be_bytes();
                let [c, d] = s[2].to_be_bytes();
                return never(IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d)));
            }
            v.is_unspecified() || v.is_multicast() || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

/// May a guarded client connect to `ip`?
pub fn ip_allowed(ip: IpAddr, allow_local: bool) -> bool {
    !never(ip) && (allow_local || is_public_ip(ip))
}

fn blocked_msg(host: &str, never: bool) -> Msg {
    if never {
        Msg::new("net.error.never").p("host", host)
    } else {
        Msg::new("net.error.local_blocked").p("host", host)
    }
}

/// The URL's literal IP (if any) is allowed. Host names are checked by the resolver.
pub fn check_url(u: &url::Url, allow_local: bool) -> anyhow::Result<()> {
    let ip: Option<IpAddr> = match u.host() {
        Some(url::Host::Ipv4(v)) => Some(v.into()),
        Some(url::Host::Ipv6(v)) => Some(v.into()),
        _ => None,
    };
    match ip {
        Some(ip) if !ip_allowed(ip, allow_local) => Err(crate::i18n::error(blocked_msg(u.host_str().unwrap_or_default(), never(ip)))),
        _ => Ok(()),
    }
}

/// [`check_url`] for a URL string (invalid URLs pass: the caller reports them).
pub fn check_str(u: &str, allow_local: bool) -> anyhow::Result<()> {
    match url::Url::parse(u) {
        Ok(p) => check_url(&p, allow_local),
        Err(_) => Ok(()),
    }
}

/// The guard's message inside an error's source chain (e.g. a refused DNS answer in a reqwest error).
pub fn msg_in(e: &(dyn std::error::Error + 'static)) -> Option<Msg> {
    let mut cur = Some(e);
    while let Some(c) = cur {
        if let Some(m) = c.downcast_ref::<crate::i18n::MsgError>() {
            return Some(m.0.clone());
        }
        cur = c.source();
    }
    None
}

/// Resolver dropping addresses the setting does not allow.
struct Resolver {
    allow_local: bool,
}

impl reqwest::dns::Resolve for Resolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let allow = self.allow_local;
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let all: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let ok: Vec<std::net::SocketAddr> = all.iter().copied().filter(|a| ip_allowed(a.ip(), allow)).collect();
            if ok.is_empty() {
                let only_never = !all.is_empty() && all.iter().all(|a| never(a.ip()));
                return Err(Box::new(crate::i18n::MsgError(blocked_msg(&host, only_never))) as Box<dyn std::error::Error + Send + Sync>);
            }
            Ok(Box::new(ok.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// A client builder with the guard (resolver, redirect re-checks, no env proxies).
/// Callers add timeouts etc.; a later `.redirect(Policy::none())` is fine.
pub fn builder(allow_local: bool) -> reqwest::ClientBuilder {
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else if !matches!(attempt.url().scheme(), "http" | "https") {
            attempt.error("redirect to a non-http(s) address")
        } else if let Err(e) = check_url(attempt.url(), allow_local) {
            attempt.error(e.to_string())
        } else {
            attempt.follow()
        }
    });
    reqwest::Client::builder().no_proxy().dns_resolver(Arc::new(Resolver { allow_local })).redirect(policy)
}

/// A guarded client with an overall `timeout` (fallback client: same guard, no redirects).
pub fn client(allow_local: bool, timeout: Duration) -> reqwest::Client {
    let fallback = reqwest::Client::builder()
        .no_proxy()
        .dns_resolver(Arc::new(Resolver { allow_local }))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .connect_timeout(timeout.min(Duration::from_secs(10)));
    crate::integrations::http_client_or(builder(allow_local).timeout(timeout).connect_timeout(timeout.min(Duration::from_secs(10))), fallback)
}

/// Migration of settings saved before the guard existed: does `url` point at a local
/// address (private / loopback literal, `localhost`, a name that resolves to one)?
/// Names that do not resolve count as local when they look local (`.local`, `.lan`,
/// single label, …) and also otherwise, so nothing that worked before breaks.
pub async fn points_local(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url.trim()) else { return false };
    let host = match u.host() {
        Some(url::Host::Ipv4(v)) => return !is_public_ip(v.into()),
        Some(url::Host::Ipv6(v)) => return !is_public_ip(v.into()),
        Some(url::Host::Domain(d)) => d.trim_end_matches('.').to_ascii_lowercase(),
        None => return false,
    };
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    let port = u.port_or_known_default().unwrap_or(443);
    let found: Option<Vec<std::net::SocketAddr>> = match tokio::time::timeout(Duration::from_secs(3), tokio::net::lookup_host((host.as_str(), port))).await {
        Ok(Ok(addrs)) => Some(addrs.collect()),
        _ => None,
    };
    found.is_none_or(|v| v.is_empty() || v.iter().any(|a| !is_public_ip(a.ip())))
}

/// Storage flag: settings saved before the guard were migrated.
const K_MIGRATED: &str = "migrations/net_guard_allow_local";

/// One-time migration (run before integrations / the assistant load their settings):
/// fetchers whose saved URL points at a local address get `allow_local = true`, so nothing
/// that worked before breaks. Settings saved later default to public-only. Runs again after
/// restoring a backup taken before the guard (the flag lives in the same database).
pub async fn migrate(hub: &crate::core::Hub) {
    use serde_json::{json, Value};
    if hub.storage.get::<bool>(K_MIGRATED).ok().flatten() == Some(true) {
        return;
    }
    // (storage key, JSON pointer of the URL, JSON pointer of the parent that gets `allow_local`).
    let mut todo: Vec<(String, Value, String, &'static str)> = Vec::new();
    for (k, e) in hub.storage.scan::<Value>("config_entries/").unwrap_or_default() {
        if matches!(e.get("domain").and_then(Value::as_str), Some("ics_calendar" | "caldav")) && e.pointer("/options/allow_local").is_none() {
            if let Some(u) = e.pointer("/options/url").and_then(Value::as_str) {
                let u = u.trim().strip_prefix("webcal://").map_or_else(|| u.trim().to_owned(), |r| format!("https://{r}"));
                todo.push((k, e.clone(), u, "/options"));
            }
        }
    }
    if let Ok(Some(c)) = hub.storage.get::<Value>("ai/config") {
        if let Some(u) = c.get("base_url").and_then(Value::as_str).filter(|u| !u.trim().is_empty()) {
            todo.push(("ai/config".into(), c.clone(), u.to_owned(), ""));
        }
    }
    if let Ok(Some(c)) = hub.storage.get::<Value>("backups/config") {
        if let Some(u) = c.pointer("/webdav/url").and_then(Value::as_str) {
            todo.push(("backups/config".into(), c.clone(), u.to_owned(), "/webdav"));
        }
    }
    let geo = hub.core_config().geocoding;
    let geo_local = async {
        // The built-in public server needs no lookup.
        geo.url != crate::geocode::NOMINATIM && points_local(&geo.url).await
    };
    let (checks, geo_local) = futures::future::join(futures::future::join_all(todo.iter().map(|(_, _, u, _)| points_local(u))), geo_local).await;
    for ((key, mut v, _, at), local) in todo.into_iter().zip(&checks) {
        if let Some(o) = v.pointer_mut(at).and_then(Value::as_object_mut) {
            o.insert("allow_local".into(), json!(*local));
        }
        if *local {
            tracing::info!("{key}: saved address is on the local network; local addresses stay allowed (docs/security.md)");
        }
        if let Err(e) = hub.storage.set(&key, &v) {
            tracing::warn!("net guard migration of {key}: {e:#}");
        }
    }
    if geo_local && !geo.allow_local {
        let mut cfg = hub.core_config();
        cfg.geocoding.allow_local = true;
        if let Err(e) = hub.set_core_config(cfg) {
            tracing::warn!("net guard migration of geocoding: {e:#}");
        }
    }
    let _ = hub.storage.set(K_MIGRATED, &true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn ip_policy() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        for never in
            ["169.254.169.254", "169.254.1.1", "0.0.0.0", "::", "fe80::1", "224.0.0.1", "255.255.255.255", "::ffff:169.254.169.254", "2002:a9fe:a9fe::1"]
        {
            assert!(!ip_allowed(ip(never), true), "{never} with allow_local");
            assert!(!ip_allowed(ip(never), false), "{never}");
        }
        for local in ["127.0.0.1", "::1", "192.168.1.10", "10.0.0.2", "172.16.0.1", "100.64.0.1", "fd00::1", "::ffff:127.0.0.1"] {
            assert!(ip_allowed(ip(local), true), "{local} with allow_local");
            assert!(!ip_allowed(ip(local), false), "{local}");
        }
        for public in ["1.1.1.1", "2606:4700::1111"] {
            assert!(ip_allowed(ip(public), true) && ip_allowed(ip(public), false), "{public}");
        }
    }

    #[test]
    fn url_literals() {
        let u = |s: &str| url::Url::parse(s).unwrap();
        assert!(check_url(&u("http://127.0.0.1:8123/api/config"), false).is_err());
        assert!(check_url(&u("http://127.0.0.1:8123/api/config"), true).is_ok());
        assert!(check_url(&u("http://[::1]/"), false).is_err());
        assert!(check_url(&u("http://169.254.169.254/latest/meta-data/"), true).is_err());
        assert!(check_url(&u("https://example.com/"), false).is_ok(), "names go to the resolver");
        let e = check_url(&u("http://192.168.1.2/"), false).unwrap_err();
        assert_eq!(crate::i18n::msg_of(&e).map(|m| m.key), Some("net.error.local_blocked"));
        let e = check_url(&u("http://169.254.169.254/"), true).unwrap_err();
        assert_eq!(crate::i18n::msg_of(&e).map(|m| m.key), Some("net.error.never"));
    }

    /// One-shot HTTP server on 127.0.0.1 answering `resp` to every request.
    async fn server(resp: String) -> u16 {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = l.accept().await else { return };
                let resp = resp.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = s.read(&mut buf).await;
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn names_and_redirects_are_checked() {
        let port = server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".into()).await;
        // `localhost` resolves to loopback: refused unless local addresses are allowed.
        let e = client(false, Duration::from_secs(5)).get(format!("http://localhost:{port}/")).send().await.unwrap_err();
        assert!(crate::integrations::rest::error_chain(&e).contains("local network"), "{e:?}");
        let ok = client(true, Duration::from_secs(5)).get(format!("http://localhost:{port}/")).send().await.unwrap();
        assert_eq!(ok.status(), 200);
        // A redirect to the metadata service is refused even with local addresses allowed.
        let redir =
            server("HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()).await;
        let e = client(true, Duration::from_secs(5)).get(format!("http://127.0.0.1:{redir}/")).send().await.unwrap_err();
        assert!(e.is_redirect(), "{e:?}");
    }

    #[tokio::test]
    async fn migration_keeps_local_targets_working() {
        use serde_json::{json, Value};
        let (h, _d) = crate::testkit::hub();
        let entry = |id: &str, domain: &str, url: &str| json!({"entry_id": id, "domain": domain, "title": id, "options": {"name": id, "url": url}});
        h.storage.set("config_entries/a", &entry("a", "ics_calendar", "webcal://192.168.1.5/cal.ics")).unwrap();
        h.storage.set("config_entries/b", &entry("b", "caldav", "https://1.1.1.1/dav")).unwrap();
        h.storage.set("config_entries/c", &entry("c", "rest", "http://10.0.0.1/")).unwrap();
        h.storage.set("ai/config", &json!({"provider": "ollama", "base_url": "http://127.0.0.1:11434/v1"})).unwrap();
        h.storage.set("backups/config", &json!({"webdav": {"url": "http://localhost/dav", "username": "u", "password": "p"}})).unwrap();
        let mut cfg = h.core_config();
        cfg.geocoding.url = "http://10.1.2.3:8080".into();
        h.set_core_config(cfg).unwrap();
        migrate(&h).await;
        let get = |k: &str| h.storage.get::<Value>(k).unwrap().unwrap();
        assert_eq!(get("config_entries/a")["options"]["allow_local"], true);
        assert_eq!(get("config_entries/b")["options"]["allow_local"], false);
        assert!(get("config_entries/c")["options"].get("allow_local").is_none(), "other integrations untouched");
        assert_eq!(get("ai/config")["allow_local"], true);
        assert_eq!(get("backups/config")["webdav"]["allow_local"], true);
        assert_eq!(get("backups/config")["webdav"]["password"], "p");
        assert!(h.core_config().geocoding.allow_local);
        // Once only: settings saved afterwards keep their own value.
        h.storage.set("ai/config", &json!({"provider": "ollama", "base_url": "http://127.0.0.1:11434/v1"})).unwrap();
        migrate(&h).await;
        assert!(get("ai/config").get("allow_local").is_none());
        // The public default address search is not opened up.
        let (h2, _d2) = crate::testkit::hub();
        migrate(&h2).await;
        assert!(!h2.core_config().geocoding.allow_local);
    }

    #[tokio::test]
    async fn migration_detects_local_targets() {
        assert!(points_local("http://192.168.1.5/dav").await);
        assert!(points_local("http://127.0.0.1:11434/v1").await);
        assert!(points_local("http://localhost:8080").await);
        assert!(!points_local("https://1.1.1.1/").await);
    }
}
