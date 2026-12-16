//! `GET /api/calendars`: visible calendars with events in a window.

use super::*;

fn at(days: i64) -> String {
    let t = chrono::Utc::now() + chrono::Duration::days(days);
    url::form_urlencoded::byte_serialize(t.to_rfc3339().as_bytes()).collect()
}

async fn wait_state(t: &T, id: &str) {
    for _ in 0..200 {
        if t.state.hub.states.get(id).is_some() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{id} never appeared");
}

#[tokio::test]
async fn calendars_with_events_per_permission() {
    let t = setup();
    let hub = t.state.hub.clone();
    t.state.integrations.create_entry("local_calendar", "Family", json!({"name": "Family", "color": "#16a34a"}).as_object().cloned().unwrap()).await.unwrap();
    t.state.integrations.create_entry("local_calendar", "Work", json!({"name": "Work"}).as_object().cloned().unwrap()).await.unwrap();
    wait_state(&t, "calendar.family").await;
    wait_state(&t, "calendar.work").await;
    for (id, summary) in [("calendar.family", "Dentist"), ("calendar.work", "Standup")] {
        let data = json!({"entity_id": id, "summary": summary, "in": {"days": 2}}).as_object().cloned().unwrap();
        hub.call_service("calendar", "create_event", Default::default(), data, crate::core::Context::new()).await.unwrap();
    }
    // A calendar entity nobody handles: its error stays on its row.
    hub.states.set("calendar.ghost", "off", json!({"friendly_name": "Ghost"}).as_object().cloned().unwrap(), false, crate::core::Context::new());

    // Without a window: the list only.
    let (st, v) = call(&t, "GET", "/api/calendars", Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let ids: Vec<&str> = v.as_array().unwrap().iter().map(|c| c["entity_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["calendar.family", "calendar.ghost", "calendar.work"], "sorted by name");
    assert!(v[0].get("events").is_none());
    assert_eq!((v[0]["color"].as_str(), v[0]["writable"].as_bool()), (Some("#16a34a"), Some(true)));
    assert!(v[2].get("color").is_none());

    let uri = format!("/api/calendars?start={}&end={}", at(-1), at(7));
    let (st, v) = call(&t, "GET", &uri, Some(&t.admin), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v[0]["events"][0]["summary"], json!("Dentist"), "{v}");
    assert_eq!(v[2]["events"][0]["summary"], json!("Standup"), "{v}");
    assert!(v[1]["error"].is_string() && v[1]["events"] == json!([]), "{v}");
    assert!(v[0].get("error").is_none());

    // entity_id narrows the list.
    let (_, v) = call(&t, "GET", &format!("{uri}&entity_id=calendar.work"), Some(&t.admin), None, None).await;
    assert_eq!(v.as_array().unwrap().len(), 1);

    // Restricted user with Family view-only: sees Family (with events), cannot write.
    let kid = t.state.auth.create_user("kid", "password123", "Kid", false).unwrap();
    let mut k = kid.clone();
    k.role = crate::auth::Role::Restricted;
    k.scope = crate::auth::Scope { entities: vec!["calendar.family".into()], view_only: vec!["calendar.family".into()], ..Default::default() };
    t.state.auth.save_user(&k).unwrap();
    let tok = t.state.auth.issue(&kid.id, "t", TokenKind::Session).unwrap();
    let (st, v) = call(&t, "GET", &uri, Some(&tok), None, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v.as_array().unwrap().len(), 1, "{v}");
    assert_eq!((v[0]["entity_id"].as_str(), v[0]["writable"].as_bool()), (Some("calendar.family"), Some(false)));
    assert_eq!(v[0]["events"][0]["summary"], json!("Dentist"));
    let (st, _) = call(
        &t,
        "POST",
        "/api/services/calendar/create_event",
        Some(&tok),
        Some(json!({"entity_id": "calendar.family", "summary": "x", "in": {"days": 1}})),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Bad windows.
    for q in [format!("start={}", at(0)), format!("start={}&end={}", at(2), at(1)), format!("start={}&end={}", at(0), at(200)), "start=x&end=y".into()] {
        let (st, _) = call(&t, "GET", &format!("/api/calendars?{q}"), Some(&t.admin), None, None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{q}");
    }
    let (st, _) = call(&t, "GET", "/api/calendars", None, None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}
