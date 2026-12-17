//! Learning engine tests on a simulated household (60 days).

use super::context::{device_anomalies, occupancy_areas};
use super::journal::*;
use super::live::{House, Live};
use super::sim::{Loc, Sim};
use super::suggest::{self, Feedback, MineCfg};
use super::topology::Topology;
use super::train::{train, Trained};
use super::*;
use crate::core::storage::Storage;
use crate::integrations::demo::virtual_owner;

const DAYS: u32 = 60;
const SPLIT_DAY: u32 = 46;
const EVAL_END_DAY: u32 = 57;

fn chunks(evs: &[Ev]) -> impl FnMut(&mut Vec<Ev>) -> bool + '_ {
    let mut i = 0;
    move |buf: &mut Vec<Ev>| {
        buf.clear();
        if i >= evs.len() {
            return false;
        }
        let n = (evs.len() - i).min(5000);
        buf.extend_from_slice(&evs[i..i + n]);
        i += n;
        true
    }
}

struct World {
    sim: Sim,
    topo: Topology,
    j: Journal,
    evs: Vec<Ev>,
}

fn world() -> World {
    let sim = Sim::generate(7, DAYS);
    let topo = Sim::topology();
    let j = sim.journal(&topo);
    let evs: Vec<Ev> = j.evs.iter().copied().collect();
    World { sim, topo, j, evs }
}

impl World {
    fn day(&self, d: u32) -> u32 {
        self.sim.start + d * 86_400
    }
    fn train_until(&self, t: u32) -> Trained {
        let n = self.evs.partition_point(|e| e.t < t);
        train(&self.topo, &self.j.dicts, chunks(&self.evs[..n]), t)
    }
    /// Replay minute by minute; `f(live, t)` after each minute.
    fn replay(&self, trained: &Trained, end: u32, mut f: impl FnMut(&mut Live, u32)) -> Live {
        let mut live = Live::default();
        let mut i = 0;
        let mut t = self.sim.start;
        while t < end {
            while i < self.evs.len() && self.evs[i].t < t + 60 {
                let ev = self.evs[i];
                if ev.t >= live.now + 60 {
                    live.tick(ev.t, &self.topo, trained);
                }
                live.ingest(&ev, self.j.dicts.entities.name(ev.e), &self.topo, trained);
                i += 1;
            }
            t += 60;
            live.tick(t, &self.topo, trained);
            f(&mut live, t);
        }
        live
    }
}

fn routine_min(tr: &Trained, kind: &str, dt: u8) -> f32 {
    tr.routine(kind, dt).unwrap_or_else(|| panic!("no {kind} routine for day type {dt}: {:?}", tr.routines)).minute
}

#[test]
fn learned_context_matches_ground_truth() {
    let w = world();
    let split = w.day(SPLIT_DAY);
    let trained = w.train_until(split);
    let weekend_beds: Vec<String> = w
        .sim
        .segs
        .iter()
        .filter(|s| s.1 == Loc::Asleep && s.0 < split)
        .filter(|s| matches!(((s.0 - w.sim.start) / 86_400) % 7, 5 | 6) && (s.0 - w.sim.start) % 86_400 > 19 * 3600)
        .map(|s| topology::fmt_minute(((s.0 - w.sim.start) % 86_400) as f32 / 60.0))
        .collect();
    println!("sim weekend bedtimes: {weekend_beds:?}");
    // Day types: Mon–Fri vs Sat/Sun, auto-clustered.
    assert_eq!(trained.day_type, vec![0, 0, 0, 0, 0, 1, 1], "{}", trained.day_type_explanation);
    // Routines within ±15 min of the simulated means.
    for (kind, dt, want) in [
        ("wake", 0, 6.0 * 60.0 + 45.0),
        ("leave", 0, 8.0 * 60.0 + 11.0),
        ("return", 0, 18.0 * 60.0 + 28.0),
        ("bedtime", 0, 23.0 * 60.0),
        ("wake", 1, 8.0 * 60.0 + 30.0),
        ("bedtime", 1, 23.0 * 60.0 + 45.0),
    ] {
        let got = routine_min(&trained, kind, dt);
        println!(
            "routine {kind}/{dt}: learned {} (want {}) conf {:?}",
            topology::fmt_minute(got),
            topology::fmt_minute(want),
            trained.routine(kind, dt).map(|r| r.confidence)
        );
        assert!((got - want).abs() <= 15.0, "{kind} day type {dt}: learned {got} want {want}");
    }
    assert_eq!(trained.sleep_area.as_deref(), Some("bedroom"));

    // Live replay; evaluate on days 46..57 with the model trained on days 0..46.
    let areas = occupancy_areas(&w.topo);
    let (from, to) = (split, w.day(EVAL_END_DAY));
    let (mut occ_ok, mut occ_n, mut tp, mut fp, mut fneg) = (0u32, 0u32, 0u32, 0u32, 0u32);
    let (mut hs_ok, mut hs_n) = (0u32, 0u32);
    let mut confusion: std::collections::BTreeMap<(String, String), u32> = Default::default();
    w.replay(&trained, to, |live, t| {
        if t < from {
            return;
        }
        let truth = w.sim.loc(t);
        for a in &areas {
            let want = match truth {
                Loc::In(x) => x == a,
                Loc::Asleep => a == "bedroom",
                Loc::Away => false,
            };
            let (got, _, _, _) = live.occupancy(a, &w.topo, &trained);
            occ_n += 1;
            if got == want {
                occ_ok += 1;
            }
            match (got, want) {
                (true, true) => tp += 1,
                (true, false) => fp += 1,
                (false, true) => fneg += 1,
                _ => {}
            }
        }
        let want = w.sim.house(t);
        let got = live.house.as_ref().map(|h| h.state.as_str()).unwrap_or("?");
        hs_n += 1;
        if got == want {
            hs_ok += 1;
        } else {
            *confusion.entry((want.to_owned(), got.to_owned())).or_default() += 1;
        }
    });
    let occ_acc = occ_ok as f32 / occ_n as f32;
    let (prec, rec) = (tp as f32 / (tp + fp).max(1) as f32, tp as f32 / (tp + fneg).max(1) as f32);
    let hs_acc = hs_ok as f32 / hs_n as f32;
    println!("occupancy: accuracy {occ_acc:.3} precision {prec:.3} recall {rec:.3} ({occ_n} area-minutes, {} areas)", areas.len());
    println!("house state: accuracy {hs_acc:.3} over {hs_n} minutes; errors (truth, predicted): {confusion:?}");
    assert!(occ_acc >= 0.9, "occupancy accuracy {occ_acc}");
    assert!(rec >= 0.8 && prec >= 0.75, "occupancy precision {prec} recall {rec}");
    assert!(hs_acc >= 0.88, "house state accuracy {hs_acc}");
}

#[test]
fn anomalies_and_thresholds() {
    let w = world();
    let end = w.day(DAYS) - 60;
    let trained = w.train_until(end);
    let (away_burst, night) = (w.day(33) + 14 * 3600, w.day(57) + 2 * 3600 + 30 * 60);
    let (mut away_hit, mut night_hit, mut false_alarm_minutes) = (false, false, 0u32);
    let live = w.replay(&trained, end, |live, t| {
        let on = live.unusual.is_some();
        if on && (away_burst..away_burst + 1800).contains(&t) {
            away_hit = true;
        } else if on && (night..night + 1800).contains(&t) {
            night_hit = true;
            assert!(live.house.as_ref().is_some_and(|h| h.state == House::Sleeping));
        } else if on && t > w.day(10) {
            false_alarm_minutes += 1;
        }
    });
    let reason = live.unusual.as_ref().map(|u| u.reason.clone());
    println!("unusual: away {away_hit}, night {night_hit}, false-alarm minutes after day 10: {false_alarm_minutes}; last reason {reason:?}");
    assert!(away_hit, "motion while away not flagged");
    assert!(night_hit, "night activity not flagged");
    assert!(false_alarm_minutes <= 4 * 60, "too many false alarms: {false_alarm_minutes} min");

    let an = device_anomalies(&trained, &w.topo, &live, end);
    for a in &an {
        println!("anomaly {}: {}", a.kind, a.explanation);
    }
    let has = |kind: &str, e: &str| an.iter().any(|a| a.kind == kind && a.entity_id.as_deref() == Some(e));
    assert!(has("stuck_value", "sensor.kitchen_temperature"));
    assert!(has("stuck_on", "binary_sensor.garage_motion"));
    assert!(has("power_pattern", "sensor.fridge_power"));
    assert!(has("battery_drain", "sensor.front_door_battery"));
    assert!(!an.iter().any(|a| a.entity_id.as_deref() == Some("binary_sensor.hallway_motion")), "healthy sensor flagged");

    // Adaptive thresholds converge to the simulated user's rules (40 lx, 65 %).
    let mut live = live;
    let dark = live.thresholds.get_mut("living_room:dark").and_then(|l| l.threshold()).expect("dark threshold");
    let humid = live.thresholds.get_mut("bathroom:humid").and_then(|l| l.threshold()).expect("humid threshold");
    println!("dark-enough threshold {:.1} lx (acc {:.2}); too-humid threshold {:.1}% (acc {:.2})", dark.0, dark.1, humid.0, humid.1);
    assert!((30.0..=50.0).contains(&dark.0), "dark threshold {}", dark.0);
    assert!((55.0..=68.0).contains(&humid.0), "humid threshold {}", humid.0);
}

fn mine_all(w: &World, feedback: &Feedback, existing: &[String]) -> Vec<suggest::Candidate> {
    let end = w.day(DAYS);
    let trained = w.train_until(end);
    let cfg = MineCfg { feedback, existing, min_support: 6, min_days: 5, min_lift: 3.0 };
    let mut c = suggest::mine(&w.topo, &w.j.dicts, chunks(&w.evs), end, &cfg);
    let t = suggest::templates(&w.topo, &trained, &cfg, &c);
    c.extend(t);
    c
}

#[test]
fn suggestions_from_behaviour_and_devices() {
    let w = world();
    let started = std::time::Instant::now();
    let cpu0 = thread_cpu_ms();
    let fb = Feedback::default();
    let cands = mine_all(&w, &fb, &[]);
    println!(
        "batch (train + mine + templates) over {} events / {} days: cpu {} ms, wall {} ms, journal {} KB",
        w.evs.len(),
        DAYS,
        thread_cpu_ms() - cpu0,
        started.elapsed().as_millis(),
        w.j.memory_bytes() / 1024
    );
    assert!(w.j.memory_bytes() < 10 * 1024 * 1024);
    for c in &cands {
        println!("[{}] {} ({:.2}) — {}", c.kind, c.title, c.confidence, c.why);
    }
    let hall = cands
        .iter()
        .find(|c| {
            c.kind == "pattern"
                && c.automation["triggers"][0]["entity_id"] == "binary_sensor.front_door"
                && c.automation["triggers"][0]["to"] == "on"
                && c.actions.iter().any(|a| a == "light.hall_light")
        })
        .expect("hall light after front door");
    assert!(hall.confidence >= 0.6, "hall confidence {}", hall.confidence);
    assert!(hall.why.contains("Hall Light") && hall.why.contains("Front Door opened"), "{}", hall.why);
    assert!(hall.automation["conditions"].as_array().is_some_and(|c| !c.is_empty()), "evening condition expected");
    // TV on → living room light dims.
    assert!(
        cands.iter().any(|c| c.triggers.iter().any(|t| t == "media_player.tv") && c.automation["actions"][0]["data"]["brightness_pct"].is_number()),
        "TV → dim"
    );
    // The porch light is only ever switched by an automation: never suggested.
    assert!(!cands.iter().any(|c| c.actions.iter().any(|a| a == "light.porch_light")), "automation-caused action leaked into suggestions");
    // Device templates + energy.
    assert!(cands.iter().any(|c| c.blueprint.as_deref() == Some("homeassistant/motion_light.yaml")));
    assert!(cands.iter().any(|c| c.kind == "energy" && c.actions.iter().any(|a| a == "switch.tv_plug")), "standby suggestion");
    assert!(cands.iter().any(|c| c.kind == "energy" && c.actions.iter().any(|a| a == "light.kitchen_light")), "left-on suggestion");

    // Dismissed suggestions stay suppressed (and similar ones with them).
    let mut fb = Feedback::default();
    fb.dismissed.push((hall.kind.clone(), hall.triggers.clone(), hall.actions.clone()));
    let again = mine_all(&w, &fb, &[]);
    assert!(!again.iter().any(|c| c.triggers.iter().any(|t| t == "binary_sensor.front_door") && c.actions.iter().any(|a| a == "light.hall_light")));
    let mut store = vec![];
    suggest::refresh_store(&mut store, cands.clone(), chrono::Utc::now());
    let id = hall.id();
    store.iter_mut().find(|s| s.id == id).expect("in store").state = "dismissed".into();
    suggest::refresh_store(&mut store, again, chrono::Utc::now());
    assert_eq!(store.iter().find(|s| s.id == id).map(|s| s.state.as_str()), Some("dismissed"));
    assert_eq!(store.iter().filter(|s| s.id == id).count(), 1);

    // Already automated → not suggested.
    let existing =
        vec![serde_json::json!({"triggers": [{"entity_id": "binary_sensor.front_door"}], "actions": [{"target": {"entity_id": "light.hall_light"}}]})
            .to_string()];
    assert!(!mine_all(&w, &Feedback::default(), &existing).iter().any(|c| c.id() == id));
}

fn test_hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    for (id, name, area, dc, unit) in super::sim::ENTITIES {
        let mut a = Map::new();
        a.insert("friendly_name".into(), json!(name));
        if let Some(dc) = dc {
            a.insert("device_class".into(), json!(dc));
        }
        if let Some(u) = unit {
            a.insert("unit_of_measurement".into(), json!(u));
        }
        let area_id = area.map(|n| hub.registry.ensure_area(n).id);
        hub.registry.get_or_create_entity("sim", Some(id), id, None, area_id);
        let st = if id.starts_with("person.") {
            "home"
        } else if unit.is_some() {
            "10"
        } else {
            "off"
        };
        hub.set_state(id, st, a, Context::new());
        if !id.starts_with("sensor.") && !id.starts_with("binary_sensor.") && !id.starts_with("person.") {
            hub.services.set_owner(id, virtual_owner("sim"));
        }
    }
    (hub, d)
}

#[tokio::test]
async fn suggestion_drafts_validate_and_run_in_engine() {
    let (hub, _d) = test_hub();
    let engine = Engine::new(hub.clone());
    engine.start().await.unwrap();
    let w = world();
    let cands = mine_all(&w, &Feedback::default(), &[]);
    assert!(cands.len() >= 5);
    for c in &cands {
        // JSON → model → (blueprint) → validate.
        let a: crate::automation::Automation = serde_json::from_value(c.automation.clone()).unwrap();
        let r = engine.resolve(&a).unwrap_or_else(|e| panic!("{}: {e:#}", c.title));
        crate::automation::model::validate(&r).unwrap_or_else(|e| panic!("{}: {e:#}", c.title));
        // YAML round trip.
        let yaml = serde_yaml_ng::to_string(&c.automation).unwrap();
        let back: crate::automation::Automation = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back.triggers, a.triggers);
    }
    let hall = cands
        .iter()
        .find(|c| {
            c.kind == "pattern"
                && c.automation["triggers"][0]["entity_id"] == "binary_sensor.front_door"
                && c.automation["triggers"][0]["to"] == "on"
                && c.actions.iter().any(|a| a == "light.hall_light")
        })
        .unwrap();
    let mut a: crate::automation::Automation = serde_json::from_value(hall.automation.clone()).unwrap();
    a.id = "learned_hall".into();
    a.alias = "Hall".into();
    let saved = engine.save(a).unwrap();
    engine.trigger(&saved.id, json!({ "platform": "state", "description": "test" }), Context::new(), true);
    let mut on = false;
    for _ in 0..100 {
        if hub.states.is_state("light.hall_light", "on") {
            on = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        on,
        "suggested automation did not switch the hall light on: {:?}",
        engine.traces(&saved.id).iter().map(|t| (t.outcome.clone(), t.error.clone(), t.steps.len())).collect::<Vec<_>>()
    );
    // Blueprint-based suggestion saves as a real automation.
    let ml = cands.iter().find(|c| c.blueprint.is_some()).unwrap();
    let mut a: crate::automation::Automation = serde_json::from_value(ml.automation.clone()).unwrap();
    a.id = "learned_motion".into();
    engine.save(a).unwrap();
    // automation.explain describes it in plain language.
    crate::automation::explain::register(&hub, &engine);
    let r = hub
        .call_service(
            "automation",
            "explain",
            crate::core::Target::default(),
            json!({"automation_id": "learned_hall"}).as_object().cloned().unwrap(),
            Context::new(),
        )
        .await
        .unwrap();
    let summary = r.response["summary"].as_str().unwrap();
    println!("explain: {summary}\nwhy: {}", r.response["why_last_run"]);
    let lower = summary.to_lowercase();
    assert!(lower.contains("front door") && lower.contains("hall light"), "{summary}");
}

#[tokio::test]
async fn hub_integration_services_cause_and_privacy() {
    let (hub, _d) = test_hub();
    let engine = Engine::new(hub.clone());
    engine.start().await.unwrap();
    let l = Learning::start(hub.clone(), engine.clone()).await;
    // Manual (user) change, physical change, automation-caused change.
    hub.set_state("light.hall_light", "on", Map::new(), Context::user("u1"));
    hub.set_state("binary_sensor.front_door", "on", Map::new(), Context::new());
    let run = Context::new();
    hub.bus.fire(Event::new(EVENT_AUTOMATION_TRIGGERED, json!({"name": "x"}), run.clone()));
    tokio::time::sleep(Duration::from_millis(50)).await;
    hub.set_state("light.porch_light", "on", Map::new(), run.child());
    // Integration reporting without context right after an automation's service call.
    let call_ctx = run.child();
    hub.bus.fire(Event::new(EVENT_CALL_SERVICE, json!({"domain": "light", "service": "turn_on", "target": {"entity_id": ["light.kitchen_light"]}}), call_ctx));
    tokio::time::sleep(Duration::from_millis(50)).await;
    hub.set_state("light.kitchen_light", "on", Map::new(), Context::new());
    tokio::time::sleep(Duration::from_millis(100)).await;
    let cause = |id: &str| {
        let j = l.journal.lock();
        let e = j.dicts.entities.get(id).unwrap();
        j.evs.iter().rev().find(|x| x.e == e).map(|x| x.c)
    };
    assert_eq!(cause("light.hall_light"), Some(Cause::Manual));
    assert_eq!(cause("binary_sensor.front_door"), Some(Cause::Physical));
    assert_eq!(cause("light.porch_light"), Some(Cause::Automation));
    assert_eq!(cause("light.kitchen_light"), Some(Cause::Automation));

    // Publish learned entities; explain + pending summary + home data.
    l.tick_and_publish();
    let hs = hub.states.get("sensor.learned_house_state").expect("house state published");
    assert!(
        hs.attributes.contains_key("confidence")
            && hs.attributes.contains_key("explanation")
            && hs.attributes.contains_key("learned_from")
            && hs.attributes.contains_key("last_trained")
    );
    assert!(hub.states.get("binary_sensor.learned_hallway_occupied").is_some());
    let call = |svc: &'static str, data: Value| {
        let hub = hub.clone();
        async move {
            hub.call_service("learning", svc, crate::core::Target::default(), data.as_object().cloned().unwrap_or_default(), Context::new())
                .await
                .map(|r| r.response)
        }
    };
    let ex = call("explain_entity", json!({"entity_id": "sensor.learned_house_state"})).await.unwrap();
    assert!(ex["explanation"].as_str().is_some_and(|s| !s.is_empty()) && ex["factors"]["sleep_window"].is_string(), "{ex}");
    let ps = call("pending_summary", json!({})).await.unwrap();
    assert!(ps["text"].as_str().is_some());
    let hd = home_data_summary(&hub);
    assert!(hd["house_state"].is_array(), "{hd}");
    assert!(!hd.to_string().contains('<'));
    // Learned condition sugar.
    let cond = json!({"condition": "learned", "state": hs.state, "min_confidence": 0.1});
    crate::automation::model::validate_condition(&cond).unwrap();
    assert!(crate::automation::conditions::check(&hub, &cond, &Map::new()).unwrap());
    assert!(!crate::automation::conditions::check(&hub, &json!({"condition": "learned", "state": "nonsense"}), &Map::new()).unwrap());
    // Retrain via service (tiny journal) returns cost stats.
    let st = call("retrain", json!({})).await.unwrap();
    assert!(st["cpu_ms"].is_number() && st["memory_bytes"].is_number(), "{st}");
    // Accept / dismiss round trip on an injected suggestion.
    l.suggestions.lock().push(Suggestion {
        id: "p_test".into(),
        kind: "pattern".into(),
        title: "Hall light when the front door opens".into(),
        why: "test".into(),
        confidence: 0.8,
        automation: json!({"alias": "t", "triggers": [{"platform": "state", "entity_id": "binary_sensor.front_door", "to": "on"}], "actions": [{"service": "light.turn_on", "target": {"entity_id": ["light.hall_light"]}}]}),
        blueprint: None,
        state: "new".into(),
        snoozed_until: None,
        created: Utc::now(),
        updated: Utc::now(),
        trigger_entities: vec!["binary_sensor.front_door".into()],
        action_entities: vec!["light.hall_light".into()],
        expect: vec![("light.hall_light".into(), "on".into())],
        evidence: Value::Null,
        automation_id: None,
        runs: 0,
        overrides: 0,
        attention: None,
    });
    let gs = call("get_suggestions", json!({})).await.unwrap();
    assert!(gs["suggestions"].as_array().unwrap().iter().any(|s| s["id"] == "p_test"));
    let acc = call("accept_suggestion", json!({"id": "p_test"})).await.unwrap();
    assert_eq!(acc["automation_id"], "learned_p_test");
    assert!(engine.get("learned_p_test").is_some());
    // The user keeps undoing it → flagged for adjustment.
    hub.set_state("light.hall_light", "off", Map::new(), Context::user("u1"));
    for _ in 0..3 {
        let run = Context::new();
        hub.bus.fire(Event::new(EVENT_AUTOMATION_TRIGGERED, json!({}), run.clone()));
        tokio::time::sleep(Duration::from_millis(20)).await;
        hub.set_state("light.hall_light", "on", Map::new(), run.child());
        tokio::time::sleep(Duration::from_millis(20)).await;
        hub.set_state("light.hall_light", "off", Map::new(), Context::user("u1"));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    let s = l.suggestions().into_iter().find(|s| s.id == "p_test").unwrap();
    assert_eq!((s.runs, s.overrides), (3, 3));
    assert!(s.attention.is_some() && s.confidence < 0.8);
    assert!(l.pending_summary()["text"].as_str().unwrap().contains("Needs adjusting"));
    // learning.explain_automation alias works.
    let ea = call("explain_automation", json!({"automation_id": "automation.learned_p_test"})).await.unwrap();
    assert!(ea["summary"].as_str().unwrap().to_lowercase().contains("hall light"), "{ea}");

    // Privacy: excluding an entity purges its recorded events.
    let r = call("settings", json!({"add_exclude_entities": ["light.hall_light"]})).await.unwrap();
    assert!(r["purged_events"].as_u64().unwrap() >= 1, "{r}");
    {
        let j = l.journal.lock();
        let e = j.dicts.entities.get("light.hall_light").unwrap();
        assert!(!j.evs.iter().any(|x| x.e == e));
    }
    hub.set_state("light.hall_light", "on", Map::new(), Context::user("u1"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    {
        let j = l.journal.lock();
        let e = j.dicts.entities.get("light.hall_light").unwrap();
        assert!(!j.evs.iter().any(|x| x.e == e), "excluded entity recorded");
    }
    // Reset needs confirmation, then wipes everything learned.
    assert!(call("reset", json!({})).await.is_err());
    let r = call("reset", json!({"confirm": true})).await.unwrap();
    assert!(r["ok"].as_bool().unwrap());
    assert!(l.journal.lock().evs.is_empty() && l.suggestions().is_empty());
    assert!(hub.storage.scan::<Value>("learning/j/").unwrap().is_empty());
    assert_eq!(l.settings().exclude_entities, vec!["light.hall_light".to_owned()]);
}

#[test]
fn journal_persists_and_reloads() {
    let w = world();
    let enc = encode(&w.evs[..1000]);
    let dec = decode(&enc);
    assert_eq!(dec.len(), 1000);
    assert_eq!(dec[999].t, w.evs[999].t);
    assert!(enc.len() < 1000 * 18);
}

/// Sanity check on a dump of a real hub (`ALFRED_LEARN_DUMP=path cargo test -- --ignored live_hub_dump --nocapture`).
/// The dump holds `/api/states`, `/api/areas`, `/api/entities`, `/api/history`, `/api/logbook` (read-only GETs).
#[test]
#[ignore]
fn live_hub_dump() {
    let Ok(path) = std::env::var("ALFRED_LEARN_DUMP") else { return };
    let d: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut topo = Topology::default();
    for a in d["areas"].as_array().unwrap() {
        topo.areas.insert(a["id"].as_str().unwrap().into(), a["name"].as_str().unwrap().into());
    }
    let area_of: HashMap<String, String> =
        d["entities"].as_array().unwrap().iter().filter_map(|e| Some((e["entity_id"].as_str()?.to_owned(), e["area_id"].as_str()?.to_owned()))).collect();
    for s in d["states"].as_array().unwrap() {
        let id = s["entity_id"].as_str().unwrap();
        let a = &s["attributes"];
        let name = a["friendly_name"].as_str().unwrap_or(id);
        let area = area_of.get(id).map(String::as_str);
        let r = topo.add(id, name, area, a["device_class"].as_str(), a["unit_of_measurement"].as_str());
        if r == topology::Role::Other {
            topo.ents.remove(id);
        }
    }
    let mut autos: Vec<u32> = d["logbook"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["domain"] == "automation")
        .filter_map(|e| e["when"].as_str()?.parse::<DateTime<Utc>>().ok())
        .map(to_t)
        .collect();
    autos.sort_unstable();
    let mut all: Vec<(u32, String, String, f32)> = vec![];
    for (id, pts) in d["history"].as_object().unwrap() {
        let Some(info) = topo.info(id) else { continue };
        for p in pts.as_array().unwrap() {
            let st = State {
                entity_id: id.clone(),
                state: p["state"].as_str().unwrap_or("").into(),
                attributes: p["attributes"].as_object().cloned().unwrap_or_default(),
                last_changed: p["last_changed"].as_str().unwrap().parse().unwrap(),
                last_updated: p["last_changed"].as_str().unwrap().parse().unwrap(),
                context: Context::default(),
            };
            all.push((to_t(st.last_changed), id.clone(), st.state.clone(), value_of(info.role, &st)));
        }
    }
    all.sort_by_key(|a| a.0);
    let mut j = Journal::new(MAX_EVENTS);
    let mut last: HashMap<String, (u32, u16, f32)> = HashMap::new();
    for (t, id, state, v) in all {
        let role = topo.info(&id).unwrap().role;
        if role.is_numeric() && !keep_numeric(last.get(&id), t, v, role) {
            continue;
        }
        if !role.is_numeric() && last.get(&id).is_some_and(|l| j.dicts.state_name(l.1) == state) {
            continue;
        }
        let e = j.dicts.entities.intern(&id).unwrap();
        let s = if role.is_numeric() { S_NUM } else { j.dicts.state_code(&state) };
        let i = autos.partition_point(|a| *a + 3 < t);
        let c = if role.is_actuator() && autos.get(i).is_some_and(|a| *a <= t) { Cause::Automation } else { Cause::Unknown };
        last.insert(id, (t, s, v));
        j.push(Ev { t, e, s, v, c });
    }
    let evs: Vec<Ev> = j.evs.iter().copied().collect();
    let now = evs.last().map(|e| e.t).unwrap_or(0);
    let cpu0 = thread_cpu_ms();
    let trained = train(&topo, &j.dicts, chunks(&evs), now);
    let fb = Feedback::default();
    let cfg = MineCfg { feedback: &fb, existing: &[], min_support: 6, min_days: 5, min_lift: 3.0 };
    let mut c = suggest::mine(&topo, &j.dicts, chunks(&evs), now, &cfg);
    c.extend(suggest::templates(&topo, &trained, &cfg, &c));
    println!("live dump: {} entities with roles, {} events, {} days, batch cpu {} ms", topo.ents.len(), evs.len(), trained.days, thread_cpu_ms() - cpu0);
    println!("day types: {}", trained.day_type_explanation);
    for r in &trained.routines {
        println!("routine: {}", super::train::describe_routine(r, &trained));
    }
    println!("hold times: {:?}", trained.hold_s);
    let mut live = Live::default();
    for ev in &evs {
        live.ingest(ev, j.dicts.entities.name(ev.e), &topo, &trained);
    }
    live.tick(now, &topo, &trained);
    for a in device_anomalies(&trained, &topo, &live, now) {
        println!("anomaly: {}", a.explanation);
    }
    for s in &c {
        println!("suggestion [{}] {} ({:.2}): {}", s.kind, s.title, s.confidence, s.why);
    }
}

/// A retrain future dropped mid-run must not leave the batch lock held.
// Holding the journal across the await is the point: it parks the blocking part.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn dropped_retrain_releases_batch_lock() {
    let (hub, _d) = test_hub();
    let engine = Engine::new(hub.clone());
    engine.start().await.unwrap();
    let l = Learning::start(hub.clone(), engine.clone()).await;
    // Hold the journal so the blocking part stalls: on an empty hub it would
    // otherwise finish before the timeout fires on a slow machine.
    let journal = l.journal.lock();
    // the retrain takes the batch lock and parks on the blocking part; the timeout drops it
    let r = tokio::time::timeout(Duration::from_millis(200), l.retrain()).await;
    assert!(r.is_err(), "retrain finished while the journal was held");
    drop(journal);
    let st = tokio::time::timeout(Duration::from_secs(30), l.retrain()).await.expect("second retrain waited on a stuck lock").unwrap();
    assert!(st["cpu_ms"].is_number(), "{st}");
    assert!(l.batch_lock.try_lock().is_ok());
}

/// `nightly_at` is validated on save and kept parsed.
#[tokio::test]
async fn nightly_at_validated_and_parsed() {
    let (hub, _d) = test_hub();
    let engine = Engine::new(hub.clone());
    engine.start().await.unwrap();
    let l = Learning::start(hub.clone(), engine.clone()).await;
    let set = |v: &str| l.update_settings(json!({ "nightly_at": v }).as_object().unwrap());
    assert!(set("25:99").is_err());
    assert!(set("soon").is_err());
    assert_eq!(l.settings().nightly_at, "03:30");
    set("04:15").unwrap();
    assert_eq!(*l.nightly_at.read(), chrono::NaiveTime::from_hms_opt(4, 15, 0).unwrap());
    assert!(Settings { nightly_at: "4pm".into(), ..Default::default() }.nightly_time().is_err());
}
