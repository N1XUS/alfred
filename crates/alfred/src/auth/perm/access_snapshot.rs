//! #6: moving the legacy access tables into the registrations must never loosen a
//! service. `access_snapshot.json` holds the effective level of every service of a
//! fully set-up test hub as computed by the table-based code (before #6 finished);
//! the live level must be the same or stricter. Regenerate (only when a level is
//! raised on purpose) with `ALFRED_WRITE_ACCESS_SNAPSHOT=1 cargo test -p alfred access_snapshot`.

use super::service_access;
use crate::core::{Access, Hub};
use crate::integrations::{Integration, SetupCtx};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

const SNAPSHOT: &str = include_str!("access_snapshot.json");

/// Services without a handler that the tables named (routed to the entities they
/// target, or nothing): their level must not drop either.
const PROBES: &[(&str, &str)] = &[
    ("automation", "turn_on"),
    ("automation", "turn_off"),
    ("automation", "toggle"),
    ("automation", "reload"),
    ("script", "reload"),
    ("scene", "reload"),
    ("timer", "reload"),
    ("schedule", "reload"),
    ("input_boolean", "reload"),
    ("homeassistant", "turn_on"),
    ("homeassistant", "turn_off"),
    ("homeassistant", "toggle"),
    ("homeassistant", "update_entity"),
    ("homeassistant", "restart"),
    ("homeassistant", "stop"),
    ("homeassistant", "reload_all"),
    ("homeassistant", "reload_core_config"),
    ("homeassistant", "reload_config_entry"),
    ("homeassistant", "check_config"),
    ("rest", "post"),
    ("rest_command", "x"),
    ("shell_command", "x"),
    ("command_line", "x"),
    ("python_script", "x"),
    ("mqtt", "dump"),
    ("ai", "x"),
    ("zwave_js", "x"),
    ("matter", "x"),
    ("system", "x"),
    ("light", "turn_on"),
    ("lock", "unlock"),
    ("cover", "open_cover"),
    ("valve", "open_valve"),
    ("alarm_control_panel", "alarm_disarm"),
];

fn ctx(hub: &Arc<Hub>, domain: &str, opts: Value) -> SetupCtx {
    SetupCtx::new(hub.clone(), crate::testkit::entry(domain, domain, opts))
}

async fn setup(hub: &Arc<Hub>, i: &dyn Integration, opts: Value, keep: &mut Vec<SetupCtx>) {
    let mut c = ctx(hub, i.domain(), opts);
    let r = tokio::time::timeout(std::time::Duration::from_secs(5), i.setup(&mut c)).await;
    assert!(matches!(r, Ok(Ok(()))), "{} setup: {:?}", i.domain(), r.map(|r| r.map_err(|e| format!("{e:#}"))));
    keep.push(c);
}

/// Every subsystem and integration that registers services in tests, offline
/// (network options point at closed loopback ports; no discovery).
async fn full_hub() -> (Arc<Hub>, Vec<SetupCtx>, tempfile::TempDir) {
    let (hub, d) = crate::testkit::hub();
    crate::house::seed_demo(&hub);
    let integrations = crate::integrations::IntegrationManager::new(hub.clone());
    integrations.register_scan_services();
    let _sched = crate::core::climate_schedule::ClimateScheduler::start(hub.clone()).await;
    crate::house::register_services(&hub);
    crate::onboarding::register_services(&hub);
    crate::moves::register_services(&hub);
    let engine = crate::automation::Engine::new(hub.clone());
    engine.start().await.unwrap();
    let _learning = crate::learning::Learning::start(hub.clone(), engine.clone()).await;
    let _brief = crate::brief::Brief::start(hub.clone(), engine.clone());
    let _charge = crate::smart_charge::SmartCharge::start(hub.clone());
    let _mow = crate::smart_mow::SmartMow::start(hub.clone());
    crate::savings::Savings::start(hub.clone(), engine.clone());
    let ai = crate::ai::Assistant::new(hub.clone(), engine.clone());
    crate::voice::Voice::init(&hub, ai, 0, &Default::default());
    let auth = Arc::new(crate::auth::Auth::new(hub.storage.clone()));
    crate::all_clear::AllClear::start(hub.clone(), auth.clone());
    crate::mobile::Mobile::init(&hub, integrations.clone(), auth);
    crate::integrations::helpers_ext::register_forwarding_service(&hub, "utility_meter", "reset", "Reset", "", json!({}));

    // Integrations whose services do not need a running device.
    crate::integrations::wake_on_lan::register_service(&hub);
    crate::integrations::rainbird::register_services(&hub);
    crate::integrations::prices::register_services(&hub, "energy");
    crate::integrations::prices::register_services(&hub, "nordpool");
    crate::integrations::spotify::register_services(&hub);
    crate::integrations::matter::register_services(&hub);
    crate::integrations::samsungtv::register_services(&hub);
    crate::integrations::webostv::register_services(&hub);
    crate::integrations::zwave_js::register_services(&hub);
    let mut keep = vec![];
    // Closed loopback port: setups register their services without a peer.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    setup(&hub, &crate::integrations::rest::RestCommand, json!({}), &mut keep).await;
    setup(&hub, &crate::integrations::zone::Zone, json!({}), &mut keep).await;
    setup(&hub, &crate::integrations::notify::Notify, json!({}), &mut keep).await;
    setup(&hub, &crate::integrations::mqtt::Mqtt, json!({ "host": "127.0.0.1", "port": closed, "discovery": false }), &mut keep).await;
    setup(&hub, &crate::integrations::zigbee2mqtt::Zigbee2Mqtt, json!({}), &mut keep).await;
    setup(&hub, &crate::integrations::tuya::Tuya, json!({ "discovery": false }), &mut keep).await;
    setup(&hub, &crate::integrations::heating::Heating, json!({}), &mut keep).await;
    setup(&hub, &crate::integrations::wifi_sensing::WifiSensing, json!({}), &mut keep).await;
    (hub, keep, d)
}

fn level(a: Access) -> &'static str {
    match a {
        Access::Control => "control",
        Access::Home => "home",
        Access::Configure => "configure",
        Access::Admin => "admin",
        Access::Sensitive => "sensitive",
    }
}

fn parse(s: &str) -> Access {
    serde_json::from_value(json!(s)).unwrap()
}

/// Levels raised or lowered on purpose since the snapshot, with the reason
/// (`docs/security.md`): lowered ones are the only exception to "never looser".
const LOWERED: &[(&str, &str)] = &[];

#[tokio::test(flavor = "multi_thread")]
async fn service_access_never_loosens() {
    let (hub, _keep, _d) = full_hub().await;
    let mut now: BTreeMap<String, &str> = BTreeMap::new();
    for s in hub.services.describe(&[]) {
        now.insert(format!("{}.{}", s.domain, s.service), level(service_access(&hub, &s.domain, &s.service)));
    }
    for (d, s) in PROBES {
        now.insert(format!("{d}.{s}"), level(service_access(&hub, d, s)));
    }
    if std::env::var("ALFRED_WRITE_ACCESS_SNAPSHOT").is_ok_and(|v| v == "1") {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/auth/perm/access_snapshot.json");
        std::fs::write(path, serde_json::to_string_pretty(&now).unwrap() + "\n").unwrap();
        return;
    }
    let old: BTreeMap<String, String> = serde_json::from_str(SNAPSHOT).unwrap();
    assert!(old.len() > 150, "snapshot too small: {}", old.len());
    let mut problems = vec![];
    for (svc, was) in &old {
        let lowered = LOWERED.iter().any(|(s, _)| s == svc);
        match now.get(svc) {
            None => problems.push(format!("{svc}: no longer registered in the test hub (was {was})")),
            Some(is) if parse(is) < parse(was) && !lowered => problems.push(format!("{svc}: {was} -> {is}")),
            Some(is) if lowered && parse(is) >= parse(was) => problems.push(format!("{svc}: listed in LOWERED but still {is}")),
            _ => {}
        }
    }
    assert!(problems.is_empty(), "access loosened:\n{}", problems.join("\n"));
}
