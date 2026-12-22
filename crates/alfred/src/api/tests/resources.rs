//! Dashboard resources: owner-only upload / change / delete, serving headers, size limit, plugin card modules,
//! and `custom:` cards in dashboards.

use super::*;

const MODULE: &str = "class MyCard extends HTMLElement { setConfig(c) { this.c = c; } }\ncustomElements.define(\"my-card\", MyCard);\n";

/// GET without auth; status, headers and body.
async fn fetch(t: &T, uri: &str, if_none_match: Option<&str>) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut b = Request::builder().uri(uri);
    if let Some(tag) = if_none_match {
        b = b.header("if-none-match", tag);
    }
    let res = t.app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let body = String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned();
    (status, headers, body)
}

#[tokio::test]
async fn upload_serve_disable_delete_owner_only() {
    let t = setup();
    let body = json!({ "name": "My card", "content": MODULE });
    let (st, _) = call(&t, "POST", "/api/dashboard_resources", Some(&t.user), Some(body.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "members can't add code");
    let (st, _) = call(&t, "POST", "/api/dashboard_resources", None, Some(body.clone()), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = call(&t, "POST", "/api/dashboard_resources", Some(&t.admin), Some(body.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "admins can't add code: it runs in the owner's session too");
    make_owner(&t);
    let (st, v) = call(&t, "POST", "/api/dashboard_resources", Some(&t.admin), Some(body), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let id = v["added"].as_str().unwrap().to_owned();
    let item = v["resources"].as_array().unwrap().iter().find(|r| r["id"] == json!(id)).unwrap().clone();
    assert_eq!(item["enabled"], json!(true));
    assert_eq!(item["source"], json!("upload"));
    assert_eq!(item["size"], json!(MODULE.len()));
    let url = item["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with(&format!("/api/dashboard_resources/files/{id}.js?v=")), "{url}");
    assert!(t.state.hub.config_dir.join("www/cards").join(format!("{id}.js")).is_file());

    // Served without auth, as JavaScript, never sniffed; immutable under its versioned URL.
    let (st, h, text) = fetch(&t, &url, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(text, MODULE);
    assert_eq!(h["content-type"], "text/javascript; charset=utf-8");
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(h["cross-origin-resource-policy"], "same-origin");
    assert!(h["cache-control"].to_str().unwrap().contains("immutable"));
    let etag = h["etag"].to_str().unwrap().to_owned();
    let (st, h, _) = fetch(&t, &format!("/api/dashboard_resources/files/{id}.js"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(h["cache-control"], "no-cache");
    let (st, _, _) = fetch(&t, &format!("/api/dashboard_resources/files/{id}.js"), Some(&etag)).await;
    assert_eq!(st, StatusCode::NOT_MODIFIED);
    for bad in ["/api/dashboard_resources/files/..%2Fsecret.js", "/api/dashboard_resources/files/NOPE.js", "/api/dashboard_resources/files/abc.txt"] {
        assert_eq!(fetch(&t, bad, None).await.0, StatusCode::NOT_FOUND, "{bad}");
    }

    // Members see only what loads, without sizes / dates.
    let (st, v) = call(&t, "GET", "/api/dashboard_resources", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["resources"].as_array().unwrap().len(), 1);
    assert!(v["resources"][0].get("size").is_none());
    assert_eq!(v["max_bytes"], json!(1024 * 1024));

    // Turning it off: not served, not listed for members. Members can't turn it back on.
    let (st, _) = call(&t, "PUT", &format!("/api/dashboard_resources/{id}"), Some(&t.user), Some(json!({ "enabled": true })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = call(&t, "PUT", &format!("/api/dashboard_resources/{id}"), Some(&t.admin), Some(json!({ "enabled": false, "name": "Renamed" })), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["resources"][0]["name"], json!("Renamed"));
    assert_eq!(fetch(&t, &url, None).await.0, StatusCode::NOT_FOUND);
    let (_, v) = call(&t, "GET", "/api/dashboard_resources", Some(&t.user), None, None).await;
    assert!(v["resources"].as_array().unwrap().is_empty());

    // Replacing the content changes the version.
    let (_, v) =
        call(&t, "PUT", &format!("/api/dashboard_resources/{id}"), Some(&t.admin), Some(json!({ "enabled": true, "content": "export {};" })), None).await;
    let url2 = v["resources"][0]["url"].as_str().unwrap().to_owned();
    assert_ne!(url, url2);
    assert_eq!(fetch(&t, &url2, None).await.2, "export {};");

    // The hub-wide switch is owner-only.
    let (st, _) = call(&t, "PUT", "/api/dashboard_resources/settings", Some(&t.user), Some(json!({ "disabled": true })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = call(&t, "PUT", "/api/dashboard_resources/settings", Some(&t.admin), Some(json!({ "disabled": true })), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["disabled"], json!(true));
    let (_, v) = call(&t, "GET", "/api/dashboard_resources", Some(&t.user), None, None).await;
    assert_eq!(v["disabled"], json!(true));

    // Delete: members can't; the owner's removes the file. Each change is in the access log.
    let (st, _) = call(&t, "DELETE", &format!("/api/dashboard_resources/{id}"), Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = call(&t, "DELETE", &format!("/api/dashboard_resources/{id}"), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["resources"].as_array().unwrap().is_empty());
    assert!(!t.state.hub.config_dir.join("www/cards").join(format!("{id}.js")).exists());
    assert_eq!(fetch(&t, &url2, None).await.0, StatusCode::NOT_FOUND);
    let (st, _) = call(&t, "DELETE", &format!("/api/dashboard_resources/{id}"), Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, log) = call(&t, "GET", "/api/audit", Some(&t.admin), None, None).await;
    assert!(log.to_string().contains("dashboard resource added: My card"), "{log}");
}

#[tokio::test]
async fn size_limit_and_bad_input() {
    let t = setup();
    make_owner(&t);
    let big = "a".repeat(1024 * 1024 + 1);
    let (st, _) = call(&t, "POST", "/api/dashboard_resources", Some(&t.admin), Some(json!({ "name": "Big", "content": big })), None).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    let exact = "/".repeat(1024 * 1024);
    let (st, _) = call(&t, "POST", "/api/dashboard_resources", Some(&t.admin), Some(json!({ "name": "Exact", "content": exact })), None).await;
    assert_eq!(st, StatusCode::OK, "1 MiB fits");
    let (st, _) = call(&t, "POST", "/api/dashboard_resources", Some(&t.admin), Some(json!({ "name": "Empty", "content": "  " })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(&t, "POST", "/api/dashboard_resources", Some(&t.admin), Some(json!({ "name": "", "content": MODULE })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn plugin_card_modules_are_off_until_enabled() {
    let t = setup();
    make_owner(&t);
    let pdir = t.state.plugins.dir().join("weather");
    std::fs::create_dir_all(pdir.join("cards/lib")).unwrap();
    std::fs::write(pdir.join("plugin.toml"), "id = \"weather\"\nname = \"Weather\"\ncommand = [\"true\"]\ncards = [\"cards/weather-card.js\"]\n").unwrap();
    std::fs::write(pdir.join("cards/weather-card.js"), "import \"./lib/util.js\";\n").unwrap();
    std::fs::write(pdir.join("cards/lib/util.js"), "export const x = 1;\n").unwrap();
    std::fs::write(pdir.join("secret.js"), "nope").unwrap();
    t.state.plugins.add(pdir.clone(), crate::plugins::Manifest::load(&pdir).unwrap());

    let (_, v) = call(&t, "GET", "/api/dashboard_resources", Some(&t.admin), None, None).await;
    let item = v["resources"][0].clone();
    assert_eq!(item["id"], json!("plugin-weather-0"));
    assert_eq!(item["source"], json!("plugin"));
    assert_eq!(item["enabled"], json!(false), "off until an admin turns it on");
    let url = item["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with("/api/dashboard_resources/plugins/weather/cards/weather-card.js?v="), "{url}");
    assert_eq!(fetch(&t, &url, None).await.0, StatusCode::NOT_FOUND);
    let (_, v) = call(&t, "GET", "/api/dashboard_resources", Some(&t.user), None, None).await;
    assert!(v["resources"].as_array().unwrap().is_empty());

    let (st, _) = call(&t, "PUT", "/api/dashboard_resources/plugin-weather-0", Some(&t.user), Some(json!({ "enabled": true })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "PUT", "/api/dashboard_resources/plugin-weather-0", Some(&t.admin), Some(json!({ "content": "x" })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "plugin files are the plugin's");
    let (st, v) = call(&t, "PUT", "/api/dashboard_resources/plugin-weather-0", Some(&t.admin), Some(json!({ "enabled": true })), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["resources"][0]["enabled"], json!(true));
    let (st, h, body) = fetch(&t, &url, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(body.contains("./lib/util.js"));
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(fetch(&t, "/api/dashboard_resources/plugins/weather/cards/lib/util.js", None).await.0, StatusCode::OK, "relative imports resolve");
    for bad in [
        "/api/dashboard_resources/plugins/weather/secret.js",
        "/api/dashboard_resources/plugins/weather/cards/../secret.js",
        "/api/dashboard_resources/plugins/weather/plugin.toml",
        "/api/dashboard_resources/plugins/other/cards/weather-card.js",
    ] {
        assert_eq!(fetch(&t, bad, None).await.0, StatusCode::NOT_FOUND, "{bad}");
    }
    let (st, _) = call(&t, "DELETE", "/api/dashboard_resources/plugin-weather-0", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn dashboards_accept_custom_cards() {
    let t = setup();
    make_owner(&t);
    let ok = json!({ "title": "Home", "views": [{ "title": "Home", "cards": [{ "type": "custom:my-card", "entity": "light.x", "anything": [1, 2] }] }] });
    let (st, v) = call(&t, "PUT", "/api/dashboards/home", Some(&t.admin), Some(ok), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["views"][0]["cards"][0]["anything"], json!([1, 2]));
    let bad = json!({ "title": "Home", "views": [{ "title": "Home", "cards": [{ "type": "custom:MyCard" }] }] });
    let (st, v) = call(&t, "PUT", "/api/dashboards/home", Some(&t.admin), Some(bad), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["message"].as_str().unwrap().contains("custom:"), "{v}");
}

#[tokio::test]
async fn dashboard_raw_config_round_trip() {
    let t = setup();
    make_owner(&t);
    let d = json!({ "title": "Home", "icon": null, "views": [{ "title": "A", "type": "sections", "sections": [{ "cards": [{ "type": "heading", "title": "Hi" }] }] }] });
    let (st, _) = call(&t, "PUT", "/api/dashboards/home", Some(&t.admin), Some(d), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, v) = call(&t, "GET", "/api/dashboards/home/raw", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let yaml = v["yaml"].as_str().unwrap().to_owned();
    assert!(yaml.contains("type: sections"), "{yaml}");
    let (st, _) = call(&t, "GET", "/api/dashboards/home/raw", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "GET", "/api/dashboards/nope/raw", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Save back with an HA card the UI does not know: kept (shown as an unsupported card), title kept.
    assert!(yaml.contains("    - type: heading\n      title: Hi\n"), "{yaml}");
    let edited = yaml.replace("      title: Hi\n", "      title: Hi\n    - type: gauge\n      entity: sensor.x\n").replace("title: Home\n", "");
    let (st, v) = call(&t, "PUT", "/api/dashboards/home/raw", Some(&t.admin), Some(json!({ "yaml": edited })), None).await;
    assert_eq!(st, StatusCode::OK, "{v} {edited}");
    assert_eq!(v["title"], "Home");
    assert_eq!(v["views"][0]["sections"][0]["cards"][1]["type"], "gauge");

    // Errors: path-addressed validation, YAML syntax with a line.
    let bad = "views:\n  - type: sections\n    sections:\n      - cards:\n          - type: custom:Bad\n";
    let (st, v) = call(&t, "PUT", "/api/dashboards/home/raw", Some(&t.admin), Some(json!({ "yaml": bad })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["path"], "views[0].sections[0].cards[0]", "{v}");
    assert_eq!(v["i18n"]["message"], "dashboards.invalid.custom_tag");
    let (st, v) = call(&t, "PUT", "/api/dashboards/home/raw", Some(&t.admin), Some(json!({ "yaml": "views:\n  - title: [\n" })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v["line"].as_u64().is_some(), "{v}");
    let (st, _) = call(&t, "PUT", "/api/dashboards/home/raw", Some(&t.user), Some(json!({ "yaml": "views: []" })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}
