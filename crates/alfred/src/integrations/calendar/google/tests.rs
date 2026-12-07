use super::*;
use crate::integrations::helpers_ext::testutil::*;
use crate::integrations::oauth2;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Json;

/// A tiny Calendar API: one calendar, events kept by id. Token `t1` is
/// expired (401), the refresh endpoint hands out `t2`.
#[derive(Default)]
struct Api {
    events: Mutex<Vec<Value>>,
    writes: Mutex<Vec<(String, Value)>>,
}

fn authed(h: &HeaderMap) -> bool {
    h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer t2")
}

async fn calendar(State(_): State<Arc<Api>>, h: HeaderMap) -> Response {
    if !authed(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(json!({"id": "primary", "summary": "Family"})).into_response()
}

async fn list(State(a): State<Arc<Api>>, h: HeaderMap, axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>) -> Response {
    if !authed(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    assert_eq!(q.get("singleEvents").map(String::as_str), Some("false"));
    let all = a.events.lock().clone();
    // Two pages.
    match q.get("pageToken").map(String::as_str) {
        None => Json(json!({"items": all.iter().take(2).collect::<Vec<_>>(), "nextPageToken": "p2"})).into_response(),
        Some("p2") => Json(json!({"items": all.iter().skip(2).collect::<Vec<_>>()})).into_response(),
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn insert(State(a): State<Arc<Api>>, h: HeaderMap, Json(b): Json<Value>) -> Response {
    if !authed(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    a.writes.lock().push(("insert".into(), b.clone()));
    let mut e = b.clone();
    e["status"] = json!("confirmed");
    a.events.lock().push(e.clone());
    Json(e).into_response()
}

async fn one(State(a): State<Arc<Api>>, h: HeaderMap, method: axum::http::Method, Path((_, id)): Path<(String, String)>, body: axum::body::Bytes) -> Response {
    if !authed(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut evs = a.events.lock();
    let Some(i) = evs.iter().position(|e| e["id"] == json!(id)) else { return StatusCode::NOT_FOUND.into_response() };
    if method == axum::http::Method::DELETE {
        a.writes.lock().push(("delete".into(), json!(id)));
        evs.remove(i);
        return StatusCode::NO_CONTENT.into_response();
    }
    let b: Value = serde_json::from_slice(&body).unwrap();
    a.writes.lock().push(("patch".into(), b.clone()));
    for (k, v) in b.as_object().unwrap() {
        evs[i][k] = v.clone();
    }
    Json(evs[i].clone()).into_response()
}

async fn token(axum::Form(f): axum::Form<HashMap<String, String>>) -> Response {
    assert_eq!(f.get("refresh_token").map(String::as_str), Some("r1"));
    Json(json!({"access_token": "t2", "expires_in": 3600})).into_response()
}

#[tokio::test]
async fn google_calendar_two_way() {
    let (h, _d) = hub();
    let api = Arc::new(Api::default());
    // Google times are whole seconds.
    let now = DateTime::from_timestamp(Utc::now().timestamp(), 0).unwrap();
    let day = |d: i64| (now + chrono::Duration::days(d)).date_naive().format("%Y-%m-%d").to_string();
    let at = |m: i64| (now + chrono::Duration::minutes(m)).to_rfc3339();
    let weekly_start = now - chrono::Duration::days(14) - chrono::Duration::minutes(10);
    let occ = |w: i64| (weekly_start + chrono::Duration::weeks(w)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    *api.events.lock() = vec![
        // Weekly series in progress right now (started 2 weeks ago); next week's occurrence moved, the one after cancelled.
        json!({"id": "series1", "status": "confirmed", "summary": "Swim", "start": {"dateTime": weekly_start.to_rfc3339()}, "end": {"dateTime": (weekly_start + chrono::Duration::hours(1)).to_rfc3339()}, "recurrence": ["RRULE:FREQ=WEEKLY;COUNT=10"]}),
        json!({"id": "series1_moved", "status": "confirmed", "recurringEventId": "series1", "originalStartTime": {"dateTime": occ(3)}, "summary": "Swim (late)", "start": {"dateTime": at(7 * 24 * 60 + 120)}, "end": {"dateTime": at(7 * 24 * 60 + 180)}}),
        json!({"id": "series1_cancel", "status": "cancelled", "recurringEventId": "series1", "originalStartTime": {"dateTime": occ(4)}}),
        json!({"id": "allday1", "status": "confirmed", "summary": "Holiday", "location": "Beach", "start": {"date": day(2)}, "end": {"date": day(3)}}),
        json!({"id": "gone1", "status": "cancelled"}),
    ];
    let app = axum::Router::new()
        .route("/calendars/{cal}", get(calendar))
        .route("/calendars/{cal}/events", get(list).post(insert))
        .route("/calendars/{cal}/events/{id}", axum::routing::patch(one).delete(one))
        .route("/token", axum::routing::post(token))
        .with_state(api.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // Not connected yet → setup refuses.
    assert!(format!("{:#}", setup(&h, &GoogleCalendar, "google_calendar", "g1", json!({"x_base_url": base})).await.err().unwrap()).contains("Connect"));

    oauth2::set_credential(&h, "google_calendar", &oauth2::AppCredential { client_id: "cid".into(), client_secret: "sec".into() }).unwrap();
    // `t1` is stale (expiry unknown) → the API's 401 triggers one refresh. The
    // test token URL comes from the spec, so point it at the mock.
    oauth2::store_token(&h, "g1", &oauth2::Token { access_token: "t1".into(), refresh_token: Some("r1".into()), expires_at: 0, scope: None, reauth: false }).unwrap();
    // Default title → the calendar's own name ("Family").
    let mut e = entry("google_calendar", "g1", json!({"x_base_url": base}));
    e.title = "Google Calendar".into();
    let mut _c = SetupCtx::new(h.clone(), e);
    TOKEN_URL.scope(format!("{base}/token"), GoogleCalendar.setup(&mut _c)).await.unwrap();
    assert_eq!(oauth2::token(&h, "g1").unwrap().access_token, "t2");
    wait_for(|| state(&h, "calendar.family") == "on", "series in progress").await;
    assert_eq!(attr(&h, "calendar.family", "message"), json!("Swim"));
    assert_eq!(attr(&h, "calendar.family", "supported_features"), json!(7));

    let r = call(&h, "calendar", "get_events", json!({"entity_id": "calendar.family", "start_date_time": now.to_rfc3339(), "duration": {"days": 30}})).await.unwrap();
    let evs = r.response["calendar.family"]["events"].as_array().unwrap().clone();
    let names: Vec<&str> = evs.iter().map(|e| e["summary"].as_str().unwrap()).collect();
    // Current Swim, Holiday, moved Swim (late) instead of week 3, week 4 cancelled, weeks 5–6 regular.
    assert_eq!(names[..3], ["Swim", "Holiday", "Swim (late)"], "{names:?}");
    assert_eq!(names.iter().filter(|n| **n == "Swim").count(), 1 + 2, "weeks 5 and 6 fall in the 30 days: {names:?}");
    let holiday = evs.iter().find(|e| e["summary"] == "Holiday").unwrap();
    assert_eq!(holiday["location"], json!("Beach"));
    assert_eq!(holiday["start"], json!(day(2)));

    // Create → insert with a Google-valid id.
    let r = call(&h, "calendar", "create_event", json!({"entity_id": "calendar.family", "summary": "Dentist", "start_date_time": at(60 * 24), "end_date_time": at(60 * 25), "rrule": "FREQ=MONTHLY;COUNT=2"})).await.unwrap();
    let uid = r.response["uid"].as_str().unwrap().to_owned();
    assert!(valid_id(&uid), "{uid}");
    let (kind, b) = api.writes.lock().last().cloned().unwrap();
    assert_eq!(kind, "insert");
    assert_eq!(b["id"], json!(uid));
    assert_eq!(b["recurrence"], json!(["RRULE:FREQ=MONTHLY;COUNT=2"]));
    assert!(b["start"]["dateTime"].as_str().unwrap().ends_with('Z'));

    // Update the moved occurrence → patch without recurrence.
    call(&h, "calendar", "update_event", json!({"entity_id": "calendar.family", "uid": "series1_moved", "summary": "Swim (later)"})).await.unwrap();
    let (kind, b) = api.writes.lock().last().cloned().unwrap();
    assert_eq!(kind, "patch");
    assert_eq!(b["summary"], json!("Swim (later)"));
    assert!(b.get("recurrence").is_none());
    // The series keeps its EXDATEs from the exceptions when patched.
    call(&h, "calendar", "update_event", json!({"entity_id": "calendar.family", "uid": "series1", "location": "Pool"})).await.unwrap();
    let (_, b) = api.writes.lock().last().cloned().unwrap();
    let rec: Vec<String> = serde_json::from_value(b["recurrence"].clone()).unwrap();
    assert_eq!(rec[0], "RRULE:FREQ=WEEKLY;COUNT=10");
    assert_eq!(rec.len(), 3, "{rec:?}");

    // Delete.
    call(&h, "calendar", "delete_event", json!({"entity_id": "calendar.family", "uid": "allday1"})).await.unwrap();
    assert_eq!(api.writes.lock().last().unwrap().0, "delete");
    assert!(call(&h, "calendar", "delete_event", json!({"entity_id": "calendar.family", "uid": "allday1"})).await.is_err());
}
