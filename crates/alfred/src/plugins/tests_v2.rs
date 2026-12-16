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
    // ...and an entity it registered back then: keeps its id after the migration.
    hub.registry.get_or_create_entity("acme", Some("temp"), "sensor.legacy_temp", None, None);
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
    assert_eq!(hub.registry.entity("sensor.legacy_temp").unwrap().unique_id.as_deref(), Some(format!("{e1}:temp").as_str()), "legacy entity adopted");
    let t = hub.states.get("sensor.legacy_temp").unwrap_or_else(|| panic!("{:?}", hub.states.all().iter().map(|s| s.entity_id.clone()).collect::<Vec<_>>()));
    assert_eq!(t.state, "30", "schema default applied to entry options");
    assert_eq!(
        (t.attributes["device_class"].as_str(), t.attributes["unit_of_measurement"].as_str(), t.attributes["state_class"].as_str()),
        (Some("temperature"), Some("°C"), Some("measurement"))
    );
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
    let input = |v: Value| StepInput { input: Some(obj(v)), next_step_id: None, back: false };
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
    assert!(fm.step(&v.flow_id, StepInput { input: None, next_step_id: Some("nope".into()), back: false }).await.is_err());
    let done = fm.step(&v.flow_id, StepInput { input: None, next_step_id: Some("now".into()), back: false }).await.unwrap();
    let st = done.entry.clone().unwrap_or_else(|| panic!("{done:?}"));
    assert_eq!((st.state, st.entry.domain.as_str(), st.entry.title.as_str()), ("loaded", "acme_dev", "Acme h2"));
    let e2 = st.entry.entry_id.clone();
    assert!(hub.states.get("sensor.acme_h2_temperature").is_some());

    // Progress step: re-run by the hub until it creates the entry.
    let v = fm.start("acme_dev", "user", Map::new()).await.unwrap();
    fm.step(&v.flow_id, input(json!({"host": "h3"}))).await.unwrap();
    let p = fm.step(&v.flow_id, StepInput { input: None, next_step_id: Some("wait".into()), back: false }).await.unwrap();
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
    assert!(hub.states.is_state("sensor.legacy_temp", "42") && hub.states.is_state("sensor.acme_h2_temperature", "42"));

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
    assert!(hub.states.is_state("sensor.legacy_temp", STATE_UNAVAILABLE));
    assert_eq!(mgr.entry_status(&mgr.entry(&e1).unwrap()).state, "not_loaded");
}

/// The shipped openweather example (SDK v2) against a local Open-Meteo fake:
/// v1 options migrate to an entry, entities keep their ids, the flow adds a
/// second location, diagnostics work.
#[tokio::test]
async fn openweather_example_runs_on_sdk_v2() {
    if !has_python() {
        return;
    }
    let fake = axum::Router::new().route(
        "/v1/forecast",
        axum::routing::get(|| async {
            axum::Json(json!({
                "current": {"temperature_2m": 21.5, "relative_humidity_2m": 40, "weather_code": 2, "wind_speed_10m": 3.0, "wind_direction_10m": 90, "pressure_msl": 1013.0, "is_day": 1},
                "daily": {"time": ["2026-12-10"], "weather_code": [3], "temperature_2m_max": [22.0], "temperature_2m_min": [10.0], "precipitation_sum": [0.0]}
            }))
        }),
    );
    let addr = crate::testkit::serve(fake).await;
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/examples/openweather");
    let manifest = std::fs::read_to_string(example.join("plugin.toml")).unwrap().replace("[env]\n", &format!("[env]\nOPEN_METEO_URL = \"http://{addr}\"\n"));
    install(d.path(), "openweather", &manifest, &std::fs::read_to_string(example.join("main.py")).unwrap());
    hub.storage.set("plugin_options/openweather", &json!({"latitude": 52.5, "longitude": 13.4})).unwrap();
    let legacy = hub.registry.get_or_create_entity("openweather", Some("temperature"), "sensor.outdoor_temperature", None, None).entity_id;
    let mgr = PluginManager::new(hub.clone());
    mgr.start().await;
    let logs = || format!("{:?}", mgr.logs("openweather"));
    assert_eq!(mgr.info("openweather").unwrap().api, 2);

    until("migrated location updated", || hub.states.is_state(&legacy, "21.5"), logs).await;
    let t = hub.states.get(&legacy).unwrap();
    assert_eq!((t.attributes["device_class"].as_str(), t.attributes["unit_of_measurement"].as_str()), (Some("temperature"), Some("°C")));
    let weather = hub.states.domain("weather");
    assert_eq!(weather.len(), 1);
    assert_eq!(weather[0].state, "partlycloudy");

    let fm = FlowManager::new(crate::integrations::IntegrationManager::new(hub.clone()), mgr.clone());
    let input = |v: Value| StepInput { input: Some(obj(v)), next_step_id: None, back: false };
    let v = fm.start("openweather", "user", Map::new()).await.unwrap();
    assert!(matches!(&v.result, FlowResult::Form { last_step: Some(true), .. }), "{v:?}");
    let bad = fm.step(&v.flow_id, input(json!({"name": "Cabin", "latitude": 123, "longitude": 10}))).await.unwrap();
    assert!(matches!(&bad.result, FlowResult::Form { errors, .. } if errors.contains_key("latitude")), "{bad:?}");
    let dup = fm.step(&v.flow_id, input(json!({"name": "Again", "latitude": 52.5, "longitude": 13.4}))).await.unwrap();
    assert!(matches!(&dup.result, FlowResult::Abort { reason, .. } if reason == "already_configured"), "{dup:?}");
    let v = fm.start("openweather", "user", Map::new()).await.unwrap();
    let done = fm.step(&v.flow_id, input(json!({"name": "Cabin", "latitude": 61.1, "longitude": 10.4}))).await.unwrap();
    let st = done.entry.clone().unwrap_or_else(|| panic!("{done:?}"));
    assert_eq!((st.state, st.entry.title.as_str()), ("loaded", "Cabin"));
    until("cabin updated", || hub.states.is_state("sensor.cabin_temperature", "21.5"), logs).await;
    assert_eq!(hub.states.get("sensor.cabin_temperature").unwrap().attributes["friendly_name"], "Cabin Temperature");

    let diag = mgr.diagnostics("openweather", Some(&st.entry.entry_id)).await.unwrap();
    assert_eq!(diag["data"]["entries"][0]["last_condition"], "partlycloudy", "{diag}");
    mgr.stop("openweather").await.unwrap();
}

#[tokio::test]
async fn incompatible_plugins_are_listed_not_started() {
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    install(d.path(), "future", "id = \"future\"\nname = \"Future\"\ncommand = [\"python3\", \"main.py\"]\napi = \"9\"\n", "raise SystemExit(1)\n");
    install(
        d.path(),
        "newer",
        "id = \"newer\"\nname = \"Newer\"\ncommand = [\"python3\", \"main.py\"]\napi = \"2\"\nmin_hub = \"99.0\"\n",
        "raise SystemExit(1)\n",
    );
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

/// Mock OAuth2 provider on 127.0.0.1: token endpoint (code `good` with a PKCE
/// verifier; refresh token `r1` rotates; `dead` is revoked) and `/me`, which
/// only answers the newest access token.
#[derive(Default)]
struct Provider {
    forms: parking_lot::Mutex<Vec<std::collections::HashMap<String, String>>>,
    n: parking_lot::Mutex<u32>,
    current: parking_lot::Mutex<String>,
}

async fn provider() -> (Arc<Provider>, String) {
    use axum::extract::State as S;
    use axum::response::IntoResponse;
    async fn token(S(p): S<Arc<Provider>>, axum::Form(f): axum::Form<std::collections::HashMap<String, String>>) -> axum::response::Response {
        p.forms.lock().push(f.clone());
        if f.get("client_id").map(String::as_str) != Some("cid") || f.get("client_secret").map(String::as_str) != Some("csecret") {
            return (axum::http::StatusCode::UNAUTHORIZED, axum::Json(json!({"error": "invalid_client"}))).into_response();
        }
        let ok = match (f.get("grant_type").map(String::as_str), f.get("code").map(String::as_str), f.get("refresh_token").map(String::as_str)) {
            (Some("authorization_code"), Some("good"), _) => f.get("code_verifier").is_some_and(|v| v.len() == 64),
            (Some("refresh_token"), _, Some("r1")) => true,
            (Some("refresh_token"), _, Some("dead")) => {
                return (axum::http::StatusCode::BAD_REQUEST, axum::Json(json!({"error": "invalid_grant"}))).into_response()
            }
            _ => false,
        };
        if !ok {
            return (axum::http::StatusCode::BAD_REQUEST, axum::Json(json!({"error": "invalid_request"}))).into_response();
        }
        let mut n = p.n.lock();
        *n += 1;
        let access = format!("a{n}");
        *p.current.lock() = access.clone();
        axum::Json(json!({"access_token": access, "refresh_token": "r1", "expires_in": 3600, "token_type": "Bearer"})).into_response()
    }
    async fn me(S(p): S<Arc<Provider>>, h: axum::http::HeaderMap) -> axum::response::Response {
        let want = format!("Bearer {}", p.current.lock());
        if h.get("authorization").and_then(|v| v.to_str().ok()) != Some(want.as_str()) {
            return (axum::http::StatusCode::UNAUTHORIZED, "no").into_response();
        }
        axum::Json(json!({"id": "acct-1", "name": "Ada"})).into_response()
    }
    let p = Arc::new(Provider::default());
    let app = axum::Router::new().route("/token", axum::routing::post(token)).route("/me", axum::routing::get(me)).with_state(p.clone());
    let addr = crate::testkit::serve(app).await;
    (p, format!("http://{addr}"))
}

const CLOUDY_MAIN: &str = r#"
import asyncio, json, os, urllib.request
from alfred_plugin import Plugin, Flow, AuthFailed
p = Plugin()
API = os.environ["CLOUDY_API"]

def _get(tok):
    req = urllib.request.Request(API + "/me", headers={"Authorization": "Bearer " + tok})
    with urllib.request.urlopen(req, timeout=5) as r:
        return json.loads(r.read())

async def me(tok):
    try:
        return await asyncio.to_thread(_get, tok)
    except urllib.error.HTTPError as e:
        if e.code == 401:
            raise AuthFailed("account rejected the token")
        raise

@p.flow_step("user")
async def user(flow, data):
    who = await me(await p.oauth2_token(flow))
    if flow.configured("account", who["id"]):
        return Flow.abort("already_configured")
    return Flow.create_entry("Cloudy " + who["name"], {"account": who["id"]})

@p.on_setup_entry
async def setup(entry):
    who = await me(await p.oauth2_token(entry))
    await entry.entity("sensor", "who", "Account", state=who["name"], interval=entry.options["interval"])

@p.service("cloudy", "token", register=True)
async def token(call):
    e = next(iter(p.entries.values()))
    return {"token": await p.oauth2_token(e, force_refresh=bool(call.data.get("force")))}

@p.service("cloudy", "lost", register=True)
async def lost(call):
    for e in list(p.entries.values()):
        await p.request_reauth(e, "the cloud says no")

p.run()
"#;

/// OAuth2 plugin end to end against a 127.0.0.1 provider: application
/// credentials step, sign-in (PKCE), token handed to the flow and the entry,
/// refresh / rotation by the hub, revoked grant → reauth_required → repair →
/// reauth flow re-links the same entry; options flow; request_reauth.
#[tokio::test]
async fn oauth2_plugin_signs_in_through_the_hub() {
    if !has_python() {
        return;
    }
    let (prov, base) = provider().await;
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    let manifest = format!(
        "id = \"cloudy\"\nname = \"Cloudy\"\ncommand = [\"python3\", \"main.py\"]\napi = \"2\"\nmulti_entry = true\nconfig_flow = true\noption_keys = [\"interval\"]\n\
         [env]\nCLOUDY_API = \"{base}\"\n[oauth2]\nauthorize_url = \"{base}/authorize\"\ntoken_url = \"{base}/token\"\nscopes = [\"read\"]\nconsole_url = \"{base}/console\"\n\
         [config_schema]\ntype = \"object\"\n[config_schema.properties.account]\ntype = \"string\"\n[config_schema.properties.interval]\ntype = \"integer\"\ndefault = 60\n"
    );
    install(d.path(), "cloudy", &manifest, CLOUDY_MAIN);
    let mgr = PluginManager::new(hub.clone());
    mgr.start().await;
    let logs = || format!("{:?}", mgr.logs("cloudy"));
    until("plugin running", || mgr.info("cloudy").is_some_and(|i| i.status == Status::Running), logs).await;
    let im = crate::integrations::IntegrationManager::new(hub.clone());
    let fm = FlowManager::new(im.clone(), mgr.clone());
    assert_eq!(fm.capabilities("cloudy"), json!({"reauth": true, "reconfigure": false, "options": true}));
    let input = |v: Value| StepInput { input: Some(obj(v)), next_step_id: None, back: false };
    let redirect = "http://127.0.0.1:8123/api/oauth2/callback".to_owned();
    let spec_of = |fm: &Arc<FlowManager>| {
        let fm = fm.clone();
        move |d: &str| fm.oauth_spec(d)
    };
    let state_of = |url: &str| url::Url::parse(url).unwrap().query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned();

    // 1. No OAuth client yet → credentials form → consent URL (PKCE, scopes, our redirect).
    let v = fm.start_with(crate::flows::StartReq { handler: "cloudy".into(), redirect_uri: Some(redirect.clone()), ..Default::default() }).await.unwrap();
    assert!(matches!(&v.result, FlowResult::Form { step_id, .. } if step_id == "oauth_app"), "{v:?}");
    let ext = fm.step(&v.flow_id, input(json!({"client_id": "cid", "client_secret": "csecret"}))).await.unwrap();
    let FlowResult::External { url, .. } = &ext.result else { panic!("{ext:?}") };
    let q: std::collections::HashMap<String, String> = url::Url::parse(url).unwrap().query_pairs().into_owned().collect();
    assert!(url.starts_with(&format!("{base}/authorize?")), "{url}");
    assert_eq!((q["scope"].as_str(), q["code_challenge_method"].as_str(), q["redirect_uri"].as_str()), ("read", "S256", redirect.as_str()));
    assert!(crate::integrations::oauth2::credential(&hub, "cloudy").is_some_and(|c| c.client_secret == "csecret"));

    // 2. The provider redirects back: code exchanged, token to the flow, the
    //    plugin's own step verifies the account with it, the entry is created.
    let done = crate::integrations::oauth2::complete_any(&im, &state_of(url), "good", spec_of(&fm)).await.unwrap();
    let crate::integrations::oauth2::Completed::Flow { flow_id, domain, token } = done else { panic!("{done:?}") };
    assert_eq!((flow_id.as_str(), domain.as_str()), (v.flow_id.as_str(), "cloudy"));
    fm.oauth_done(&flow_id, &domain, token).await.unwrap();
    let fin = fm.get(&v.flow_id).await.unwrap();
    let st = fin.entry.clone().unwrap_or_else(|| panic!("{fin:?} {}", logs()));
    assert_eq!((st.entry.title.as_str(), st.state, st.entry.options["account"].as_str()), ("Cloudy Ada", "loaded", Some("acct-1")));
    let eid = st.entry.entry_id.clone();
    until("account entity", || hub.states.is_state("sensor.account", "Ada"), logs).await;
    assert_eq!(hub.states.get("sensor.account").unwrap().attributes["interval"], 60);
    let t = crate::integrations::oauth2::token(&hub, &eid).expect("token stored for the entry");
    assert_eq!((t.access_token.as_str(), t.refresh_token.as_deref()), ("a1", Some("r1")));
    assert!(fm.flow_access_token(&v.flow_id, "cloudy").is_none(), "flow token handed over");
    assert!(prov.forms.lock()[0].contains_key("code_verifier"));

    // 3. Only an access token reaches the plugin; forced refresh rotates through the hub.
    let r = mgr.oauth2_token("cloudy", &json!({"entry_id": eid})).await.unwrap();
    assert_eq!(r.as_object().unwrap().keys().cloned().collect::<Vec<_>>(), ["access_token", "expires_at", "token_type"]);
    assert!(mgr.oauth2_token("cloudy", &json!({"entry_id": "someone-else"})).await.is_err());
    let r = hub.call_service("cloudy", "token", Target::default(), obj(json!({"force": true})), Context::new()).await.unwrap();
    assert_eq!(r.response["token"], "a2");
    assert_eq!(crate::integrations::oauth2::token(&hub, &eid).unwrap().access_token, "a2");

    // 4. Revoked grant → reauth_required → repair "Reconnect" → reauth flow re-links the same entry.
    let mut t = crate::integrations::oauth2::token(&hub, &eid).unwrap();
    t.refresh_token = Some("dead".into());
    crate::integrations::oauth2::store_token(&hub, &eid, &t).unwrap();
    assert!(hub.call_service("cloudy", "token", Target::default(), obj(json!({"force": true})), Context::new()).await.is_err());
    assert_eq!(mgr.entry_status(&mgr.entry(&eid).unwrap()).state, "reauth_required");
    let issues = crate::repairs::collect(&hub, None, Some(&im), None).issues;
    let issue = issues.iter().find(|i| i.id == format!("integration:{eid}")).unwrap_or_else(|| panic!("{issues:?}"));
    assert_eq!(issue.fix.as_ref().unwrap()["href"], format!("#/integrations?reauth={eid}"));
    let v = fm.start_entry(&eid, "reauth", Some(redirect.clone())).await.unwrap();
    let FlowResult::External { url, .. } = &v.result else { panic!("{v:?}") };
    let crate::integrations::oauth2::Completed::Flow { flow_id, domain, token } =
        crate::integrations::oauth2::complete_any(&im, &state_of(url), "good", spec_of(&fm)).await.unwrap()
    else {
        panic!()
    };
    fm.oauth_done(&flow_id, &domain, token).await.unwrap();
    let fin = fm.get(&v.flow_id).await.unwrap();
    let st = fin.entry.unwrap_or_else(|| panic!("{:?}", fin.result));
    assert_eq!((st.entry.entry_id.as_str(), st.state), (eid.as_str(), "loaded"));
    let t = crate::integrations::oauth2::token(&hub, &eid).unwrap();
    assert_eq!((t.access_token.as_str(), t.reauth), ("a3", false));
    assert_eq!(mgr.entries_of("cloudy").len(), 1, "no duplicate entry");

    // 5. Options flow (hub default from option_keys): account and token stay.
    let v = fm.start_entry(&eid, "options", None).await.unwrap();
    let FlowResult::Form { schema, .. } = &v.result else { panic!("{v:?}") };
    assert_eq!(schema["properties"].as_object().unwrap().keys().collect::<Vec<_>>(), ["interval"]);
    let st = fm.step(&v.flow_id, input(json!({"interval": 120}))).await.unwrap().entry.unwrap();
    assert_eq!((&st.entry.options["interval"], &st.entry.options["account"]), (&json!(120), &json!("acct-1")));
    until("new interval", || hub.states.get("sensor.account").is_some_and(|s| s.attributes["interval"] == 120), logs).await;

    // 6. The plugin reports rejected credentials at runtime (one notice per episode).
    let notices = || hub.notifications.list().iter().filter(|n| n.title.contains("sign in again")).count();
    let before = notices();
    hub.call_service("cloudy", "lost", Target::default(), Map::new(), Context::new()).await.unwrap();
    let st = mgr.entry_status(&mgr.entry(&eid).unwrap());
    assert_eq!(st.state, "reauth_required");
    assert!(st.error.unwrap().contains("the cloud says no"));
    hub.call_service("cloudy", "lost", Target::default(), Map::new(), Context::new()).await.unwrap();
    assert_eq!(notices(), before + 1, "one notice per episode");

    // Deleting the entry forgets its token.
    mgr.delete_entry(&eid).await.unwrap();
    assert!(crate::integrations::oauth2::token(&hub, &eid).is_none());
    mgr.stop("cloudy").await.unwrap();
}

fn has_node() -> bool {
    std::process::Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success())
}

const NODE_MAIN: &str = r#"
import { Plugin, Flow, AuthFailed } from './alfred-plugin.mjs';
const p = new Plugin();
p.onSetupEntry(async (entry) => {
  if (entry.options.key !== 'good') throw new AuthFailed('key rejected');
  const t = await entry.entity({ domain: 'sensor', unique_id: 'level', name: 'Level', device_class: 'battery', unit_of_measurement: '%', state: 80,
    device: { id: `tank_${entry.entry_id}`, name: entry.title } });
  await p.setStates([[t, 81]]);
});
p.flowStep('user', async (flow, input) => {
  if (!input) return Flow.form('user', { type: 'object', required: ['key'], properties: { key: { type: 'string', format: 'password' } } });
  return Flow.createEntry('Tank', input);
});
p.flowStep('reconfigure', async (flow, input) => input ? flow.updateEntry({ label: input.label }) : Flow.form('reconfigure', { type: 'object', properties: { label: { type: 'string' } } }));
p.onDiagnostics(async (entry) => ({ title: entry?.title, key: entry?.options.key }));
p.run();
"#;

/// The Node SDK speaks v2 against the real hub: flow → entry → entity v2 +
/// set_states; rejected key → reauth_required → hub default reauth form;
/// plugin-answered reconfigure; diagnostics redacted.
#[tokio::test]
async fn node_sdk_v2_plugin_runs_on_the_hub() {
    if !has_node() {
        return;
    }
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    let pdir = d.path().join("plugins").join("tank");
    std::fs::create_dir_all(&pdir).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/node/alfred-plugin.mjs"), pdir.join("alfred-plugin.mjs")).unwrap();
    std::fs::write(pdir.join("main.mjs"), NODE_MAIN).unwrap();
    std::fs::write(
        pdir.join("plugin.toml"),
        "id = \"tank\"\nname = \"Tank\"\ncommand = [\"node\", \"main.mjs\"]\napi = \"2\"\nmulti_entry = true\nconfig_flow = true\nentry_flows = [\"reconfigure\"]\n\
         [config_schema]\ntype = \"object\"\nrequired = [\"key\"]\n[config_schema.properties.key]\ntype = \"string\"\nformat = \"password\"\n[config_schema.properties.label]\ntype = \"string\"\n",
    )
    .unwrap();
    let mgr = PluginManager::new(hub.clone());
    mgr.start().await;
    let logs = || format!("{:?}", mgr.logs("tank"));
    until("plugin running", || mgr.info("tank").is_some_and(|i| i.status == Status::Running), logs).await;
    let fm = FlowManager::new(crate::integrations::IntegrationManager::new(hub.clone()), mgr.clone());
    assert_eq!(fm.capabilities("tank"), json!({"reauth": true, "reconfigure": true, "options": false}));
    let input = |v: Value| StepInput { input: Some(obj(v)), next_step_id: None, back: false };

    let v = fm.start("tank", "user", Map::new()).await.unwrap();
    let st = fm.step(&v.flow_id, input(json!({"key": "old"}))).await.unwrap().entry.unwrap_or_else(|| panic!("{}", logs()));
    let eid = st.entry.entry_id.clone();
    assert_eq!(st.state, "reauth_required", "{st:?}");

    let v = fm.start_entry(&eid, "reauth", None).await.unwrap();
    let st = fm.step(&v.flow_id, input(json!({"key": "good"}))).await.unwrap().entry.unwrap();
    assert_eq!((st.entry.entry_id.as_str(), st.state), (eid.as_str(), "loaded"), "{st:?} {}", logs());
    until("level published", || hub.states.is_state("sensor.level", "81"), logs).await;
    let lv = hub.states.get("sensor.level").unwrap();
    assert_eq!((lv.attributes["device_class"].as_str(), lv.attributes["unit_of_measurement"].as_str()), (Some("battery"), Some("%")));

    let v = fm.start_entry(&eid, "reconfigure", None).await.unwrap();
    assert!(matches!(&v.result, FlowResult::Form { step_id, .. } if step_id == "reconfigure"), "{v:?}");
    let st = fm.step(&v.flow_id, input(json!({"label": "Cellar"}))).await.unwrap().entry.unwrap();
    assert_eq!((st.entry.options["label"].as_str(), st.entry.options["key"].as_str(), st.state), (Some("Cellar"), Some("good"), "loaded"));

    let diag = mgr.diagnostics("tank", Some(&eid)).await.unwrap();
    assert_eq!(diag["data"]["title"], "Tank", "{diag}");
    assert!(!diag.to_string().contains("\"good\""), "{diag}");
    mgr.stop("tank").await.unwrap();
}
