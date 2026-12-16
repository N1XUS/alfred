//! Zones: CRUD (admin only), `zone.<id>` states, home radius and map tile settings (default off).

use super::*;

#[tokio::test]
async fn zones_crud_and_states() {
    let t = setup();
    let z = json!({ "name": "Work", "latitude": 52.1, "longitude": 4.3, "radius": 250, "icon": "briefcase", "passive": false });
    // Members can't add, list or change zones.
    let (st, _) = call(&t, "POST", "/api/zones", Some(&t.user), Some(z.clone()), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&t, "GET", "/api/zones", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, v) = call(&t, "POST", "/api/zones", Some(&t.admin), Some(z.clone()), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["id"], "work");
    let s = t.state.hub.states.get("zone.work").expect("zone state");
    assert_eq!(s.state, "0");
    assert_eq!(s.attributes["radius"], 250.0);
    assert_eq!(s.attributes["id"], "work");
    assert_eq!(s.attributes["passive"], false);

    // Same name again: a unique id.
    let (_, v2) = call(&t, "POST", "/api/zones", Some(&t.admin), Some(z.clone()), None).await;
    assert_eq!(v2["id"], "work_2");

    // Move + resize.
    let moved = json!({ "name": "Office", "latitude": 52.2, "longitude": 4.4, "radius": 80, "passive": true });
    let (st, v) = call(&t, "PUT", "/api/zones/work", Some(&t.admin), Some(moved), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let s = t.state.hub.states.get("zone.work").unwrap();
    assert_eq!(s.attributes["latitude"], 52.2);
    assert_eq!(s.attributes["radius"], 80.0);
    assert_eq!(s.attributes["friendly_name"], "Office");
    assert_eq!(s.attributes["passive"], true);

    let (_, l) = call(&t, "GET", "/api/zones", Some(&t.admin), None, None).await;
    let l = l.as_array().unwrap();
    assert_eq!(l.len(), 2);
    assert!(l.iter().any(|z| z["entity_id"] == "zone.work"), "{l:?}");

    // Bad input.
    for bad in [
        json!({ "name": "", "latitude": 1, "longitude": 1 }),
        json!({ "name": "x", "latitude": 91, "longitude": 1 }),
        json!({ "name": "x", "latitude": 1, "longitude": 1, "radius": 0 }),
    ] {
        let (st, _) = call(&t, "POST", "/api/zones", Some(&t.admin), Some(bad), None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _) = call(&t, "PUT", "/api/zones/nope", Some(&t.admin), Some(z.clone()), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = call(&t, "DELETE", "/api/zones/work", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(t.state.hub.states.get("zone.work").is_none());
    let (st, _) = call(&t, "DELETE", "/api/zones/work", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn home_radius_and_map_tiles() {
    let t = setup();
    let (_, c) = call(&t, "GET", "/api/config", Some(&t.user), None, None).await;
    assert_eq!(c["home_radius"], 100.0);
    assert_eq!(c["map_tiles"]["enabled"], false, "street map is off by default: {c}");
    assert_eq!(c["map_tiles"]["url"], "https://tile.openstreetmap.org/{z}/{x}/{y}.png");

    let (st, _) = call(&t, "PATCH", "/api/config", Some(&t.user), Some(json!({ "home_radius": 50 })), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, c) = call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({ "home_radius": 50 })), None).await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(t.state.hub.states.get("zone.home").unwrap().attributes["radius"], 50.0);
    let (st, _) = call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({ "home_radius": 0 })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let on = json!({ "map_tiles": { "enabled": true, "url": "https://tiles.example/{z}/{x}/{y}.png", "attribution": "© Example" } });
    let (st, c) = call(&t, "PATCH", "/api/config", Some(&t.admin), Some(on), None).await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(c["map_tiles"]["enabled"], true);
    for bad in ["http://tiles.example/{z}/{x}/{y}.png", "https://tiles.example/{z}/{x}.png", "javascript:alert(1)//{z}{x}{y}"] {
        let (st, _) =
            call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({ "map_tiles": { "enabled": true, "url": bad, "attribution": "x" } })), None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (st, _) = call(
        &t,
        "PATCH",
        "/api/config",
        Some(&t.admin),
        Some(json!({ "map_tiles": { "enabled": true, "url": "https://t.example/{z}/{x}/{y}", "attribution": " " } })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn geocode_opt_in_proxy() {
    let t = setup();
    // Off by default: 403 with a hub message telling where to turn it on.
    let (_, c) = call(&t, "GET", "/api/config", Some(&t.user), None, None).await;
    assert_eq!(c["geocoding"]["enabled"], false, "address search is off by default: {c}");
    assert_eq!(c["geocoding"]["url"], "https://nominatim.openstreetmap.org");
    let (st, v) = call(&t, "GET", "/api/geocode?q=Bucharest", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["i18n"]["message"], "geocode.error.disabled");

    // Bad base URLs are refused.
    for bad in ["ftp://geo.example", "geo.example", "https://u:p@geo.example", "https://geo.example/?x=1"] {
        let (st, _) = call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({ "geocoding": { "enabled": true, "url": bad } })), None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }

    let body = r#"[{"lat":"44.43","lon":"26.10","name":"Piața Unirii","display_name":"Piața Unirii, Bucharest, Romania","addresstype":"square","boundingbox":["44.42","44.44","26.09","26.11"]}]"#;
    let (url, seen) = crate::geocode::testing::fake(200, body, std::time::Duration::ZERO).await;
    let (st, c) = call(
        &t,
        "PATCH",
        "/api/config",
        Some(&t.admin),
        Some(json!({ "geocoding": { "enabled": true, "url": format!("{url}/"), "allow_local": true } })),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(c["geocoding"]["url"], url, "trailing slash trimmed");

    // Admin only.
    let (st, _) = call(&t, "GET", "/api/geocode?q=Unirii", Some(&t.user), None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, v) = call(&t, "GET", "/api/geocode?q=ab", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["i18n"]["message"], "geocode.error.query_short");

    let (st, v) = call(&t, "GET", "/api/geocode?q=Pia%C8%9Ba%20Unirii&lang=ro-RO", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let r = &v["results"][0];
    assert_eq!(r["name"], "Piața Unirii");
    assert_eq!(r["lat"], 44.43);
    assert_eq!(r["kind"], "square");
    assert_eq!(r["bbox"], json!([44.42, 26.09, 44.44, 26.11]));
    let req = seen.lock()[0].clone();
    let line = req.lines().next().unwrap().to_owned();
    assert!(line.contains("accept-language=ro") && line.contains("format=jsonv2"), "{line}");
    // Only the query leaves the hub: no home location, no names, no token.
    let home = t.state.hub.core_config();
    for leak in [format!("{}", home.latitude), home.location_name.clone(), "Bearer".into(), "admin".into()] {
        assert!(!req.contains(&leak), "request leaks {leak}: {req}");
    }
    // Cached: a second identical search does not reach the server.
    let (st, _) = call(&t, "GET", "/api/geocode?q=pia%C8%9Ba%20unirii&lang=ro", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(seen.lock().len(), 1);
}
