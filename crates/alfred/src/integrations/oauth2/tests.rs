use super::*;
use crate::integrations::helpers_ext::testutil::*;
use crate::integrations::{Integration, Meta, SetupCtx};
use async_trait::async_trait;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Form;
use parking_lot::Mutex;
use reqwest::StatusCode;
use std::collections::HashMap;

/// Token endpoint: code `good` → tokens; refresh_token `r1`/`r2` → new access
/// token; refresh_token `dead` → invalid_grant.
#[derive(Default)]
struct Server {
    forms: Mutex<Vec<HashMap<String, String>>>,
    n: Mutex<u32>,
}

async fn token_endpoint(State(s): State<Arc<Server>>, Form(f): Form<HashMap<String, String>>) -> Response {
    s.forms.lock().push(f.clone());
    if f.get("client_id").map(String::as_str) != Some("cid") || f.get("client_secret").map(String::as_str) != Some("csecret") {
        return (StatusCode::UNAUTHORIZED, axum::Json(serde_json::json!({"error": "invalid_client"}))).into_response();
    }
    let mut n = s.n.lock();
    *n += 1;
    match (f.get("grant_type").map(String::as_str), f.get("code").map(String::as_str), f.get("refresh_token").map(String::as_str)) {
        (Some("authorization_code"), Some("good"), _) if f.get("code_verifier").is_some_and(|v| v.len() == 64) => {
            axum::Json(serde_json::json!({"access_token": format!("a{n}"), "refresh_token": "r1", "expires_in": 3600, "token_type": "Bearer"})).into_response()
        }
        (Some("refresh_token"), _, Some("r1")) => axum::Json(serde_json::json!({"access_token": format!("a{n}"), "expires_in": 3600})).into_response(),
        (Some("refresh_token"), _, Some("dead")) => {
            (StatusCode::BAD_REQUEST, axum::Json(serde_json::json!({"error": "invalid_grant", "error_description": "Token has been expired or revoked."})))
                .into_response()
        }
        _ => (StatusCode::BAD_REQUEST, axum::Json(serde_json::json!({"error": "invalid_request"}))).into_response(),
    }
}

async fn server() -> (Arc<Server>, String) {
    let s = Arc::new(Server::default());
    let app = axum::Router::new().route("/token", axum::routing::post(token_endpoint)).with_state(s.clone());
    let addr = crate::testkit::serve(app).await;
    (s, format!("http://{addr}"))
}

struct Cloud(String);

const META: Meta = Meta::new("cloudy", "Cloudy", "test");

#[async_trait]
impl Integration for Cloud {
    fn meta(&self) -> &Meta {
        &META
    }
    fn oauth2(&self) -> Option<Spec> {
        Some(Spec {
            authorize_url: "https://auth.example/authorize".into(),
            token_url: format!("{}/token", self.0),
            scopes: vec!["read".into(), "write".into()],
            extra: vec![("access_type".into(), "offline".into())],
            pkce: true,
            console_url: "https://console.example".into(),
            ..Default::default()
        })
    }
    async fn setup(&self, ctx: &mut SetupCtx) -> anyhow::Result<()> {
        let s = Session::for_entry(&ctx.hub, &ctx.entry, self.oauth2().unwrap())?;
        let t = s.access_token().await?;
        let id = ctx.add_entity("status", "sensor", "Cloudy", None, None, None);
        ctx.hub.set_state(&id, &t, Default::default(), crate::core::Context::new());
        Ok(())
    }
}

fn manager(h: &Arc<Hub>, base: &str) -> Arc<IntegrationManager> {
    let mut m = IntegrationManager::new(h.clone());
    Arc::get_mut(&mut m).unwrap().integrations.insert("cloudy", Arc::new(Cloud(base.to_owned())));
    m
}

fn query(url: &str) -> HashMap<String, String> {
    url::Url::parse(url).unwrap().query_pairs().into_owned().collect()
}

#[tokio::test]
async fn connect_refresh_reauth_reconnect() {
    let (h, _d) = hub();
    let (srv, base) = server().await;
    let m = manager(&h, &base);
    let spec = m.get("cloudy").unwrap().oauth2().unwrap();

    // No credentials yet.
    assert!(authorize(&h, "cloudy", &spec, None, "Mine".into(), Map::new(), "http://127.0.0.1:8123/api/oauth2/callback").is_err());
    set_credential(&h, "cloudy", &AppCredential { client_id: " cid ".into(), client_secret: "csecret".into() }).unwrap();
    assert_eq!(credential(&h, "cloudy").unwrap().client_id, "cid");
    assert!(authorize(&h, "cloudy", &spec, None, "Mine".into(), Map::new(), "ftp://x").is_err());

    let (url, st0) = authorize(&h, "cloudy", &spec, None, "Mine".into(), Map::new(), "http://127.0.0.1:8123/api/oauth2/callback").unwrap();
    let q = query(&url);
    assert!(url.starts_with("https://auth.example/authorize?"));
    assert_eq!(q["client_id"], "cid");
    assert_eq!(q["state"], st0);
    assert_eq!(q["scope"], "read write");
    assert_eq!(q["access_type"], "offline");
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["redirect_uri"], "http://127.0.0.1:8123/api/oauth2/callback");

    // Pasted redirect URL.
    let pasted = format!("http://127.0.0.1:8123/api/oauth2/callback?state={st0}&code=good&scope=read");
    let (code, st) = parse_redirect(&pasted).unwrap();
    assert!(parse_redirect("http://x/?error=access_denied&state=1").unwrap_err().to_string().contains("refused"));
    let entry = complete(&m, &st, &code).await.unwrap();
    assert_eq!(entry.title, "Mine");
    assert_eq!(state(&h, "sensor.cloudy"), "a1");
    assert_eq!(link_state(&h, &entry.entry_id), "linked");
    let f = srv.forms.lock()[0].clone();
    assert_eq!(f["redirect_uri"], "http://127.0.0.1:8123/api/oauth2/callback");
    assert_eq!(super::challenge(&f["code_verifier"]), q["code_challenge"]);
    // Single use.
    assert!(complete(&m, &st, "good").await.unwrap_err().to_string().contains("expired"));

    // Expired access token → refresh keeps the refresh token.
    let s = Session::for_entry(&h, &entry, spec.clone()).unwrap();
    assert_eq!(s.access_token().await.unwrap(), "a1");
    let mut t = token(&h, &entry.entry_id).unwrap();
    t.expires_at = now() + 30;
    store_token(&h, &entry.entry_id, &t).unwrap();
    assert_eq!(s.access_token().await.unwrap(), "a2");
    let t = token(&h, &entry.entry_id).unwrap();
    assert_eq!(t.refresh_token.as_deref(), Some("r1"));
    assert!(t.expires_at > now() + 3000);

    // Revoked → reauth_required, notification, setup refuses.
    let mut t = token(&h, &entry.entry_id).unwrap();
    t.refresh_token = Some("dead".into());
    t.expires_at = 1;
    store_token(&h, &entry.entry_id, &t).unwrap();
    let mut rx = h.bus.subscribe();
    let e = s.access_token().await.unwrap_err();
    assert!(format!("{e:#}").contains("Reconnect"), "{e:#}");
    assert_eq!(link_state(&h, &entry.entry_id), "reauth_required");
    let ev = rx.recv().await.unwrap();
    assert_eq!(ev.event_type, crate::core::EVENT_NOTIFICATION);
    assert!(Session::for_entry(&h, &entry, spec.clone()).is_err());
    let e = m.update_entry(&entry.entry_id, None, None, None).await.unwrap();
    assert_eq!(m.entry_status(&e).state, "reauth_required", "waits for Reconnect, no retries");

    // Reconnect the same entry.
    let (_, st2) = authorize(&h, "cloudy", &spec, Some(entry.entry_id.clone()), String::new(), Map::new(), "https://hub.example/api/oauth2/callback").unwrap();
    let e = complete(&m, &st2, "good").await.unwrap();
    assert_eq!(e.entry_id, entry.entry_id);
    assert_eq!(m.entry_status(&e).state, "loaded");
    assert_eq!(link_state(&h, &entry.entry_id), "linked");
    assert_eq!(m.entries().len(), 1);

    // Bad code → error, no entry.
    let (_, st3) = authorize(&h, "cloudy", &spec, None, String::new(), Map::new(), "https://hub.example/cb").unwrap();
    assert!(complete(&m, &st3, "bad").await.is_err());
    assert_eq!(m.entries().len(), 1);

    // Deleting the entry forgets the token.
    m.delete_entry(&entry.entry_id).await.unwrap();
    assert!(token(&h, &entry.entry_id).is_none());
}

#[test]
fn state_and_redirect_checks() {
    assert!(valid_state(&"a".repeat(32)));
    assert!(!valid_state("../../config_entries/x"));
    assert!(check_redirect_uri("javascript:alert(1)").is_err());
    assert!(check_redirect_uri("https://h/cb#frag").is_err());
    assert_eq!(check_redirect_uri(" https://h/cb ").unwrap(), "https://h/cb");
}

#[test]
fn pkce_rfc7636_test_vector() {
    // RFC 7636 appendix B.
    assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    let v = new_verifier();
    assert_eq!(v.len(), 64);
    assert!(v.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b)));
    assert_ne!(v, new_verifier());
    let s = new_state();
    assert!(valid_state(&s));
    assert_ne!(s, new_state());
}

#[test]
fn tokens_stored_before_client_pinning_still_load() {
    let (h, _d) = hub();
    h.storage.set("oauth2/tokens/e1", &serde_json::json!({"access_token": "a", "refresh_token": "r", "expires_at": 5})).unwrap();
    let t = token(&h, "e1").unwrap();
    assert_eq!((t.refresh_token.as_deref(), t.client_id), (Some("r"), None));
    // Unpinned tokens are stored without the field.
    store_token(&h, "e2", &Token { access_token: "a".into(), ..Default::default() }).unwrap();
    assert!(h.storage.get::<Value>("oauth2/tokens/e2").unwrap().unwrap().get("client_id").is_none());
}

/// A provider's answer with an absurd lifetime must not stop the hub.
#[test]
fn a_huge_token_lifetime_is_harmless() {
    let t: TokenResponse = serde_json::from_value(serde_json::json!({ "access_token": "a", "expires_in": i64::MAX })).unwrap();
    assert_eq!(to_token(t, None).expires_at, i64::MAX);
}
