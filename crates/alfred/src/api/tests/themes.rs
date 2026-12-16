//! UI themes (docs/themes.md): list for everyone, admin-only default + custom themes (validated),
//! per-user appearance on `/api/auth/me` next to (not clearing) the language.

use super::*;

async fn put_text(t: &T, uri: &str, token: &str, text: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("PUT")
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "text/plain")
        .body(Body::from(text.to_owned()))
        .unwrap();
    let res = t.app.clone().oneshot(req).await.unwrap();
    let st = res.status();
    (st, serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null))
}

#[tokio::test]
async fn themes_admin_only_and_validated() {
    let t = setup();
    // Everyone signed in sees the built-ins; anonymous does not.
    let (st, v) = call(&t, "GET", "/api/themes", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let ids: Vec<&str> = v["themes"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["default", "high_contrast", "nord"]);
    assert_eq!(v["default"], json!({}));
    assert_eq!(call(&t, "GET", "/api/themes", None, None, None).await.0, StatusCode::UNAUTHORIZED);

    // Custom themes: members refused, injection refused with every error listed, JSON / YAML accepted.
    let ocean = r##"{"Ocean": {"light": {"--accent": "#0066cc"}, "dark": {"accent": "oklch(0.75 0.12 230)"}}}"##;
    assert_eq!(put_text(&t, "/api/themes/custom", &t.user, ocean).await.0, StatusCode::FORBIDDEN);
    let (st, v) = put_text(
        &t,
        "/api/themes/custom",
        &t.admin,
        r##"{"Evil": {"light": {"accent": "red;} body{background:url(//x)", "surface": "expression(alert(1))", "behavior": "#fff"}}}"##,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["message"].as_str().unwrap().lines().count(), 3, "{v}");
    let (st, v) = put_text(&t, "/api/themes/custom", &t.admin, ocean).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["custom"]["Ocean"]["light"]["accent"], "#0066cc");
    let (st, v) = put_text(&t, "/api/themes/custom", &t.admin, "Ocean:\n  light:\n    accent: '#0066cc'\nForest:\n  dark:\n    radius: 4px\n").await;
    assert_eq!((st, v["themes"].as_array().unwrap().len()), (StatusCode::OK, 5));

    // Hub default: admin only, known theme, #rrggbb accent.
    let d = json!({"theme": "Ocean", "accent": "#AA3366", "mode": "dark"});
    assert_eq!(call(&t, "PUT", "/api/themes/default", Some(&t.user), Some(d.clone()), None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&t, "PUT", "/api/themes/default", Some(&t.admin), Some(json!({"theme": "nope"})), None).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&t, "PUT", "/api/themes/default", Some(&t.admin), Some(json!({"accent": "url(x)"})), None).await.0, StatusCode::BAD_REQUEST);
    let (st, v) = call(&t, "PUT", "/api/themes/default", Some(&t.admin), Some(d), None).await;
    assert_eq!((st, v["default"].clone()), (StatusCode::OK, json!({"theme": "Ocean", "accent": "#aa3366", "mode": "dark"})));
    // Removing the default theme resets it (accent / mode kept).
    let (_, v) = put_text(&t, "/api/themes/custom", &t.admin, "").await;
    assert_eq!(v["default"], json!({"accent": "#aa3366", "mode": "dark"}));
}

#[tokio::test]
async fn per_user_appearance_is_stored_on_the_hub() {
    let t = setup();
    call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({"languages": ["uk"]})), None).await;
    call(&t, "PATCH", "/api/auth/me", Some(&t.user), Some(json!({"language": "uk"})), None).await;
    // Appearance alone leaves the language alone.
    let a = json!({"theme": "nord", "accent": "#2F7D32", "mode": "system"});
    let (st, v) = call(&t, "PATCH", "/api/auth/me", Some(&t.user), Some(json!({"appearance": a})), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["appearance"].clone(), v["language"].as_str()), (json!({"theme": "nord", "accent": "#2f7d32", "mode": "system"}), Some("uk")));
    let (_, me) = call(&t, "GET", "/api/auth/me", Some(&t.user), None, None).await;
    assert_eq!(me["appearance"]["theme"], "nord");
    let id = me["id"].as_str().unwrap().to_owned();
    assert_eq!(t.state.auth.user(&id).unwrap().appearance.unwrap().accent.as_deref(), Some("#2f7d32"), "persisted");
    // Invalid choices refused; the admin's / other users' prefs untouched.
    for bad in [json!({"theme": "missing"}), json!({"accent": "red"}), json!({"mode": "sepia"})] {
        let (st, _) = call(&t, "PATCH", "/api/auth/me", Some(&t.user), Some(json!({"appearance": bad})), None).await;
        assert!(st.is_client_error(), "{bad}");
    }
    let (_, admin) = call(&t, "GET", "/api/auth/me", Some(&t.admin), None, None).await;
    assert!(admin.get("appearance").is_none());
    // Language change keeps the appearance; null clears it.
    let (_, v) = call(&t, "PATCH", "/api/auth/me", Some(&t.user), Some(json!({"language": null})), None).await;
    assert_eq!(v["appearance"]["theme"], "nord");
    let (_, v) = call(&t, "PATCH", "/api/auth/me", Some(&t.user), Some(json!({"appearance": null})), None).await;
    assert!(v.get("appearance").is_none(), "{v}");
    // An empty choice is stored as none.
    let (_, v) = call(&t, "PATCH", "/api/auth/me", Some(&t.user), Some(json!({"appearance": {}})), None).await;
    assert!(v.get("appearance").is_none(), "{v}");
}
