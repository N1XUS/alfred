//! SDK v2 end-to-end: a Python plugin (real SDK) with config entries, a setup
//! flow, entity v2 fields, batched states and diagnostics.

use super::*;
use crate::core::storage::Storage;
use crate::flows::{FlowManager, FlowResult, StepInput};

fn has_python() -> bool {
    std::process::Command::new("python3").arg("--version").output().is_ok_and(|o| o.status.success())
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

const MANIFEST: &str = r#"
id = "acme"
name = "Acme"
version = "2.0.0"
command = ["python3", "main.py"]
api = "2"
min_hub = "0.1"
domain = "acme_dev"
multi_entry = true
config_flow = true
iot_class = "local_polling"
[config_schema]
type = "object"
required = ["host"]
[config_schema.properties.host]
type = "string"
[config_schema.properties.token]
type = "string"
format = "password"
[config_schema.properties.interval]
type = "integer"
default = 30
"#;

const MAIN: &str = r#"
from alfred_plugin import Plugin, Flow
p = Plugin()
sensors = {}

@p.on_setup_entry
async def setup(entry):
    host = entry.options["host"]
    if host == "fail":
        raise RuntimeError("cannot reach fail")
    dev = {"id": host, "name": "Acme " + host, "manufacturer": "Acme", "connections": [["mac", "AA:BB:" + host]],
           "suggested_area": "Garage", "configuration_url": "http://" + host, "serial_number": "SN-" + host}
    sensors[entry.entry_id] = await entry.entity("sensor", "temp", "Temperature", device=dev, has_entity_name=True,
                                                 device_class="temperature", unit_of_measurement="°C",
                                                 state_class="measurement", state=str(entry.options["interval"]))
    await entry.entity("sensor", "rssi", "Signal", device=dev, has_entity_name=True, entity_category="diagnostic",
                       disabled_by_default=True)

@p.service("acme", "bump", register=True)
async def bump(call):
    items = [(e, call.data.get("value", "1")) for e in sensors.values()]
    items.append(("sensor.not_mine", "9"))
    return await p.set_states(items)

@p.on_diagnostics
async def diag(entry):
    tok = entry.options.get("token", "") if entry else ""
    return {"token": tok, "note": "talks with " + tok, "entries": len(p.entries)}

@p.flow_step("user")
async def user(flow, data):
    schema = {"type": "object", "required": ["host"], "properties": {"host": {"type": "string", "default": flow.discovery.get("host", "")}}}
    if data is None:
        return Flow.form("user", schema)
    if data.get("host") == "bad":
        return Flow.form("user", schema, errors={"host": "unreachable"})
    if flow.configured("host", data["host"]):
        return Flow.abort("already_configured")
    flow.context["host"] = data["host"]
    return Flow.menu("pick", ["now", "wait"])

@p.flow_step("now")
async def now(flow, data):
    return Flow.create_entry("Acme " + flow.context["host"], {"host": flow.context["host"], "token": "tok-" + flow.context["host"]})

@p.flow_step("wait")
async def wait(flow, data):
    n = flow.context.get("n", 0) + 1
    flow.context["n"] = n
    if n < 3:
        return Flow.progress("wait", "pairing")
    return Flow.create_entry("Acme " + flow.context["host"], {"host": flow.context["host"]})

p.run()
"#;

async fn until<F: Fn() -> bool>(what: &str, f: F, logs: impl Fn() -> String) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}: {}", logs());
}

fn install(dir: &Path, id: &str, manifest: &str, main: &str) {
    let pdir = dir.join("plugins").join(id);
    std::fs::create_dir_all(&pdir).unwrap();
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/python/alfred_plugin.py");
    std::fs::copy(sdk, pdir.join("alfred_plugin.py")).unwrap();
    std::fs::write(pdir.join("plugin.toml"), manifest).unwrap();
    std::fs::write(pdir.join("main.py"), main).unwrap();
}

#[tokio::test]
async fn v2_plugin_entries_flows_entities_diagnostics() {
    if !has_python() {
        return;
    }
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    install(d.path(), "acme", MANIFEST, MAIN);
    // v1-era single-instance options: migrated to the first entry.
    hub.storage.set("plugin_options/acme", &json!({"host": "h1", "token": "s3cr3t-tok"})).unwrap();
    let mgr = PluginManager::new(hub.clone());
    mgr.start().await;
    let logs = || format!("{:?}", mgr.logs("acme"));

    let entries = mgr.entries_of("acme_dev");
    assert_eq!(entries.len(), 1, "options migrated to one entry");
    assert_eq!((entries[0].title.as_str(), entries[0].options["host"].as_str()), ("Acme", Some("h1")));
    assert!(hub.storage.get::<Value>("plugin_options/acme").unwrap().is_none(), "old options key removed");
    let e1 = entries[0].entry_id.clone();
    until("entry h1 loaded", || mgr.entry_status(&mgr.entry(&e1).unwrap()).state == "loaded", logs).await;

    // Entity v2 fields → attributes; has_entity_name → "<device> <name>"; device v2.
    let t = hub.states.get("sensor.acme_h1_temperature").unwrap_or_else(|| panic!("{:?}", hub.states.all().iter().map(|s| s.entity_id.clone()).collect::<Vec<_>>()));
    assert_eq!(t.state, "30", "schema default applied to entry options");
    assert_eq!((t.attributes["device_class"].as_str(), t.attributes["unit_of_measurement"].as_str(), t.attributes["state_class"].as_str()), (Some("temperature"), Some("°C"), Some("measurement")));
    assert_eq!(t.attributes["friendly_name"], "Acme h1 Temperature");
    let rssi = hub.registry.entity("sensor.acme_h1_signal").unwrap();
    assert!(rssi.disabled, "disabled_by_default");
    let dev = hub.registry.device("acme_h1").unwrap();
    assert!(dev.identifiers.contains(&"mac:aa:bb:h1".to_owned()), "{:?}", dev.identifiers);
    assert_eq!((dev.configuration_url.as_deref(), dev.serial_number.as_deref()), (Some("http://h1"), Some("SN-h1")));
    assert_eq!(hub.registry.area(dev.area_id.as_deref().unwrap()).unwrap().name, "Garage");
    assert_eq!(mgr.entry_entities(&e1).len(), 2);

    // Setup flow from the plugin: form → field error → menu → create.
    let fm = FlowManager::new(crate::integrations::IntegrationManager::new(hub.clone()), mgr.clone());
    let input = |v: Value| StepInput { input: Some(obj(v)), next_step_id: None };
    let v = fm.start("acme_dev", "discovery", obj(json!({"host": "h2"}))).await.unwrap();
    let FlowResult::Form { schema, .. } = &v.result else { panic!("{v:?}") };
    assert_eq!(schema["properties"]["host"]["default"], "h2");
    let bad = fm.step(&v.flow_id, input(json!({"host": "bad"}))).await.unwrap();
    assert!(matches!(&bad.result, FlowResult::Form { errors, .. } if errors["host"] == "unreachable"), "{bad:?}");
    let dup = fm.step(&v.flow_id, input(json!({"host": "h1"}))).await.unwrap();
    assert!(matches!(&dup.result, FlowResult::Abort { reason, .. } if reason == "already_configured"), "{dup:?}");

    let v = fm.start("acme", "user", Map::new()).await.unwrap(); // plugin id works as handler too
    let menu = fm.step(&v.flow_id, input(json!({"host": "h2"}))).await.unwrap();
    assert!(matches!(&menu.result, FlowResult::Menu { options, .. } if options.len() == 2), "{menu:?}");
    assert!(fm.step(&v.flow_id, StepInput { input: None, next_step_id: Some("nope".into()) }).await.is_err());
    let done = fm.step(&v.flow_id, StepInput { input: None, next_step_id: Some("now".into()) }).await.unwrap();
    let st = done.entry.clone().unwrap_or_else(|| panic!("{done:?}"));
    assert_eq!((st.state, st.entry.domain.as_str(), st.entry.title.as_str()), ("loaded", "acme_dev", "Acme h2"));
    let e2 = st.entry.entry_id.clone();
    assert!(hub.states.get("sensor.acme_h2_temperature").is_some());

    // Progress step: re-run by the hub until it creates the entry.
    let v = fm.start("acme_dev", "user", Map::new()).await.unwrap();
    fm.step(&v.flow_id, input(json!({"host": "h3"}))).await.unwrap();
    let p = fm.step(&v.flow_id, StepInput { input: None, next_step_id: Some("wait".into()) }).await.unwrap();
    assert!(matches!(&p.result, FlowResult::Progress { progress_action, .. } if progress_action == "pairing"), "{p:?}");
    let mut last = p;
    for _ in 0..100 {
        last = fm.get(&v.flow_id).await.unwrap();
        if last.result.is_done() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(matches!(&last.result, FlowResult::CreateEntry { title, .. } if title == "Acme h3"), "{last:?}");
    assert_eq!(mgr.entries_of("acme_dev").len(), 3);

    // Batched states: own entities updated, a foreign one refused.
    let r = hub.call_service("acme", "bump", Target::default(), obj(json!({"value": "42"})), Context::new()).await.unwrap();
    assert_eq!(r.response["count"], 3, "{:?}", r.response);
    assert_eq!(r.response["errors"][0]["entity_id"], "sensor.not_mine");
    assert!(hub.states.is_state("sensor.acme_h1_temperature", "42") && hub.states.is_state("sensor.acme_h2_temperature", "42"));

    // Diagnostics: the plugin leaks its token; the hub redacts it anywhere.
    let diag = mgr.diagnostics("acme", Some(&e1)).await.unwrap();
    let text = diag.to_string();
    assert!(!text.contains("s3cr3t-tok"), "{text}");
    assert_eq!(diag["data"]["token"], crate::api::REDACTED);
    assert_eq!(diag["data"]["note"], format!("talks with {}", crate::api::REDACTED));
    assert_eq!(diag["entries"].as_array().unwrap().len(), 1);
    assert_eq!(diag["plugin"]["api"], 2);
    assert!(mgr.diagnostics("acme", Some("nope")).await.is_err());

    // Disable → unloaded, entities unavailable; delete → entities gone.
    let st = mgr.update_entry(&e2, None, None, Some(false)).await.unwrap();
    assert_eq!(st.state, "disabled");
    assert!(hub.states.is_state("sensor.acme_h2_temperature", STATE_UNAVAILABLE));
    // Secrets left out of an update keep their stored value.
    mgr.update_entry(&e2, Some("Renamed".into()), Some(obj(json!({"host": "h2", "token": crate::api::REDACTED}))), Some(true)).await.unwrap();
    let e = mgr.entry(&e2).unwrap();
    assert_eq!((e.title.as_str(), e.options["token"].as_str()), ("Renamed", Some("tok-h2")));
    until("h2 back", || hub.states.get("sensor.acme_h2_temperature").is_some_and(|s| s.state != STATE_UNAVAILABLE), logs).await;
    mgr.delete_entry(&e2).await.unwrap();
    assert!(hub.states.get("sensor.acme_h2_temperature").is_none());
    assert!(hub.registry.entity("sensor.acme_h2_temperature").is_none());

    // A failing entry reports its error and is scheduled for a retry.
    let st = mgr.create_entry("acme", "Broken", obj(json!({"host": "fail"}))).await.unwrap();
    assert_eq!(st.state, "failed");
    assert!(st.error.unwrap().contains("cannot reach fail"));

    // Multi-entry plugins have no single options form.
    assert!(mgr.set_options("acme", Map::new()).await.is_err());
    mgr.stop("acme").await.unwrap();
    assert!(hub.states.is_state("sensor.acme_h1_temperature", STATE_UNAVAILABLE));
    assert_eq!(mgr.entry_status(&mgr.entry(&e1).unwrap()).state, "not_loaded");
}

#[tokio::test]
async fn incompatible_plugins_are_listed_not_started() {
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    install(d.path(), "future", "id = \"future\"\nname = \"Future\"\ncommand = [\"python3\", \"main.py\"]\napi = \"9\"\n", "raise SystemExit(1)\n");
    install(d.path(), "newer", "id = \"newer\"\nname = \"Newer\"\ncommand = [\"python3\", \"main.py\"]\napi = \"2\"\nmin_hub = \"99.0\"\n", "raise SystemExit(1)\n");
    let mgr = PluginManager::new(hub.clone());
    mgr.start().await;
    for (id, needle) in [("future", "plugin API 9"), ("newer", "needs Alfred 99.0")] {
        let info = mgr.info(id).unwrap();
        assert_eq!(info.status, Status::Incompatible, "{id}");
        assert!(info.last_error.as_deref().unwrap_or_default().contains(needle), "{id}: {:?}", info.last_error);
        assert!(info.pid.is_none());
    }
    mgr.start_plugin("future");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(mgr.info("future").unwrap().status, Status::Incompatible, "never started");
    mgr.set_enabled("future", false).await.unwrap();
    assert_eq!(mgr.info("future").unwrap().status, Status::Incompatible, "reason kept");

    // Installing an incompatible plugin is refused before anything is replaced.
    let src = d.path().join("src_future");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("plugin.toml"), "id = \"later\"\nname = \"Later\"\ncommand = [\"x\"]\napi = \"3\"\n").unwrap();
    let e = mgr.install(src.to_str().unwrap()).await.unwrap_err().to_string();
    assert!(e.contains("plugin API 3"), "{e}");
    assert!(mgr.info("later").is_none());
    assert!(!d.path().join("plugins/later").exists());
}

#[test]
fn diagnostics_redaction_masks_keys_and_known_values() {
    let mut v = json!({"password": "pw", "nested": {"api_key": "k", "list": ["has SECRETVAL inside"]}, "host": "h"});
    entries::redact_diagnostics(&mut v, None, &["SECRETVAL".to_owned()]);
    assert_eq!(v["password"], crate::api::REDACTED);
    assert_eq!(v["nested"]["api_key"], crate::api::REDACTED);
    assert_eq!(v["nested"]["list"][0], format!("has {} inside", crate::api::REDACTED));
    assert_eq!(v["host"], "h");
}
