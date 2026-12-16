//! Event-pipeline timing: 10k state changes through 20 automations.
//! `cargo test -p alfred --release bench_state_changes -- --ignored --nocapture`

use super::{Automation, Engine};
use crate::core::Context;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const AUTOS: usize = 20;
const CHANGES: usize = 10_000;
const CHUNK: usize = 1_000;

#[tokio::test]
#[ignore = "timing run, not a check"]
async fn bench_state_changes() {
    let (h, _d) = crate::testkit::hub();
    let eng = Engine::new(h.clone());
    eng.start().await.unwrap();
    for i in 0..AUTOS {
        let mut triggers = vec![
            json!({"trigger": "state", "entity_id": format!("sensor.s{i}"), "to": "never"}),
            json!({"trigger": "numeric_state", "entity_id": format!("sensor.n{i}"), "above": 1e12}),
            json!({"trigger": "state", "entity_id": "sensor.done"}),
        ];
        if i % 4 == 0 {
            triggers.push(json!({"trigger": "template", "value_template": format!("{{{{ states('sensor.t{i}') == 'never' }}}}")}));
        }
        let a: Automation = serde_json::from_value(json!({"alias": format!("bench {i}"), "triggers": triggers, "actions": [{"event": "bench_done"}]})).unwrap();
        eng.save(a).unwrap();
    }
    let done = Arc::new(AtomicUsize::new(0));
    let mut rx = h.bus.subscribe();
    let d2 = done.clone();
    tokio::spawn(async move {
        while let Some(ev) = crate::core::bus::recv(&mut rx).await {
            if ev.event_type == "bench_done" {
                d2.fetch_add(1, Ordering::Relaxed);
            }
        }
    });
    let attrs = json!({"unit_of_measurement": "W", "friendly_name": "Bench sensor", "device_class": "power", "state_class": "measurement"})
        .as_object()
        .cloned()
        .unwrap();
    let start = Instant::now();
    let mut set_time = Duration::ZERO;
    for chunk in 0..CHANGES / CHUNK {
        let t = Instant::now();
        for k in chunk * CHUNK..(chunk + 1) * CHUNK {
            let i = k / 4 % AUTOS;
            let eid = match k % 4 {
                0 => format!("sensor.s{i}"),
                1 => format!("sensor.n{i}"),
                2 => format!("sensor.t{i}"),
                _ => format!("sensor.other{}", k % 50),
            };
            h.set_state(&eid, &k.to_string(), attrs.clone(), Context::new());
        }
        set_time += t.elapsed();
        h.set_state("sensor.done", &chunk.to_string(), Default::default(), Context::new());
        let want = (chunk + 1) * AUTOS;
        let t0 = Instant::now();
        while done.load(Ordering::Relaxed) < want {
            assert!(t0.elapsed() < Duration::from_secs(120), "listeners stalled at {}", done.load(Ordering::Relaxed));
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
    let total = start.elapsed();
    println!("bench: {CHANGES} state changes, {AUTOS} automations: total {total:?}, set() {set_time:?}, per change {:?}", total / CHANGES as u32);
}
