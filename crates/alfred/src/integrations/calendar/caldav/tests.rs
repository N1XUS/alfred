use super::*;
use crate::integrations::helpers_ext::testutil::*;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};

/// A tiny CalDAV server: principal → home → two calendars (one VTODO-only).
#[derive(Default)]
struct Server {
    /// href → (etag, ics)
    files: Mutex<std::collections::BTreeMap<String, (u32, String)>>,
    puts: Mutex<Vec<(String, String)>>,
}

fn ms(items: &[String]) -> Response {
    let body = format!(
        r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/">{}</d:multistatus>"#,
        items.join("")
    );
    (StatusCode::from_u16(207).unwrap(), [("content-type", "application/xml")], body).into_response()
}

fn resp(href: &str, props: &str) -> String {
    format!("<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>")
}

async fn handle(State(s): State<Arc<Server>>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    // user:secret
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Basic dXNlcjpzZWNyZXQ=") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let path = uri.path().to_owned();
    let body = String::from_utf8_lossy(&body).into_owned();
    match (method.as_str(), path.as_str()) {
        ("PROPFIND", "/dav/") => ms(&[resp("/dav/", "<d:resourcetype><d:collection/></d:resourcetype><d:current-user-principal><d:href>/dav/principals/user/</d:href></d:current-user-principal>")]),
        ("PROPFIND", "/dav/principals/user/") => ms(&[resp("/dav/principals/user/", "<c:calendar-home-set><d:href>/dav/cal/user/</d:href></c:calendar-home-set>")]),
        ("PROPFIND", "/dav/cal/user/") => ms(&[
            resp("/dav/cal/user/", "<d:resourcetype><d:collection/></d:resourcetype>"),
            resp("/dav/cal/user/tasks/", "<d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Tasks</d:displayname><c:supported-calendar-component-set><c:comp name=\"VTODO\"/></c:supported-calendar-component-set>"),
            resp("/dav/cal/user/family/", "<d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Family &amp; Friends</d:displayname><c:supported-calendar-component-set><c:comp name=\"VEVENT\"/></c:supported-calendar-component-set>"),
        ]),
        ("REPORT", "/dav/cal/user/family/") => {
            let files = s.files.lock();
            let items: Vec<String> = files.iter().map(|(h, (etag, ics))| resp(h, &format!("<d:getetag>\"{etag}\"</d:getetag><c:calendar-data>{}</c:calendar-data>", crate::util::xml::escape(ics)))).collect();
            ms(&items)
        }
        ("PUT", p) => {
            let mut files = s.files.lock();
            let cur = files.get(p).map(|(e, _)| *e);
            let if_match = headers.get("if-match").and_then(|v| v.to_str().ok()).map(|v| v.trim_matches('"').to_owned());
            let if_none = headers.get("if-none-match").is_some();
            if (if_none && cur.is_some()) || if_match.is_some_and(|m| Some(m) != cur.map(|c| c.to_string())) {
                return StatusCode::PRECONDITION_FAILED.into_response();
            }
            files.insert(p.to_owned(), (cur.unwrap_or(0) + 1, body.clone()));
            s.puts.lock().push((p.to_owned(), body));
            StatusCode::CREATED.into_response()
        }
        ("DELETE", p) => match s.files.lock().remove(p) {
            Some(_) => StatusCode::NO_CONTENT.into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        },
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn serve(s: Arc<Server>) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = axum::Router::new().fallback(handle).with_state(s);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}

const RECURRING: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:standup\r\nSUMMARY:Standup\r\nDTSTART:20261207T080000Z\r\nDTEND:20261207T081500Z\r\nRRULE:FREQ=DAILY;COUNT=5\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:standup\r\nRECURRENCE-ID:20261209T080000Z\r\nSUMMARY:Standup (moved)\r\nDTSTART:20261209T100000Z\r\nDTEND:20261209T101500Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

#[test]
fn parses_multistatus() {
    let body = r#"<?xml version="1.0"?><multistatus xmlns="DAV:"><response><href>/a/</href><propstat><prop><resourcetype><collection/><calendar xmlns="urn:ietf:params:xml:ns:caldav"/></resourcetype><displayname>Home</displayname></prop><status>HTTP/1.1 200 OK</status></propstat><propstat><prop><getetag/></prop><status>HTTP/1.1 404 Not Found</status></propstat></response></multistatus>"#;
    let r = multistatus(body).unwrap();
    assert_eq!(r.len(), 1);
    assert_eq!((r[0].href.as_str(), r[0].displayname.as_deref(), r[0].etag.as_deref()), ("/a/", Some("Home"), None));
    assert!(r[0].resourcetype.contains(&"calendar".to_owned()));
}

#[test]
fn replace_master_keeps_overrides() {
    let tz: Tz = "UTC".parse().unwrap();
    let mut master = super::super::ics::parse(RECURRING, tz).unwrap().into_iter().find(|e| e.rrule.is_some()).unwrap();
    master.summary = "Daily sync".into();
    let out = replace_master(RECURRING, &master);
    assert!(out.contains("SUMMARY:Daily sync") && out.contains("SUMMARY:Standup (moved)") && out.contains("BEGIN:VTIMEZONE"), "{out}");
    assert_eq!(out.matches("BEGIN:VEVENT").count(), 2);
    assert_eq!(new_href("a b/c@alfred"), "a_b_c_alfred.ics");
}

#[tokio::test]
async fn discovers_reads_and_writes() {
    let s = Arc::new(Server::default());
    s.files.lock().insert("/dav/cal/user/family/standup.ics".into(), (1, RECURRING.into()));
    let port = serve(s.clone()).await;
    let (h, _d) = hub();
    let url = format!("http://127.0.0.1:{port}/dav/");

    // Local addresses only with "Allow local network addresses" (#49).
    let e = setup(&h, &CalDav, "caldav", "loc", json!({"name": "X", "url": url, "username": "user", "password": "secret"}))
        .await
        .err()
        .expect("local address refused by default");
    assert_eq!(crate::i18n::msg_of(&e).map(|m| m.key), Some("net.error.local_blocked"), "{e:#}");
    let bad = setup(&h, &CalDav, "caldav", "bad", json!({"name": "X", "url": url, "username": "user", "password": "nope", "allow_local": true})).await;
    assert!(bad.err().unwrap().to_string().contains("refused"));
    let missing =
        setup(&h, &CalDav, "caldav", "m", json!({"name": "X", "url": url, "username": "user", "password": "secret", "calendar": "Work", "allow_local": true}))
            .await;
    let msg = missing.err().unwrap().to_string();
    assert!(msg.contains("Family & Friends") && !msg.contains("Tasks"), "{msg}");

    let _c =
        setup(&h, &CalDav, "caldav", "c1", json!({"name": "Family", "url": url, "username": "user", "password": "secret", "allow_local": true})).await.unwrap();
    let r = call(
        &h,
        "calendar",
        "get_events",
        json!({"entity_id": "calendar.family", "start_date_time": "2026-12-07T00:00:00Z", "end_date_time": "2026-12-12T00:00:00Z"}),
    )
    .await
    .unwrap();
    let evs = r.response["calendar.family"]["events"].as_array().unwrap().clone();
    assert_eq!(evs.len(), 5, "{evs:?}");
    assert!(evs.iter().any(|e| e["summary"] == "Standup (moved)"));

    // create → PUT with If-None-Match, new resource
    let r = call(
        &h,
        "calendar",
        "create_event",
        json!({"entity_id": "calendar.family", "summary": "Dentist", "start_date_time": "2026-12-10T09:00:00Z", "end_date_time": "2026-12-10T10:00:00Z"}),
    )
    .await
    .unwrap();
    let uid = r.response["uid"].as_str().unwrap().to_owned();
    let (href, body) = s.puts.lock().last().cloned().unwrap();
    assert!(href.starts_with("/dav/cal/user/family/") && href.ends_with(".ics") && body.contains("SUMMARY:Dentist"));

    // update the recurring master → If-Match, overrides kept on the server
    call(&h, "calendar", "update_event", json!({"entity_id": "calendar.family", "uid": "standup", "summary": "Daily sync"})).await.unwrap();
    let server = s.files.lock().get("/dav/cal/user/family/standup.ics").cloned().unwrap();
    assert_eq!(server.0, 2);
    assert!(server.1.contains("SUMMARY:Daily sync") && server.1.contains("RECURRENCE-ID"), "{}", server.1);

    // conflicting edit on the server → precondition failure surfaces, then works after resync
    s.files.lock().get_mut("/dav/cal/user/family/standup.ics").unwrap().0 = 9;
    assert!(call(&h, "calendar", "update_event", json!({"entity_id": "calendar.family", "uid": "standup", "summary": "Late"})).await.is_err());
    call(&h, "calendar", "update_event", json!({"entity_id": "calendar.family", "uid": "standup", "summary": "Late"})).await.unwrap();

    // delete
    call(&h, "calendar", "delete_event", json!({"entity_id": "calendar.family", "uid": uid})).await.unwrap();
    assert_eq!(s.files.lock().len(), 1);
}
