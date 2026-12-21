//! Cloudflare Tunnel supervisor tests with a FAKE cloudflared (a shell script printing
//! realistic log lines) and a fake metrics server on 127.0.0.1. No network, no real token.

use super::*;
use axum::routing::get;

/// Looks like a tunnel token (base64 JSON), but is made up.
const TOKEN: &str = "eyJhIjoiZmFrZWFjY291bnQiLCJ0IjoiZmFrZXR1bm5lbCIsInMiOiJmYWtlc2VjcmV0In0FAKE";

fn tuning(dir: &Path, metrics_port: Option<u16>) -> Tuning {
    Tuning {
        backoff_min: Duration::from_millis(100),
        backoff_max: Duration::from_millis(400),
        poll: Duration::from_millis(100),
        stable_after: Duration::from_secs(30),
        recheck_missing: Duration::from_millis(100),
        search_path: Some(vec![dir.to_owned()]),
        metrics_port,
    }
}

/// `<dir>/cloudflared`: records argv / env / pid, logs like cloudflared, then either
/// exits 1 (first run when `<dir>/crash_first` exists) or stays up.
fn fake_cloudflared(dir: &Path) -> PathBuf {
    let d = dir.display();
    let script = format!(
        r#"#!/bin/sh
D="{d}"
echo "$*" >> "$D/argv"
printf '%s' "$TUNNEL_TOKEN" > "$D/token_env"
echo $$ > "$D/pid"
n=$(cat "$D/count" 2>/dev/null || echo 0); n=$((n+1)); echo $n > "$D/count"
echo "2026-12-11T10:00:00Z INF Starting tunnel tunnelID=8f1c6b1e-1111-2222-3333-444455556666" >&2
echo "2026-12-11T10:00:00Z INF Version 2025.11.1 (Checksum 0123abcd)" >&2
if [ -f "$D/crash_first" ] && [ "$n" -eq 1 ]; then
  echo "2026-12-11T10:00:01Z ERR Couldn't start tunnel error=\"Unauthorized: Invalid tunnel secret\" token=$TUNNEL_TOKEN" >&2
  echo "2026-12-11T10:00:01Z ERR echo $TUNNEL_TOKEN" >&2
  exit 1
fi
echo "2026-12-11T10:00:01Z INF Registered tunnel connection connIndex=0 connection=0b6f event=0 ip=198.41.200.13 location=ams01 protocol=quic" >&2
echo "2026-12-11T10:00:01Z INF Registered tunnel connection connIndex=1 connection=1c7a event=0 ip=198.41.192.7 location=fra08 protocol=quic" >&2
exec sleep 600
"#
    );
    let p = dir.join("cloudflared");
    std::fs::write(&p, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

/// Fake metrics server: `/ready` and `/metrics` report `n` connections.
async fn fake_metrics(n: u32) -> u16 {
    let app = axum::Router::new()
        .route("/ready", get(move || async move { axum::Json(json!({ "status": 200, "readyConnections": n, "connectorId": "00000000-0000-0000-0000-000000000000" })) }))
        .route("/metrics", get(move || async move { format!("# HELP cloudflared_tunnel_ha_connections Number of active ha connections\n# TYPE cloudflared_tunnel_ha_connections gauge\ncloudflared_tunnel_ha_connections {n}\n") }));
    crate::testkit::serve(app).await.port()
}

async fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

fn alive(pid: &str) -> bool {
    // A zombie counts as gone.
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid.trim()])
        .output()
        .map(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim_start().starts_with('Z'))
        .unwrap_or(false)
}

#[tokio::test]
async fn supervises_fake_cloudflared_token_via_env_only() {
    let (hub, _d) = crate::testkit::hub();
    let dir = tempfile::tempdir().unwrap();
    fake_cloudflared(dir.path());
    let port = fake_metrics(4).await;
    let cf = Cloudflared::with_tuning(hub.clone(), tuning(dir.path(), Some(port)));
    assert_eq!(cf.info(false)["status"], "stopped");
    cf.configure(Some(true), Some(TOKEN.into()), Some("https://home.example.test".into()), None).unwrap();
    wait_for("connected", || {
        let i = cf.info(true);
        i["status"] == "connected" && i["connections"] == 4 && i["logs"].as_array().is_some_and(|l| l.len() >= 4)
    })
    .await;
    // /ready is authoritative (4), not the two log lines.
    let info = cf.info(true);
    assert_eq!(info["version"], "2025.11.1", "{info}");
    assert_eq!(info["token_set"], true);
    assert_eq!(info["public_url"], "https://home.example.test");
    assert!(info["logs"].as_array().unwrap().iter().any(|l| l.as_str().unwrap().contains("Registered tunnel connection")));
    // Token: in the child's environment, never on its command line, never in the API.
    assert_eq!(std::fs::read_to_string(dir.path().join("token_env")).unwrap(), TOKEN);
    let argv = std::fs::read_to_string(dir.path().join("argv")).unwrap();
    assert!(argv.starts_with(&format!("tunnel --no-autoupdate --metrics 127.0.0.1:{port} run")), "{argv}");
    assert!(!argv.contains(TOKEN));
    assert!(!info.to_string().contains(TOKEN));
    // Entity + summary.
    let s = hub.states.get(ENTITY).unwrap();
    assert_eq!(s.state, "on");
    assert_eq!(s.attributes["connections"], 4);
    assert!(!cf.summary().to_string().contains(TOKEN));
    // Stop kills the process; disabling removes the entity.
    let pid = std::fs::read_to_string(dir.path().join("pid")).unwrap();
    assert!(alive(&pid));
    cf.configure(Some(false), None, None, None).unwrap();
    wait_for("process gone", || !alive(&pid)).await;
    wait_for("stopped", || cf.info(false)["status"] == "stopped").await;
    assert!(hub.states.get(ENTITY).is_none());
}

#[tokio::test]
async fn crash_restarts_with_backoff_and_scrubs_token_from_logs() {
    let (hub, _d) = crate::testkit::hub();
    let dir = tempfile::tempdir().unwrap();
    fake_cloudflared(dir.path());
    std::fs::write(dir.path().join("crash_first"), "").unwrap();
    // Nothing listens on this port: connection count comes from the log lines.
    let port = free_port().unwrap();
    let cf = Cloudflared::with_tuning(hub.clone(), tuning(dir.path(), Some(port)));
    cf.configure(Some(true), Some(TOKEN.into()), None, None).unwrap();
    // "connected" comes with the first connection line; wait for both.
    wait_for("restarted and connected", || {
        let i = cf.info(false);
        i["status"] == "connected" && i["connections"] == 2
    })
    .await;
    let info = cf.info(true);
    assert_eq!(info["connections"], 2);
    assert_eq!(info["restarts"], 1);
    assert_eq!(std::fs::read_to_string(dir.path().join("count")).unwrap().trim(), "2");
    let logs = info["logs"].to_string();
    assert!(logs.contains("Invalid tunnel secret"), "{logs}");
    assert!(logs.contains(REDACTED), "{logs}");
    assert!(!logs.contains(TOKEN) && !logs.contains(&TOKEN[..40]), "{logs}");
    assert!(info["last_error"].is_null(), "cleared once connected");
    cf.stop();
}

#[tokio::test]
async fn missing_binary_is_not_installed_and_raises_repair_later() {
    let (hub, _d) = crate::testkit::hub();
    let empty = tempfile::tempdir().unwrap();
    let cf = Cloudflared::with_tuning(hub.clone(), tuning(empty.path(), None));
    assert_eq!(cf.info(false)["status"], "not_installed");
    assert_eq!(cf.info(false)["installed"], false);
    cf.configure(Some(true), Some(TOKEN.into()), None, None).unwrap();
    wait_for("entity", || hub.states.get(ENTITY).is_some_and(|s| s.attributes["status"] == "not_installed")).await;
    cf.stop();
    let now = Utc::now();
    // Not yet: down for less than five minutes.
    assert!(down_for_long(&hub, now).is_none());
    assert!(!crate::repairs::collect(&hub, None, None, None).issues.iter().any(|i| i.id.starts_with("remote:cloudflare")));
    // Six minutes later.
    let later = now + chrono::Duration::minutes(REPAIR_AFTER_MIN + 1);
    assert_eq!(down_for_long(&hub, later).map(|d| d.0).as_deref(), Some("not_installed"));
    let mut s = hub.states.get(ENTITY).unwrap();
    s.attributes.insert("down_since".into(), json!((now - chrono::Duration::minutes(6)).to_rfc3339()));
    hub.set_state(ENTITY, "off", s.attributes, Context::new());
    let r = crate::repairs::collect(&hub, None, None, None);
    let i = r.issues.iter().find(|i| i.id.starts_with("remote:cloudflare")).expect("repair");
    assert_eq!(i.fix.as_ref().unwrap()["href"], "#/settings/remote");
    assert!(!serde_json::to_string(&r.issues).unwrap().contains(TOKEN));
}

#[test]
fn config_validation() {
    let (hub, _d) = crate::testkit::hub();
    let cf = Cloudflared::with_tuning(hub, tuning(Path::new("/nonexistent"), None));
    // Enabling needs a token.
    assert!(cf.stored().token.is_none());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let e = cf.configure(Some(true), None, None, None).unwrap_err();
        assert_eq!(i18n::msg_of(&e).map(|m| m.key), Some("remote.cloudflare.error.token_required"));
        assert!(cf.configure(None, Some("short".into()), None, None).is_err());
        assert!(cf.configure(None, Some(format!("{TOKEN} x!")), None, None).is_err());
        cf.configure(None, Some(format!("sudo cloudflared service install {TOKEN}")), None, None).unwrap();
        assert_eq!(cf.stored().token.as_deref(), Some(TOKEN), "pasted install command");
        assert!(cf.configure(None, None, Some("http://home.example.com".into()), None).is_err(), "https only");
        assert!(cf.configure(None, None, Some("ftp://x".into()), None).is_err());
        assert!(cf.configure(None, None, Some("https://u:p@home.example.com".into()), None).is_err());
        cf.configure(None, None, Some("home.example.com/some/path".into()), None).unwrap();
        assert_eq!(cf.public_url().as_deref(), Some("https://home.example.com"));
        assert!(cf.configure(None, None, None, Some("cloudflared".into())).is_err(), "absolute path");
        cf.configure(None, None, None, Some("/opt/cf/cloudflared".into())).unwrap();
        assert_eq!(cf.info(false)["installed"], false);
        cf.configure(None, Some(String::new()), Some(String::new()), Some(String::new())).unwrap();
        let s = cf.stored();
        assert!(s.token.is_none() && s.public_url.is_none() && s.binary_path.is_none());
        cf.stop();
    });
}

#[test]
fn parses_log_lines_and_metrics() {
    assert_eq!(
        parse_line("2026-12-11T10:00:01Z INF Registered tunnel connection connIndex=2 connection=x event=0 ip=1.2.3.4 location=ams01 protocol=quic"),
        LineEvent::Registered(2)
    );
    assert_eq!(parse_line("2026-12-11T10:00:01Z WRN Connection terminated error=\"timeout\" connIndex=3"), LineEvent::Unregistered(3));
    assert_eq!(parse_line("2026-12-11T10:00:01Z INF Unregistered tunnel connection connIndex=1 event=0"), LineEvent::Unregistered(1));
    assert_eq!(
        parse_line("2026-12-11T10:00:01Z ERR Failed to dial a quic connection error=\"timeout\""),
        LineEvent::Error("Failed to dial a quic connection error=\"timeout\"".into())
    );
    assert_eq!(parse_line("2026-12-11T10:00:00Z INF Version 2025.11.1 (Checksum x)"), LineEvent::Version("2025.11.1".into()));
    assert_eq!(parse_line("2026-12-11T10:00:00Z INF Starting metrics server on 127.0.0.1:1234/metrics"), LineEvent::Other);
    assert_eq!(parse_metrics("# HELP x\ncloudflared_tunnel_total_requests 9\ncloudflared_tunnel_ha_connections 3\n"), Some(3));
    assert_eq!(parse_metrics("nothing 1\n"), None);
}

#[test]
fn scrub_masks_tokens() {
    let s = scrub(&format!("ERR boom token={TOKEN} and {TOKEN}"), Some(TOKEN));
    assert!(!s.contains(&TOKEN[..20]), "{s}");
    // Unknown long token-like strings too; UUIDs stay readable.
    let s = scrub("INF x credentials=QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2xtbm9w tunnelID=8f1c6b1e-1111-2222-3333-444455556666", None);
    assert!(!s.contains("QUJDREVG"), "{s}");
    assert!(s.contains("8f1c6b1e-1111-2222-3333-444455556666"), "{s}");
    assert!(scrub(&"x".repeat(2000), None).chars().count() <= LINE_MAX + 1);
}

#[test]
fn cf_connecting_ip_only_on_the_tunnel_origin_while_enabled() {
    let mut h = axum::http::HeaderMap::new();
    h.insert("cf-connecting-ip", "203.0.113.7".parse().unwrap());
    let lo: std::net::IpAddr = "127.0.0.1".parse().unwrap();
    let lo6: std::net::IpAddr = "::ffff:127.0.0.1".parse().unwrap();
    let lan: std::net::IpAddr = "192.168.1.20".parse().unwrap();
    assert_eq!(connecting_ip(&h, Some(lo), true, true), Some("203.0.113.7".parse().unwrap()));
    assert_eq!(connecting_ip(&h, Some(lo6), true, true), Some("203.0.113.7".parse().unwrap()));
    // #54: any other loopback peer (local reverse proxy, plugin) on the main port is not cloudflared.
    assert_eq!(connecting_ip(&h, Some(lo), true, false), None, "main listener");
    assert_eq!(connecting_ip(&h, Some(lan), true, true), None, "LAN peer");
    assert_eq!(connecting_ip(&h, None, true, true), None);
    assert_eq!(connecting_ip(&h, Some(lo), false, true), None, "tunnel off");
    let mut relay = h.clone();
    relay.insert(alfred_tunnel::proto::VIA_HEADER, "relay".parse().unwrap());
    assert_eq!(connecting_ip(&relay, Some(lo), true, true), None, "through the Alfred relay");
    let mut junk = axum::http::HeaderMap::new();
    junk.insert("cf-connecting-ip", "not-an-ip".parse().unwrap());
    assert_eq!(connecting_ip(&junk, Some(lo), true, true), None);
}
