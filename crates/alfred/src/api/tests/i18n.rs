//! Languages: per-user `language`, hub `config.language`, the public `/api/i18n` locale, message
//! keys next to English texts (repairs, notifications, flows).

use super::*;

async fn call_lang(t: &T, uri: &str, accept: Option<&str>) -> Value {
    let mut b = Request::builder().method("GET").uri(uri);
    if let Some(a) = accept {
        b = b.header("accept-language", a);
    }
    let res = t.app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

#[tokio::test]
async fn locale_resolution_and_preferences() {
    let t = setup();
    // Default: only English is enabled, so the browser's Ukrainian is not picked.
    let v = call_lang(&t, "/api/i18n", Some("uk-UA,uk;q=0.9,en;q=0.5")).await;
    assert_eq!(v["locale"], "en");
    assert_eq!(v["locales"].as_array().unwrap().len(), 14, "every built-in language is listed");
    assert!(v["locales"].as_array().unwrap().iter().any(|l| l["code"] == "he" && l["dir"] == "rtl" && l["name"] == "עברית" && l["enabled"] == false));
    // Admin enables languages: Accept-Language picks among them.
    let (st, _) = call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({"languages": ["uk", "xx"]})), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({"languages": ["uk-UA", "he", "en"]})), None).await;
    assert_eq!((st, v["languages"].clone()), (StatusCode::OK, json!(["uk", "he"])));
    assert_eq!(call_lang(&t, "/api/i18n", Some("uk-UA,uk;q=0.9,en;q=0.5")).await["locale"], "uk");
    assert_eq!(call_lang(&t, "/api/i18n", Some("pl, he;q=0.4")).await["locale"], "he");
    assert_eq!(call_lang(&t, "/api/i18n", Some("de-DE")).await["locale"], "en");
    // Hub default beats the browser (and is always enabled); unknown languages are refused.
    let (st, _) = call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({"language": "klingon"})), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({"language": "pl-PL"})), None).await;
    assert_eq!((st, v["language"].as_str()), (StatusCode::OK, Some("pl")));
    let v = call_lang(&t, "/api/i18n", Some("uk")).await;
    assert_eq!(v["locale"], "pl");
    assert!(v["locales"].as_array().unwrap().iter().any(|l| l["code"] == "pl" && l["enabled"] == true));
    let (st, _) = call(&t, "PATCH", "/api/config", Some(&t.user), Some(json!({"language": "uk"})), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Anyone sets their own language (members too), among the enabled ones; /api/auth/me shows it.
    let (st, _) = call(&t, "PATCH", "/api/auth/me", Some(&t.user), Some(json!({"language": "ja"})), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "ja is not enabled");
    let (st, v) = call(&t, "PATCH", "/api/auth/me", Some(&t.user), Some(json!({"language": "he"})), None).await;
    assert_eq!((st, v["language"].as_str(), v["locale"].as_str()), (StatusCode::OK, Some("he"), Some("he")));
    let (_, me) = call(&t, "GET", "/api/auth/me", Some(&t.user), None, None).await;
    assert_eq!((me["language"].as_str(), me["locale"].as_str()), (Some("he"), Some("he")));
    assert_eq!(me["role"], "member", "nothing else changed");
    // Hebrew disabled later: the choice is kept, the UI falls back to the hub language.
    call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({"languages": ["uk"]})), None).await;
    let (_, me) = call(&t, "GET", "/api/auth/me", Some(&t.user), None, None).await;
    assert_eq!((me["language"].as_str(), me["locale"].as_str()), (Some("he"), Some("pl")));
    call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({"languages": ["uk", "he"]})), None).await;
    let (st, _) = call(&t, "PATCH", "/api/auth/me", Some(&t.user), Some(json!({"language": "xx"})), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Cleared: follows the hub again (field omitted).
    let (_, v) = call(&t, "PATCH", "/api/auth/me", Some(&t.user), Some(json!({"language": null})), None).await;
    assert!(v.get("language").is_none(), "{v}");
    // Admins can set it in the users API too.
    let (_, me) = call(&t, "GET", "/api/auth/me", Some(&t.user), None, None).await;
    let id = me["id"].as_str().unwrap().to_owned();
    let (st, v) = call(&t, "PUT", &format!("/api/users/{id}"), Some(&t.admin), Some(json!({"language": "ar"})), None).await;
    assert_eq!((st, v["language"].as_str()), (StatusCode::OK, Some("ar")), "{v}");
    // Persisted across a reload of the user store.
    assert_eq!(t.state.auth.user(&id).unwrap().language.as_deref(), Some("ar"));
}

#[tokio::test]
async fn hub_messages_carry_keys() {
    let t = setup();
    let h = &t.state.hub;
    // A core notification: English text + keys/params.
    h.notify_msg(crate::i18n::Msg::new("notify.reauth.title").p("title", "Hue"), crate::i18n::Msg::new("notify.reauth.message"));
    let (_, v) = call(&t, "GET", "/api/notifications", Some(&t.admin), None, None).await;
    let n = v["notifications"].as_array().or(v.as_array()).unwrap()[0].clone();
    assert_eq!(n["title"], "Hue: sign in again");
    assert_eq!(n["i18n"]["title"], "notify.reauth.title");
    assert_eq!(n["i18n"]["message"], "notify.reauth.message");
    assert_eq!(n["i18n"]["params"]["title"], "Hue");
    // A repair (no backups yet).
    let (_, v) = call(&t, "GET", "/api/repairs", Some(&t.admin), None, None).await;
    let issues = v["issues"].as_array().unwrap();
    let b = issues.iter().find(|i| i["id"] == "backup:none").unwrap();
    assert_eq!(b["title"], "No backups yet");
    assert_eq!(b["i18n"]["title"], "repairs.backup_none.title");
    assert_eq!(b["fix"]["label"], "Backup settings");
    assert_eq!(b["fix"]["i18n"]["label"], "repairs.fix.backup_settings");
    // A built-in flow step.
    let (_, v) =
        call(&t, "POST", "/api/flows", Some(&t.admin), Some(json!({"handler": "hue", "source": "discovery", "prefill": {"host": "192.0.2.7"}})), None).await;
    assert_eq!(v["i18n"]["description"], "flows.hue.user", "{v}");
    assert!(v["description"].as_str().unwrap().starts_with("Address of the Hue bridge"));
}
