use super::*;

/// Does a `state_changed` event matter to some trigger? `None`: some trigger wants every entity.
pub(super) fn state_filter(triggers: &[(usize, Trigger, Value)]) -> Option<std::collections::HashSet<String>> {
    let mut all = std::collections::HashSet::new();
    for (_, t, _) in triggers {
        match t {
            Trigger::State { .. } | Trigger::NumericState { .. } | Trigger::Zone { .. } | Trigger::EntityEvent { .. } | Trigger::Template { .. } => {
                all.extend(trigger_entities(t)?)
            }
            Trigger::Event { event_type, .. } if event_type.iter().any(|e| e == EVENT_STATE_CHANGED || e == "*") => return None,
            _ => {}
        }
    }
    Some(all)
}

pub(super) async fn bus_listener(
    eng: Weak<Engine>,
    hub: Arc<Hub>,
    id: String,
    triggers: Vec<(usize, Trigger, Value)>,
    tvars: Map<String, Value>,
    mut rx: tokio::sync::broadcast::Receiver<std::sync::Arc<crate::core::Event>>,
) {
    // template trigger last values
    let mut tmpl_last: HashMap<usize, bool> = HashMap::new();
    for (i, t, _) in &triggers {
        if let Trigger::Template { value_template, .. } = t {
            tmpl_last.insert(*i, template::render_bool(&hub, value_template, &tvars).unwrap_or(false));
        }
    }
    // Per trigger, computed once: its `id` / `idx` and (templates) the entities it reads.
    let ids: Vec<(Value, Value)> =
        triggers.iter().map(|(idx, _, raw)| (raw.get("id").cloned().unwrap_or_else(|| json!(idx.to_string())), json!(idx.to_string()))).collect();
    let tmpl_refs: Vec<Option<std::collections::HashSet<String>>> =
        triggers.iter().map(|(_, t, _)| if matches!(t, Trigger::Template { .. }) { trigger_entities(t) } else { None }).collect();
    // State changes of entities no trigger reads are dropped before any work.
    let wanted = state_filter(&triggers);
    // `for:` timers die with this listener (automation edited, disabled or
    // deleted) and when replaced: dropping an `AbortOnDrop` aborts the task.
    let mut pending_for: HashMap<(usize, String), AbortOnDrop> = HashMap::new();
    while let Some(ev) = recv(&mut rx).await {
        if let (Some(w), Some(eid)) = (&wanted, ev.changed_entity_id()) {
            if !w.contains(eid) {
                continue;
            }
        }
        let Some(engine) = eng.upgrade() else { return };
        for (n, (idx, t, _)) in triggers.iter().enumerate() {
            let (tid, idx_v) = &ids[n];
            let fire = |vars: Value, ctx: &Context| {
                let mut v = vars;
                v["id"] = tid.clone();
                v["idx"] = idx_v.clone();
                match &ev.actor {
                    // An event fired by a caller's action (a phone's notification answer):
                    // the run acts as them, step-up from away checked up front (#44).
                    Some(a) => {
                        if let Err(e) = engine.trigger_by(&id, v, ctx.child(), false, Some(a.clone())) {
                            tracing::warn!("automation {id}: not run as {}: {e:#}", a.who.name);
                        }
                    }
                    None => engine.trigger(&id, v, ctx.child(), false),
                }
            };
            match t {
                Trigger::State { entity_ids, from, to, attribute, r#for } if ev.event_type == EVENT_STATE_CHANGED => {
                    let Some(ch) = ev.state_change() else { continue };
                    if !entity_ids.contains(&ch.entity_id) {
                        continue;
                    }
                    let Some(new) = &ch.new_state else { continue };
                    let (oldv, newv) = match attribute {
                        Some(a) => (
                            ch.old_state.as_ref().and_then(|s| s.attributes.get(a)).map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())),
                            new.attributes.get(a).map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())),
                        ),
                        None => (ch.old_state.as_ref().map(|s| s.state.clone()), Some(new.state.clone())),
                    };
                    if oldv == newv {
                        continue;
                    }
                    let key = (*idx, ch.entity_id.clone());
                    pending_for.remove(&key);
                    if !list_match(from, oldv.as_deref()) || !list_match(to, newv.as_deref()) {
                        continue;
                    }
                    // Ignore transitions out of/into unavailable unless explicitly asked.
                    if to.is_none() && from.is_none() && (newv.as_deref() == Some("unavailable") || oldv.as_deref() == Some("unavailable")) {
                        continue;
                    }
                    let vars = json!({ "platform": "state", "entity_id": ch.entity_id, "from_state": state_json(ch.old_state.as_deref()), "to_state": state_json(ch.new_state.as_deref()), "description": format!("state of {}", ch.entity_id) });
                    match r#for {
                        None => fire(vars, &ev.context),
                        Some(d) => {
                            let (d, eng2, hub2, id2, eid, changed, tid2, ctx) =
                                (*d, eng.clone(), hub.clone(), id.clone(), ch.entity_id.clone(), new.last_updated, tid.clone(), ev.context.clone());
                            let attr = attribute.clone();
                            let want = newv.clone();
                            let h = tokio::spawn(async move {
                                tokio::time::sleep(d).await;
                                let still = hub2.states.get(&eid).is_some_and(|s| match &attr {
                                    Some(a) => s.attributes.get(a).map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())) == want,
                                    None => Some(s.state.clone()) == want && s.last_changed <= changed,
                                });
                                if still {
                                    if let Some(e) = eng2.upgrade() {
                                        let mut v = vars;
                                        v["id"] = tid2;
                                        v["for"] = json!(d.as_secs());
                                        e.trigger(&id2, v, ctx.child(), false);
                                    }
                                }
                            });
                            pending_for.insert(key, AbortOnDrop(h));
                        }
                    }
                }
                Trigger::NumericState { entity_ids, attribute, above, below, value_template, r#for } if ev.event_type == EVENT_STATE_CHANGED => {
                    let Some(ch) = ev.state_change() else { continue };
                    if !entity_ids.contains(&ch.entity_id) {
                        continue;
                    }
                    let Some(new) = &ch.new_state else { continue };
                    let Some(nv) = numeric_value(&hub, new, attribute, value_template) else { continue };
                    let was = ch
                        .old_state
                        .as_ref()
                        .and_then(|o| numeric_value(&hub, o, attribute, value_template))
                        .is_some_and(|ov| in_range(&hub, ov, above, below));
                    let key = (*idx, ch.entity_id.clone());
                    let now_in = in_range(&hub, nv, above, below);
                    if !now_in {
                        pending_for.remove(&key);
                        continue;
                    }
                    if was {
                        continue;
                    }
                    let vars = json!({ "platform": "numeric_state", "entity_id": ch.entity_id, "from_state": state_json(ch.old_state.as_deref()), "to_state": state_json(ch.new_state.as_deref()), "description": format!("numeric state of {}", ch.entity_id) });
                    match r#for {
                        None => fire(vars, &ev.context),
                        Some(d) => {
                            let (d, eng2, hub2, id2, eid, tid2, ctx) =
                                (*d, eng.clone(), hub.clone(), id.clone(), ch.entity_id.clone(), tid.clone(), ev.context.clone());
                            let (attr, ab, be, vt) = (attribute.clone(), above.clone(), below.clone(), value_template.clone());
                            let h = tokio::spawn(async move {
                                tokio::time::sleep(d).await;
                                let still =
                                    hub2.states.get(&eid).and_then(|s| numeric_value(&hub2, &s, &attr, &vt)).is_some_and(|v| in_range(&hub2, v, &ab, &be));
                                if still {
                                    if let Some(e) = eng2.upgrade() {
                                        let mut v = vars;
                                        v["id"] = tid2;
                                        e.trigger(&id2, v, ctx.child(), false);
                                    }
                                }
                            });
                            pending_for.insert(key, AbortOnDrop(h));
                        }
                    }
                }
                Trigger::Event { event_type, event_data } => {
                    if !event_type.iter().any(|t| t == &ev.event_type || t == "*") {
                        continue;
                    }
                    if !event_data.iter().all(|(k, v)| ev.data.get(k) == Some(v)) {
                        continue;
                    }
                    fire(
                        json!({ "platform": "event", "event": serde_json::to_value(&*ev).unwrap_or_default(), "description": format!("event {}", ev.event_type) }),
                        &ev.context,
                    );
                }
                Trigger::Webhook { webhook_id, allowed_methods, local_only } if ev.event_type == EVENT_WEBHOOK => {
                    if !crate::automation::webhook::matches(&ev.data, webhook_id, allowed_methods, *local_only) {
                        continue;
                    }
                    let mut v = ev.data.to_value();
                    v["platform"] = json!("webhook");
                    v["description"] = json!(format!("webhook {webhook_id}"));
                    fire(v, &ev.context);
                }
                Trigger::Mqtt { topic, payload } if ev.event_type == EVENT_MQTT_MESSAGE => {
                    let t = ev.data.get("topic").and_then(Value::as_str).unwrap_or("");
                    if !mqtt_match(topic, t) {
                        continue;
                    }
                    let p = ev.data.get("payload").and_then(Value::as_str).unwrap_or("");
                    if payload.as_deref().is_some_and(|want| want != p) {
                        continue;
                    }
                    let payload_json: Value = serde_json::from_str(p).unwrap_or(Value::Null);
                    fire(
                        json!({ "platform": "mqtt", "topic": t, "payload": p, "payload_json": payload_json, "description": format!("mqtt {t}") }),
                        &ev.context,
                    );
                }
                Trigger::Zone { entity_ids, zone, event } if ev.event_type == EVENT_STATE_CHANGED => {
                    if let Some(v) = zone_match(&hub, entity_ids, zone, event, &ev) {
                        fire(v, &ev.context);
                    }
                }
                Trigger::EntityEvent { entity_id, event_types } if ev.event_type == EVENT_STATE_CHANGED => {
                    if let Some(v) = entity_event_match(entity_id, event_types, &ev) {
                        fire(v, &ev.context);
                    }
                }
                Trigger::Tag { tag_ids, device_ids } if ev.event_type == EVENT_TAG_SCANNED => {
                    if let Some(v) = tag_match(tag_ids, device_ids, &ev) {
                        fire(v, &ev.context);
                    }
                }
                Trigger::Template { value_template, r#for } if ev.event_type == EVENT_STATE_CHANGED => {
                    let changed = ev.changed_entity_id().unwrap_or("");
                    if tmpl_refs[n].as_ref().is_some_and(|r| !r.contains(changed)) {
                        continue;
                    }
                    let now = template::render_bool(&hub, value_template, &tvars).unwrap_or(false);
                    let before = tmpl_last.insert(*idx, now).unwrap_or(false);
                    let key = (*idx, String::new());
                    if !now {
                        pending_for.remove(&key);
                    }
                    if now && !before {
                        let vars = json!({ "platform": "template", "entity_id": changed, "description": "template" });
                        match r#for {
                            None => fire(vars, &ev.context),
                            Some(d) => {
                                let (d, eng2, hub2, id2, vt, tid2, ctx, tv) =
                                    (*d, eng.clone(), hub.clone(), id.clone(), value_template.clone(), tid.clone(), ev.context.clone(), tvars.clone());
                                pending_for.insert(
                                    key,
                                    AbortOnDrop(tokio::spawn(async move {
                                        tokio::time::sleep(d).await;
                                        if template::render_bool(&hub2, &vt, &tv).unwrap_or(false) {
                                            if let Some(e) = eng2.upgrade() {
                                                let mut v = vars;
                                                v["id"] = tid2;
                                                e.trigger(&id2, v, ctx.child(), false);
                                            }
                                        }
                                    })),
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// MQTT topic filter match with `+` and `#`.
pub fn mqtt_match(filter: &str, topic: &str) -> bool {
    let mut f = filter.split('/');
    let mut t = topic.split('/');
    loop {
        match (f.next(), t.next()) {
            (Some("#"), _) => return true,
            (Some("+"), Some(_)) => {}
            (Some(a), Some(b)) if a == b => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

pub(super) async fn sleep_until(at: DateTime<Utc>) {
    let d = (at - Utc::now()).to_std().unwrap_or(Duration::ZERO);
    tokio::time::sleep(d).await;
}

/// `local` in `tz` as an instant: the earlier one when the clock goes back, and
/// the first valid instant after the gap when `local` is skipped (spring forward:
/// 02:30 on a 02:00 → 03:00 night is 03:00).
pub(super) fn local_instant(tz: chrono_tz::Tz, local: chrono::NaiveDateTime) -> Option<DateTime<Utc>> {
    if let Some(t) = tz.from_local_datetime(&local).earliest() {
        return Some(t.with_timezone(&Utc));
    }
    // In a gap: gaps start and end on whole minutes; step to the first valid one.
    let mut m = local.with_second(0)?.with_nanosecond(0)?;
    for _ in 0..(26 * 60) {
        m += chrono::Duration::minutes(1);
        if let Some(t) = tz.from_local_datetime(&m).earliest() {
            return Some(t.with_timezone(&Utc));
        }
    }
    None
}

/// Next instant strictly after `after` (and after `fired`, the last one fired) at
/// local time `t` in `tz`: today's or tomorrow's.
pub(super) fn next_time_at(t: chrono::NaiveTime, tz: chrono_tz::Tz, after: DateTime<Utc>, fired: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    let after = fired.map_or(after, |f| f.max(after));
    let today = after.with_timezone(&tz).date_naive();
    (0..3).find_map(|day| local_instant(tz, (today + chrono::Duration::days(day)).and_time(t)).filter(|c| *c > after))
}

pub(super) async fn time_listener(eng: Weak<Engine>, hub: Arc<Hub>, id: String, at: Vec<TimeAt>, tid: Value) {
    // Last instant fired: never fired again (no double fire when the wall
    // clock and the timer disagree by a few ms, or the clock steps back).
    let mut fired: Option<DateTime<Utc>> = None;
    loop {
        let tz = hub.core_config().tz();
        // Next occurrence among all `at` values.
        let mut next: Option<(DateTime<Utc>, String)> = None;
        for a in &at {
            let t = match a {
                TimeAt::Fixed(t) => Some(*t),
                TimeAt::Entity(e) => hub.states.get(e).and_then(|s| {
                    parse_time(&s.state).ok().or_else(|| chrono::DateTime::parse_from_rfc3339(&s.state).ok().map(|d| d.with_timezone(&tz).time()))
                }),
            };
            let Some(t) = t else { continue };
            if let Some(cand) = next_time_at(t, tz, Utc::now(), fired) {
                if next.as_ref().is_none_or(|(n, _)| cand < *n) {
                    next = Some((cand, t.format("%H:%M:%S").to_string()));
                }
            }
        }
        let Some((when, label)) = next else {
            tokio::time::sleep(Duration::from_secs(30)).await;
            continue;
        };
        // Wake at least every 5 min to pick up entity/timezone changes.
        let cap = Utc::now() + chrono::Duration::minutes(5);
        if when > cap {
            sleep_until(cap).await;
            continue;
        }
        sleep_until(when).await;
        // Clock stepped back while sleeping: not due yet.
        if Utc::now() + chrono::Duration::seconds(1) < when {
            continue;
        }
        let Some(e) = eng.upgrade() else { return };
        fired = Some(when);
        e.trigger(&id, json!({ "platform": "time", "now": Utc::now(), "at": label, "id": tid, "description": format!("time {label}") }), Context::new(), false);
    }
}

/// Longest single sleep of the clock-driven listeners: a wall-clock target is
/// rechecked at least this often, so clock steps (NTP) and slew are followed.
pub(super) const CLOCK_RECHECK: Duration = Duration::from_secs(5 * 60);

/// First whole second strictly after `after` matching the pattern (local time
/// in `tz`), searching up to 25 h ahead.
pub(super) fn next_pattern_match((h, m, s): (&Pattern, &Pattern, &Pattern), tz: chrono_tz::Tz, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let after = after.with_timezone(&tz);
    let mut cand = after.with_nanosecond(0).unwrap_or(after) + chrono::Duration::seconds(1);
    let limit = after + chrono::Duration::hours(25);
    while cand < limit && !(h.matches(cand.hour()) && m.matches(cand.minute()) && s.matches(cand.second())) {
        // Skip fast when the hour/minute doesn't match.
        if !h.matches(cand.hour()) {
            cand = (cand + chrono::Duration::hours(1)).with_minute(0).and_then(|c| c.with_second(0)).unwrap_or(cand + chrono::Duration::hours(1));
        } else if !m.matches(cand.minute()) {
            cand = (cand + chrono::Duration::minutes(1)).with_second(0).unwrap_or(cand + chrono::Duration::minutes(1));
        } else {
            cand += chrono::Duration::seconds(1);
        }
    }
    (cand < limit).then(|| cand.with_timezone(&Utc))
}

pub(super) async fn pattern_listener(eng: Weak<Engine>, hub: Arc<Hub>, id: String, (h, m, s): (Pattern, Pattern, Pattern), tid: Value) {
    // Last second fired: never fire it (or an earlier one) again, even if the
    // wall clock is slewed or stepped back.
    let mut fired: Option<DateTime<Utc>> = None;
    loop {
        let tz = hub.core_config().tz();
        let now = Utc::now();
        let from = fired.map_or(now, |f| f.max(now));
        let Some(next) = next_pattern_match((&h, &m, &s), tz, from) else {
            tokio::time::sleep(CLOCK_RECHECK).await;
            continue;
        };
        // Sleep in bounded steps and recompute: the target is wall time.
        if (next - now).to_std().is_ok_and(|d| d > CLOCK_RECHECK) {
            tokio::time::sleep(CLOCK_RECHECK).await;
            continue;
        }
        sleep_until(next).await;
        // Clock stepped back while sleeping: not due yet.
        if Utc::now() + chrono::Duration::seconds(1) < next {
            continue;
        }
        let Some(e) = eng.upgrade() else { return };
        fired = Some(next);
        e.trigger(&id, json!({ "platform": "time_pattern", "now": Utc::now(), "id": tid, "description": "time pattern" }), Context::new(), false);
    }
}

pub(super) async fn sun_listener(eng: Weak<Engine>, hub: Arc<Hub>, id: String, event: String, offset: chrono::Duration, tid: Value) {
    // Last instant fired. Recomputing right after firing can yield the same
    // event again (a few ms later), so search past it: sunrises / sunsets are
    // ~24 h apart, an hour after the last one is well clear of it.
    let mut fired: Option<DateTime<Utc>> = None;
    loop {
        let cfg = hub.core_config();
        let ev = if event == "sunrise" { crate::integrations::sun::SunEvent::Sunrise } else { crate::integrations::sun::SunEvent::Sunset };
        let from = fired.map_or(Utc::now(), |f| (f + chrono::Duration::hours(1)).max(Utc::now()));
        // Search from (now - offset) so negative offsets still find today's event.
        // Offsets are bounded at parse time; checked anyway (a panic kills the hub).
        let at = from
            .checked_sub_signed(offset)
            .and_then(|base| crate::integrations::sun::next_sun_event(cfg.latitude, cfg.longitude, ev, base))
            .and_then(|n| n.checked_add_signed(offset));
        let Some(at) = at else {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            continue;
        };
        let cap = Utc::now() + chrono::Duration::minutes(10);
        if at > cap {
            sleep_until(cap).await;
            continue;
        }
        sleep_until(at).await;
        if Utc::now() + chrono::Duration::seconds(1) < at {
            continue;
        }
        let Some(e) = eng.upgrade() else { return };
        fired = Some(at);
        e.trigger(&id, json!({ "platform": "sun", "event": event, "offset": offset.num_seconds(), "id": tid, "description": event }), Context::new(), false);
    }
}

/// Event instances of a calendar overlapping [from, to) via `calendar.get_events`.
pub(super) async fn calendar_events(hub: &Arc<Hub>, entity_id: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<Value>> {
    let data = json!({ "entity_id": entity_id, "start_date_time": from.to_rfc3339(), "end_date_time": to.to_rfc3339() });
    let r = hub.call_service("calendar", "get_events", Default::default(), data.as_object().cloned().unwrap_or_default(), Context::new()).await?;
    Ok(r.response.get(entity_id).and_then(|v| v.get("events")).and_then(Value::as_array).cloned().unwrap_or_default())
}

pub(super) fn event_time(v: &Value, tz: chrono_tz::Tz) -> Option<DateTime<Utc>> {
    let s = v.as_str()?;
    chrono::DateTime::parse_from_rfc3339(s).map(|t| t.with_timezone(&Utc)).ok().or_else(|| {
        let d = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
        Some(crate::integrations::calendar::ics::local_to_utc(tz, d.and_hms_opt(0, 0, 0)?))
    })
}

/// HA `calendar` trigger: fires at each event's start (or end) + offset. Events
/// whose moment passed before the automation was loaded do not fire.
pub(super) async fn calendar_listener(eng: Weak<Engine>, hub: Arc<Hub>, id: String, entity_id: String, event: String, offset: chrono::Duration, tid: Value) {
    // Instances fired, with their moment: one is due only while its moment is
    // after `since - 1 s`, so older entries can never fire again and are dropped.
    let mut fired: HashMap<(String, String), DateTime<Utc>> = HashMap::new();
    let mut since = Utc::now();
    loop {
        let now = Utc::now();
        let tz = hub.core_config().tz();
        // Instances whose start/end lies in [now - offset - 1 day, now - offset + 1 day].
        let base = now - offset;
        // The calendar may not be loaded yet (hub start): retry soon.
        let (events, mut next) = match calendar_events(&hub, &entity_id, base - chrono::Duration::days(1), base + chrono::Duration::days(1)).await {
            Ok(e) => (e, now + chrono::Duration::minutes(5)),
            Err(_) => (vec![], now + chrono::Duration::seconds(30)),
        };
        let mut due = vec![];
        for ev in &events {
            let Some(t) = event_time(&ev[event.as_str()], tz).map(|t| t + offset) else { continue };
            let key = (ev["uid"].as_str().unwrap_or_default().to_owned(), ev["start"].to_string());
            if t <= now && t > since - chrono::Duration::seconds(1) && !fired.contains_key(&key) {
                due.push((key, t, ev.clone()));
            } else if t > now && t < next {
                next = t;
            }
        }
        for (key, t, ev) in due {
            fired.insert(key, t);
            let Some(e) = eng.upgrade() else { return };
            let all_day = ev["start"].as_str().is_some_and(|s| s.len() == 10);
            let mut cal = ev.clone();
            cal["all_day"] = json!(all_day);
            let trig = json!({ "platform": "calendar", "event": event, "offset": offset.num_seconds(), "entity_id": entity_id, "calendar_event": cal, "id": tid, "description": format!("calendar event {}", ev["summary"].as_str().unwrap_or_default()) });
            e.trigger(&id, trig, Context::new(), false);
        }
        since = now;
        fired.retain(|_, t| *t > since - chrono::Duration::seconds(1));
        sleep_until(next).await;
    }
}
