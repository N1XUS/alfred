//! Calendar view (`#/calendar`): the calendars a user can see, with their events
//! in a window, in one request.
//!
//! `GET /api/calendars[?start=…&end=…][&entity_id=a,b]` → `[{entity_id, name,
//! icon?, color?, writable, events?, error?}]`, sorted by name.
//! - Only calendars the user can view; `writable` = the calendar supports writes
//!   **and** the user may control it (writes go through `calendar.create_event` /
//!   `update_event` / `delete_event` like any service call).
//! - With `start` + `end` (RFC 3339 or local `YYYY-MM-DD HH:MM`, house time zone;
//!   at most 100 days) each calendar carries `events` (the `calendar.get_events`
//!   shape). Reading counts as viewing: view-only users get events too. A calendar
//!   that fails (cloud unreachable) gets `error` and the others still answer.

use super::{ApiError, ApiResult, AppState, CurrentUser};
use crate::core::{Context, Target};
use crate::integrations::calendar::parse_datetime;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};

/// Longest window one request may ask for (a month view needs ~42 days).
const MAX_DAYS: i64 = 100;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/calendars", get(list))
}

#[derive(Deserialize)]
struct Q {
    start: Option<String>,
    end: Option<String>,
    entity_id: Option<String>,
}

async fn list(State(s): State<AppState>, u: CurrentUser, Query(q): Query<Q>) -> ApiResult<Json<Value>> {
    let who = s.principal(&u.0);
    let tz = s.hub.core_config().tz();
    let bad = |m: String| ApiError(StatusCode::BAD_REQUEST, m);
    let window = match (&q.start, &q.end) {
        (Some(a), Some(b)) => {
            let (a, b) =
                (parse_datetime(&json!(a), tz).map_err(|e| bad(format!("start: {e}")))?, parse_datetime(&json!(b), tz).map_err(|e| bad(format!("end: {e}")))?);
            if b <= a {
                return Err(bad("end must be after start".into()));
            }
            if b - a > chrono::Duration::days(MAX_DAYS) {
                return Err(bad(format!("at most {MAX_DAYS} days at once")));
            }
            Some((a, b))
        }
        (None, None) => None,
        _ => return Err(bad("give both start and end".into())),
    };
    let only: Option<Vec<&str>> = q.entity_id.as_deref().map(|v| v.split(',').map(str::trim).filter(|x| !x.is_empty()).collect());
    let mut cals: Vec<_> = who
        .filter_states(s.hub.states.all())
        .into_iter()
        .filter(|st| st.entity_id.starts_with("calendar.") && only.as_ref().is_none_or(|o| o.contains(&st.entity_id.as_str())))
        .collect();
    let name = |st: &crate::core::State| st.attributes.get("friendly_name").and_then(Value::as_str).unwrap_or(&st.entity_id).to_owned();
    cals.sort_by_cached_key(|st| (name(st).to_lowercase(), st.entity_id.clone()));

    let futs = cals.iter().map(|st| {
        let hub = s.hub.clone();
        let id = st.entity_id.clone();
        let ctx = Context::user(u.0.id.clone());
        async move {
            let (a, b) = window?;
            let mut data = Map::new();
            data.insert("start_date_time".into(), json!(a.to_rfc3339()));
            data.insert("end_date_time".into(), json!(b.to_rfc3339()));
            // Checked above: the user can view it; reading needs no control right.
            Some(match hub.call_service("calendar", "get_events", Target::entities([id.clone()]), data, ctx).await {
                Ok(r) => Ok(r.response[&id]["events"].as_array().cloned().unwrap_or_default()),
                Err(e) => Err(format!("{e:#}")),
            })
        }
    });
    let results = futures::future::join_all(futs).await;

    let out: Vec<Value> = cals
        .iter()
        .zip(results)
        .map(|(st, r)| {
            let a = &st.attributes;
            let writable = a.get("writable").and_then(Value::as_bool).unwrap_or(false) && who.can_control(&s.hub, &st.entity_id, "create_event");
            let mut v = json!({ "entity_id": st.entity_id, "name": name(st), "writable": writable });
            for k in ["icon", "color"] {
                if let Some(x) = a.get(k).filter(|x| x.is_string()) {
                    v[k] = x.clone();
                }
            }
            match r {
                Some(Ok(ev)) => v["events"] = json!(ev),
                Some(Err(e)) => {
                    v["events"] = json!([]);
                    v["error"] = json!(e);
                }
                None => {}
            }
            v
        })
        .collect();
    Ok(Json(json!(out)))
}
