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
    for bad in [json!({ "name": "", "latitude": 1, "longitude": 1 }), json!({ "name": "x", "latitude": 91, "longitude": 1 }), json!({ "name": "x", "latitude": 1, "longitude": 1, "radius": 0 })] {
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
        let (st, _) = call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({ "map_tiles": { "enabled": true, "url": bad, "attribution": "x" } })), None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (st, _) = call(&t, "PATCH", "/api/config", Some(&t.admin), Some(json!({ "map_tiles": { "enabled": true, "url": "https://t.example/{z}/{x}/{y}", "attribution": " " } })), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}
