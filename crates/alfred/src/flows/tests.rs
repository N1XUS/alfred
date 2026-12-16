use super::*;
use crate::integrations::oauth2::Token;
use crate::integrations::{Meta, SetupCtx};
use async_trait::async_trait;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn input(v: Value) -> StepInput {
    StepInput { input: Some(obj(v)), next_step_id: None, back: false }
}

fn pick(id: &str) -> StepInput {
    StepInput { input: None, next_step_id: Some(id.into()), back: false }
}

/// Default flow: one form from the schema.
struct Plain;
const PLAIN: Meta = Meta::new("plain", "Plain", "one form").single();

#[async_trait]
impl Integration for Plain {
    fn meta(&self) -> &Meta {
        &PLAIN
    }
    fn config_schema(&self) -> Value {
        json!({ "type": "object", "required": ["host"], "properties": { "host": { "type": "string" }, "port": { "type": "integer", "default": 80 } } })
    }
    async fn setup(&self, _ctx: &mut SetupCtx) -> Result<()> {
        Ok(())
    }
}

/// Every step kind.
struct Multi;
const MULTI: Meta = Meta::new("multi", "Multi", "every step kind");

#[async_trait]
impl Integration for Multi {
    fn meta(&self) -> &Meta {
        &MULTI
    }
    fn config_flow(&self) -> bool {
        true
    }
    async fn flow_step(&self, ctx: &mut FlowCtx, step_id: &str, input: Option<Map<String, Value>>) -> Result<FlowResult> {
        Ok(match (step_id, input) {
            ("user", None) => FlowResult::Menu {
                step_id: "user".into(),
                options: vec![
                    MenuOption { id: "wait".into(), label: "Wait".into() },
                    MenuOption { id: "web".into(), label: "Web".into() },
                    MenuOption { id: "boom".into(), label: "Boom".into() },
                    MenuOption { id: "bad".into(), label: "Bad".into() },
                ],
                description: None,
                i18n: None,
                title: None,
                total_steps: None,
            },
            ("wait", _) => {
                let n = ctx.context.get("n").and_then(Value::as_u64).unwrap_or(0) + 1;
                ctx.context.insert("n".into(), json!(n));
                if n < 3 {
                    FlowResult::Progress { step_id: "wait".into(), progress_action: "pairing".into(), description: None, i18n: None }
                } else {
                    FlowResult::form("confirm", json!({ "type": "object", "properties": {} })).last_step()
                }
            }
            ("confirm", Some(_)) => FlowResult::create("Waited", obj(json!({ "n": ctx.context["n"] }))),
            ("web", None) => FlowResult::External { step_id: "web".into(), url: "https://example.invalid/consent".into(), description: None, i18n: None },
            ("web", Some(i)) if i.get("code").and_then(Value::as_str) == Some("ok") => FlowResult::create("Web", i),
            ("web", Some(_)) => FlowResult::abort("denied"),
            ("boom", _) => bail!("device exploded"),
            ("bad", _) => FlowResult::External { step_id: "bad".into(), url: "javascript:alert(1)".into(), description: None, i18n: None },
            (s, _) => bail!("unknown step {s}"),
        })
    }
    async fn setup(&self, _ctx: &mut SetupCtx) -> Result<()> {
        Ok(())
    }
}

/// OAuth integration without its own flow: entries come from Connect.
struct Cloud;
const CLOUD: Meta = Meta::new("cloud", "Cloud", "oauth");

#[async_trait]
impl Integration for Cloud {
    fn meta(&self) -> &Meta {
        &CLOUD
    }
    fn oauth2(&self) -> Option<crate::integrations::oauth2::Spec> {
        Some(crate::integrations::oauth2::Spec {
            authorize_url: "https://example.invalid/a".into(),
            token_url: "https://example.invalid/t".into(),
            ..Default::default()
        })
    }
    async fn setup(&self, _ctx: &mut SetupCtx) -> Result<()> {
        Ok(())
    }
}

/// Password + an option: the hub's default reauth and options flows.
struct Locked;
const LOCKED: Meta = Meta::new("locked", "Locked", "password device");

#[async_trait]
impl Integration for Locked {
    fn meta(&self) -> &Meta {
        &LOCKED
    }
    fn config_schema(&self) -> Value {
        json!({ "type": "object", "required": ["host", "password"], "properties": {
            "host": { "type": "string" },
            "password": { "type": "string", "format": "password" },
            "interval": { "type": "integer", "default": 30 } } })
    }
    fn option_keys(&self) -> &'static [&'static str] {
        &["interval"]
    }
    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        if ctx.opt_str("password").as_deref() != Some("good") {
            bail!("HTTP 401: wrong password");
        }
        ctx.add_entity("status", "sensor", "Locked", None, None, None);
        Ok(())
    }
}

/// Multi-step: menu → address → credentials (password checked) → entry from all steps.
struct Wizard;
const WIZARD: Meta = Meta::new("wizard", "Wizard", "several steps");

#[async_trait]
impl Integration for Wizard {
    fn meta(&self) -> &Meta {
        &WIZARD
    }
    fn config_flow(&self) -> bool {
        true
    }
    async fn flow_step(&self, ctx: &mut FlowCtx, step_id: &str, input: Option<Map<String, Value>>) -> Result<FlowResult> {
        let address = || {
            FlowResult::form("address", json!({ "type": "object", "required": ["host"], "properties": { "host": { "type": "string", "title": "Host / IP" }, "name": { "type": "string" } } }))
                .steps(3)
                .with_title_msg(Msg::new("flows.step.address"))
        };
        let creds = || {
            FlowResult::form(
                "credentials",
                json!({ "type": "object", "properties": { "username": { "type": "string" }, "password": { "type": "string", "format": "password" } } }),
            )
            .steps(3)
            .last_step()
            .with_title("Sign in")
        };
        Ok(match (step_id, input) {
            ("user", None) => FlowResult::menu("user", vec![("manual", Msg::new("flows.field.host")), ("other", Msg::new("flows.field.name"))])
                .steps(3)
                .with_title_msg(Msg::new("flows.step.server")),
            ("manual", None) => address(),
            ("other", None) => FlowResult::abort("not_supported"),
            ("address", Some(i)) => {
                ctx.context.insert("host".into(), i["host"].clone());
                creds()
            }
            ("credentials", Some(i)) if i.get("password").and_then(Value::as_str) != Some("pw") => {
                creds().with_error_msg("password", Msg::new("flows.shelly.auth_failed"))
            }
            ("credentials", Some(i)) => {
                FlowResult::create("Wizard", obj(json!({ "host": ctx.context["host"], "username": i["username"], "password": i["password"] })))
            }
            (s, _) => bail!("unknown step {s}"),
        })
    }
    async fn setup(&self, _ctx: &mut SetupCtx) -> Result<()> {
        Ok(())
    }
}

fn back() -> StepInput {
    StepInput { input: None, next_step_id: None, back: true }
}

fn manager() -> (Arc<FlowManager>, Arc<IntegrationManager>, tempfile::TempDir) {
    let (s, d) = crate::core::storage::Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    let im = IntegrationManager::with_integrations(hub.clone(), vec![Arc::new(Plain), Arc::new(Multi), Arc::new(Cloud), Arc::new(Locked), Arc::new(Wizard)]);
    (FlowManager::new(im.clone(), PluginManager::new(hub)), im, d)
}

#[tokio::test]
async fn default_reauth_and_options_flows_keep_the_entry() {
    let (fm, im, _d) = manager();
    assert_eq!(fm.capabilities("locked"), json!({ "reauth": true, "reconfigure": false, "options": true }));
    assert_eq!(fm.capabilities("plain"), json!({ "reauth": false, "reconfigure": false, "options": false }));
    assert!(im.create_entry_with_id("e1", "locked", "Box", obj(json!({ "host": "h", "password": "old", "interval": 10 }))).await.is_err());
    assert_eq!(im.entry_status(&im.entry("e1").unwrap()).state, "reauth_required");
    assert!(fm.start("locked", "reauth", Map::new()).await.unwrap_err().to_string().contains("entry_id"));
    assert!(fm.start_entry("nope", "reauth", None).await.is_err());

    // Reauth: only the secret field, empty; submitting fixes and reloads the same entry.
    let v = fm.start_entry("e1", "reauth", None).await.unwrap();
    assert_eq!(v.source, "reauth");
    let FlowResult::Form { step_id, schema, .. } = &v.result else { panic!("{v:?}") };
    assert_eq!(step_id, "reauth");
    assert_eq!(schema["properties"].as_object().unwrap().keys().collect::<Vec<_>>(), ["password"]);
    assert!(schema["properties"]["password"].get("default").is_none(), "the old secret is never shown");
    let empty = fm.step(&v.flow_id, input(json!({}))).await.unwrap();
    assert!(matches!(&empty.result, FlowResult::Form { errors, .. } if errors.contains_key("base")), "{empty:?}");
    let done = fm.step(&v.flow_id, input(json!({ "password": "good" }))).await.unwrap();
    let st = done.entry.unwrap_or_else(|| panic!("{:?}", done.result));
    assert_eq!((st.entry.entry_id.as_str(), st.state), ("e1", "loaded"));
    assert_eq!(st.entry.options["host"], "h", "other options kept");
    assert_eq!(im.entries().len(), 1);

    // Options: current values pre-filled; invalid → error; saved → reloaded, password kept.
    let v = fm.start_entry("e1", "options", None).await.unwrap();
    let FlowResult::Form { step_id, schema, .. } = &v.result else { panic!("{v:?}") };
    assert_eq!((step_id.as_str(), &schema["properties"]["interval"]["default"]), ("options", &json!(10)));
    assert!(schema["properties"].get("password").is_none() && schema["properties"].get("host").is_none());
    let bad = fm.step(&v.flow_id, input(json!({ "interval": "often" }))).await.unwrap();
    assert!(matches!(&bad.result, FlowResult::Form { errors, .. } if errors.contains_key("base")), "{bad:?}");
    let done = fm.step(&v.flow_id, input(json!({ "interval": 60 }))).await.unwrap();
    let st = done.entry.unwrap();
    assert_eq!((st.state, &st.entry.options["interval"], &st.entry.options["password"]), ("loaded", &json!(60), &json!("good")));
    assert!(fm.start_entry("e1", "reconfigure", None).await.unwrap_err().to_string().contains("no reconfigure flow"));
}

#[tokio::test]
async fn oauth_reauth_relinks_the_entry() {
    let (fm, im, _d) = manager();
    let hub = im.hub().clone();
    im.create_entry_with_id("c1", "cloud", "Cloud", Map::new()).await.unwrap();
    crate::integrations::oauth2::store_token(&hub, "c1", &Token { access_token: "old".into(), reauth: true, ..Default::default() }).unwrap();
    assert_eq!(im.entry_status(&im.entry("c1").unwrap()).state, "reauth_required");
    assert_eq!(fm.capabilities("cloud")["reauth"], true);

    // No application credentials yet → the hub asks for them first.
    let v = fm
        .start_with(StartReq {
            source: Some("reauth".into()),
            entry_id: Some("c1".into()),
            redirect_uri: Some("http://hub.local/api/oauth2/callback".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let FlowResult::Form { step_id, description: Some(d), .. } = &v.result else { panic!("{v:?}") };
    assert_eq!(step_id, OAUTH_APP_STEP);
    assert!(d.contains("http://hub.local/api/oauth2/callback"), "{d}");
    let ext = fm.step(&v.flow_id, input(json!({ "client_id": "cid", "client_secret": "sec" }))).await.unwrap();
    let FlowResult::External { step_id, url, .. } = &ext.result else { panic!("{ext:?}") };
    assert_eq!(step_id, OAUTH_STEP);
    let q: std::collections::HashMap<String, String> = url::Url::parse(url).unwrap().query_pairs().into_owned().collect();
    assert_eq!((q["client_id"].as_str(), q["redirect_uri"].as_str()), ("cid", "http://hub.local/api/oauth2/callback"));
    let pending = crate::integrations::oauth2::take_pending(&hub, &q["state"]).unwrap();
    assert_eq!(pending.flow_id.as_deref(), Some(v.flow_id.as_str()));
    // Continue without signing in: still waiting.
    let again = fm.step(&v.flow_id, input(json!({}))).await.unwrap();
    assert!(matches!(&again.result, FlowResult::External { description: Some(d), .. } if d.contains("Not signed in yet")), "{again:?}");

    // The callback delivers the token: the flow finishes by itself; the entry keeps its id.
    assert!(fm.oauth_done(&v.flow_id, "plain", Token::default()).await.is_err(), "wrong domain");
    let view = fm.oauth_done(&v.flow_id, "cloud", Token { access_token: "fresh".into(), refresh_token: Some("r".into()), ..Default::default() }).await.unwrap();
    assert!(matches!(view.result, FlowResult::CreateEntry { .. }), "{view:?}");
    let polled = fm.get(&v.flow_id).await.unwrap();
    assert_eq!(polled.entry.unwrap().state, "loaded");
    let t = crate::integrations::oauth2::token(&hub, "c1").unwrap();
    assert_eq!((t.access_token.as_str(), t.reauth), ("fresh", false));
    assert_eq!(im.entries().len(), 1);

    // No redirect address → a clear error instead of a broken link.
    let v = fm.start_entry("c1", "reauth", None).await.unwrap();
    assert!(matches!(&v.result, FlowResult::Abort { description: Some(d), .. } if d.contains("redirect_uri")), "{v:?}");
}

#[tokio::test]
async fn default_flow_is_one_form_from_the_schema() {
    let (fm, im, _d) = manager();
    let v = fm.start("plain", "", obj(json!({ "host": "10.0.0.2", "title": "Found box" }))).await.unwrap();
    let FlowResult::Form { step_id, schema, last_step, .. } = &v.result else { panic!("{v:?}") };
    assert_eq!((step_id.as_str(), *last_step), ("user", Some(true)));
    assert_eq!(schema["properties"]["host"]["default"], "10.0.0.2", "prefill → defaults");
    assert_eq!(v.source, "user");

    let err = fm.step(&v.flow_id, input(json!({ "port": 1 }))).await.unwrap();
    assert!(matches!(&err.result, FlowResult::Form { errors, .. } if errors["base"].as_str().unwrap().contains("host")), "{err:?}");
    // Validation errors are translatable: English unchanged, key + params in `i18n.errors`.
    let FlowResult::Form { errors, i18n: Some(i18n), .. } = &err.result else { panic!("{err:?}") };
    assert_eq!(errors["base"], "'host' is required");
    assert_eq!(i18n, &json!({ "errors": { "base": "flows.error.required" }, "params": { "field": "host" } }));
    let done = fm.step(&v.flow_id, input(json!({ "host": "h" }))).await.unwrap();
    let st = done.entry.unwrap();
    assert_eq!((st.entry.title.as_str(), st.state), ("Found box", "loaded"));
    assert_eq!(im.entries().len(), 1);
    assert!(fm.in_progress().is_empty());

    // Single instance: a second flow aborts right away.
    let again = fm.start("plain", "user", Map::new()).await.unwrap();
    assert!(matches!(&again.result, FlowResult::Abort { reason, .. } if reason == "single_instance_allowed"), "{again:?}");
    assert!(fm.start("nope", "user", Map::new()).await.is_err());
    assert!(fm.start("plain", "weird", Map::new()).await.is_err());
}

#[tokio::test]
async fn oauth_integrations_point_to_connect() {
    let (fm, _im, _d) = manager();
    let v = fm.start("cloud", "user", Map::new()).await.unwrap();
    assert!(matches!(&v.result, FlowResult::Abort { reason, .. } if reason == "use_oauth_connect"), "{v:?}");
    // Translatable: the UI renders `hub.flows.abort.use_oauth_connect` with the integration name.
    let FlowResult::Abort { description, i18n, .. } = &v.result else { unreachable!() };
    let i18n = i18n.as_ref().expect("i18n");
    assert_eq!(i18n["description"], "flows.abort.use_oauth_connect");
    assert!(i18n["params"]["name"].is_string(), "{i18n}");
    assert!(description.as_deref().is_some_and(|d| d.ends_with("signs in with an account: use Connect.")), "{description:?}");
}

#[tokio::test]
async fn menu_progress_external_and_errors() {
    let (fm, im, _d) = manager();
    // Menu → progress (re-run by the hub) → form → create.
    let v = fm.start("multi", "user", Map::new()).await.unwrap();
    assert!(matches!(&v.result, FlowResult::Menu { options, .. } if options.len() == 4));
    assert!(fm.step(&v.flow_id, input(json!({}))).await.is_err(), "a menu needs next_step_id");
    let p = fm.step(&v.flow_id, pick("wait")).await.unwrap();
    assert!(matches!(&p.result, FlowResult::Progress { .. }), "{p:?}");
    // Submitting during progress just returns the current state.
    assert!(matches!(fm.step(&v.flow_id, input(json!({}))).await.unwrap().result, FlowResult::Progress { .. } | FlowResult::Form { .. }));
    let mut cur = fm.get(&v.flow_id).await.unwrap();
    for _ in 0..100 {
        if matches!(cur.result, FlowResult::Form { .. }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        cur = fm.get(&v.flow_id).await.unwrap();
    }
    assert!(matches!(&cur.result, FlowResult::Form { step_id, .. } if step_id == "confirm"), "{cur:?}");
    let done = fm.step(&v.flow_id, input(json!({}))).await.unwrap();
    assert_eq!(done.entry.unwrap().entry.options["n"], 3);

    // External step: submit with the callback data.
    let v = fm.start("multi", "user", Map::new()).await.unwrap();
    let ext = fm.step(&v.flow_id, pick("web")).await.unwrap();
    assert!(matches!(&ext.result, FlowResult::External { url, .. } if url.starts_with("https://")));
    let done = fm.step(&v.flow_id, input(json!({ "code": "ok" }))).await.unwrap();
    assert!(matches!(done.result, FlowResult::CreateEntry { .. }));
    assert_eq!(im.entries().len(), 2);

    // Handler error → abort with the message (never a 500); invalid result → abort.
    let v = fm.start("multi", "user", Map::new()).await.unwrap();
    let boom = fm.step(&v.flow_id, pick("boom")).await.unwrap();
    assert!(matches!(&boom.result, FlowResult::Abort { reason, description: Some(d), .. } if reason == "flow_error" && d.contains("exploded")), "{boom:?}");
    let FlowResult::Abort { description: Some(d), i18n: Some(i18n), .. } = &boom.result else { unreachable!() };
    assert_eq!(i18n["description"], "flows.abort.flow_error_detail");
    assert!(i18n["params"]["error"].as_str().is_some_and(|e| e.contains("exploded")) && d.starts_with("Something went wrong during setup: "), "{boom:?}");
    assert!(fm.get(&v.flow_id).await.is_err(), "aborted flows are gone");
    let v = fm.start("multi", "user", Map::new()).await.unwrap();
    let bad = fm.step(&v.flow_id, pick("bad")).await.unwrap();
    assert!(matches!(&bad.result, FlowResult::Abort { description: Some(d), .. } if d.contains("http(s)")), "{bad:?}");

    // Cancel.
    let v = fm.start("multi", "user", Map::new()).await.unwrap();
    assert!(fm.abort(&v.flow_id).await);
    assert!(!fm.abort(&v.flow_id).await);
}

#[test]
fn results_parse_from_plugins_and_validate() {
    let r: FlowResult = serde_json::from_value(json!({ "type": "menu", "step_id": "m", "options": ["a", { "id": "b", "label": "Bee" }] })).unwrap();
    assert_eq!(
        r,
        FlowResult::Menu {
            step_id: "m".into(),
            options: vec![MenuOption { id: "a".into(), label: "a".into() }, MenuOption { id: "b".into(), label: "Bee".into() }],
            description: None,
            i18n: None,
            title: None,
            total_steps: None
        }
    );
    let r: FlowResult = serde_json::from_value(json!({ "type": "form", "step_id": "user" })).unwrap();
    assert!(r.validate().is_ok());
    for bad in [
        json!({ "type": "form", "step_id": "has space" }),
        json!({ "type": "form", "step_id": "x", "schema": [] }),
        json!({ "type": "menu", "step_id": "m", "options": [] }),
        json!({ "type": "create_entry", "title": "" }),
        json!({ "type": "abort", "reason": "" }),
    ] {
        let r: FlowResult = serde_json::from_value(bad.clone()).unwrap();
        assert!(r.validate().is_err(), "{bad}");
    }
    assert!(serde_json::from_value::<FlowResult>(json!({ "type": "teleport" })).is_err());
    // Wire shape.
    let v = json!(FlowResult::form("user", json!({})).with_error("base", "nope").with_description("hi"));
    assert_eq!(v, json!({ "type": "form", "step_id": "user", "schema": {}, "errors": { "base": "nope" }, "description": "hi" }));
}

#[test]
fn error_and_description_keys_merge() {
    let r = FlowResult::form("link", json!({}))
        .with_msg(Msg::new("flows.hue.link"))
        .with_error_msg("base", Msg::new("flows.hue.pair_failed").p("host", "10.0.0.9").p("error", "timeout"));
    let v = json!(r);
    assert_eq!(v["errors"]["base"], "Cannot pair with the bridge at 10.0.0.9: timeout");
    assert_eq!(
        v["i18n"],
        json!({ "description": "flows.hue.link", "errors": { "base": "flows.hue.pair_failed" }, "params": { "host": "10.0.0.9", "error": "timeout" } })
    );
    // A description added after an error keeps the error key.
    let r = FlowResult::form("x", json!({})).with_error_msg("host", Msg::new("flows.hue.host_invalid")).with_msg(Msg::new("flows.hue.user"));
    assert_eq!(json!(r)["i18n"], json!({ "errors": { "host": "flows.hue.host_invalid" }, "description": "flows.hue.user" }));
}

#[test]
fn builtin_form_labels_get_message_keys() {
    let mut s = crate::integrations::builtin().into_iter().find(|i| i.domain() == "ping").unwrap().config_schema();
    s["properties"]["scan_interval"]["title"] = json!("Changed label");
    schema_i18n("ping", &mut s);
    let p = &s["properties"];
    assert_eq!(p["host"]["i18n"], json!({ "title": "integrations.ping.field.host" }));
    assert_eq!(p["name"]["i18n"], json!({ "title": "flows.field.name" }), "shared label");
    assert!(p["scan_interval"].get("i18n").is_none(), "a changed English label falls back to English");
    assert_eq!(p["host"]["title"], "IP address (fixed / reserved in the router)", "English kept");

    let mut s = crate::integrations::builtin().into_iter().find(|i| i.domain() == "tado").unwrap().config_schema();
    schema_i18n("tado", &mut s);
    assert_eq!(s["properties"]["overlay_termination"]["i18n"]["enumNames"][1], "integrations.tado.field.overlay_termination.manual");

    // Every label / hint of every built-in form has a key (except the heating planner's, owned elsewhere,
    // and hints that show template braces, which messages cannot hold).
    let mut missing = vec![];
    for i in crate::integrations::builtin() {
        if i.domain() == "heating" {
            continue;
        }
        let mut s = i.config_schema();
        schema_i18n(i.domain(), &mut s);
        for (k, p) in s["properties"].as_object().into_iter().flatten() {
            for f in ["title", "description"] {
                let text = p.get(f).and_then(Value::as_str).unwrap_or_default();
                if !text.is_empty() && !text.contains('{') && p.get("i18n").and_then(|x| x.get(f)).is_none() {
                    missing.push(format!("{}.{k}.{f}", i.domain()));
                }
            }
        }
    }
    assert!(missing.is_empty(), "labels without a hub.json key: {missing:?}");
}

#[tokio::test]
async fn oauth_app_form_labels_are_translatable() {
    let (fm, im, _d) = manager();
    im.create_entry_with_id("c1", "cloud", "Cloud", Map::new()).await.unwrap();
    let v = fm
        .start_with(StartReq {
            source: Some("reauth".into()),
            entry_id: Some("c1".into()),
            redirect_uri: Some("http://hub.local/cb".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let FlowResult::Form { schema, .. } = &v.result else { panic!("{v:?}") };
    assert_eq!(schema["properties"]["client_id"]["i18n"]["title"], "flows.field.client_id");
    assert_eq!(schema["properties"]["client_secret"]["i18n"]["title"], "flows.field.client_secret");
}

#[test]
fn integration_notifications_render_the_old_english() {
    let m = Msg::new("integrations.homekit.paired.message").p("name", "Alfred Bridge");
    assert_eq!(m.en(), "“Alfred Bridge” was added to Apple Home.");
    let m = Msg::new("integrations.nanoleaf.pairing.message").p("host", "10.0.0.5").p("seconds", 30);
    assert_eq!(m.en(), "Hold the power button on the Nanoleaf controller at 10.0.0.5 for 5-7 s until the LEDs flash. Waiting 30 s.");
    let m = Msg::new("integrations.tuya.learning.message").p("remote", "IR hub").p("command", "power").p("device", "TV");
    assert_eq!(m.en(), "Point the remote at IR hub and press 'power' (for TV).");
    let m = Msg::new("integrations.samsungtv.pairing.message").p("client", "Alfred").p("host", "10.0.0.7");
    assert_eq!(m.en(), "Allow \"Alfred\" on the TV at 10.0.0.7 within 60 seconds.");
    let m = Msg::new("integrations.plex.sign_in.message").p("link", "https://plex.tv/link").p("name", "Den");
    assert_eq!(m.en(), "Open https://plex.tv/link and sign in to Plex to link Alfred with Den. The link is valid for 5 minutes.");
    let m = Msg::new("integrations.enphase.token_rejected.message").p("host", "10.0.0.8").p("name", "Roof");
    assert_eq!(m.en(), "The gateway at 10.0.0.8 no longer accepts the owner token. Create a new one at entrez.enphaseenergy.com and update the Roof entry.");
}

#[tokio::test]
async fn multi_step_flow_keeps_data_goes_back_and_keeps_values() {
    let (fm, im, _d) = manager();
    // Step 1: menu with translated options and title.
    let v = fm.start("wizard", "user", Map::new()).await.unwrap();
    assert_eq!((v.step, v.can_go_back), (Some(1), false));
    let FlowResult::Menu { options, i18n: Some(i18n), title, total_steps, .. } = &v.result else { panic!("{v:?}") };
    assert_eq!((options[0].id.as_str(), options[0].label.as_str()), ("manual", "Host / IP"));
    assert_eq!(i18n["options"]["manual"], "flows.field.host");
    assert_eq!(i18n["title"], "flows.step.server");
    assert_eq!((title.as_deref(), *total_steps), (Some("Server"), Some(3)));
    assert!(fm.step(&v.flow_id, back()).await.is_err(), "nothing to go back to");

    // Step 2: address form (not the last step); title key, field labels from the catalog.
    let a = fm.step(&v.flow_id, pick("manual")).await.unwrap();
    assert_eq!((a.step, a.can_go_back), (Some(2), true));
    let FlowResult::Form { step_id, last_step, i18n: Some(i18n), schema, .. } = &a.result else { panic!("{a:?}") };
    assert_eq!((step_id.as_str(), *last_step), ("address", None));
    assert_eq!(i18n["title"], "flows.step.address");
    assert_eq!(schema["properties"]["host"]["i18n"]["title"], "flows.field.host");
    // Back to the menu and forward again.
    let m = fm.step(&v.flow_id, back()).await.unwrap();
    assert!(matches!(&m.result, FlowResult::Menu { .. }) && m.step == Some(1) && !m.can_go_back, "{m:?}");
    fm.step(&v.flow_id, pick("manual")).await.unwrap();

    // Step 3: credentials (last step); the address is kept in the context.
    let c = fm.step(&v.flow_id, input(json!({ "host": "10.0.0.5", "name": "Box" }))).await.unwrap();
    assert_eq!((c.step, c.can_go_back), (Some(3), true));
    assert!(
        matches!(&c.result, FlowResult::Form { step_id, last_step: Some(true), title: Some(t), .. } if step_id == "credentials" && t == "Sign in"),
        "{c:?}"
    );
    // A wrong password: same step, error on the field, values typed kept (not the secret).
    let bad = fm.step(&v.flow_id, input(json!({ "username": "ann", "password": "nope" }))).await.unwrap();
    assert_eq!(bad.step, Some(3), "an error does not count as a new step");
    let FlowResult::Form { errors, schema, i18n: Some(i18n), .. } = &bad.result else { panic!("{bad:?}") };
    assert_eq!(errors["password"], "Wrong password");
    assert_eq!(i18n["errors"]["password"], "flows.shelly.auth_failed");
    assert_eq!(schema["properties"]["username"]["default"], "ann");
    assert!(schema["properties"]["password"].get("default").is_none(), "secrets are not sent back");

    // Back: the address form with what was typed, no errors; the context is rolled back too.
    let b = fm.step(&v.flow_id, back()).await.unwrap();
    assert_eq!((b.step, b.can_go_back), (Some(2), true));
    let FlowResult::Form { step_id, schema, errors, .. } = &b.result else { panic!("{b:?}") };
    assert_eq!(
        (step_id.as_str(), &schema["properties"]["host"]["default"], &schema["properties"]["name"]["default"]),
        ("address", &json!("10.0.0.5"), &json!("Box"))
    );
    assert!(errors.is_empty());
    // A different address this time: the entry gets data from every step.
    fm.step(&v.flow_id, input(json!({ "host": "10.0.0.6" }))).await.unwrap();
    let done = fm.step(&v.flow_id, input(json!({ "username": "ann", "password": "pw" }))).await.unwrap();
    assert!(done.step.is_none() && !done.can_go_back);
    let e = done.entry.unwrap().entry;
    assert_eq!((e.options["host"].as_str(), e.options["username"].as_str()), (Some("10.0.0.6"), Some("ann")));
    assert_eq!(im.entries().len(), 1);

    // Abort from a menu option; cancel in the middle.
    let v = fm.start("wizard", "user", Map::new()).await.unwrap();
    let ab = fm.step(&v.flow_id, pick("other")).await.unwrap();
    assert!(matches!(&ab.result, FlowResult::Abort { reason, .. } if reason == "not_supported"));
    assert!(fm.get(&v.flow_id).await.is_err());
    let v = fm.start("wizard", "user", Map::new()).await.unwrap();
    fm.step(&v.flow_id, pick("manual")).await.unwrap();
    assert!(fm.abort(&v.flow_id).await);
    assert!(fm.step(&v.flow_id, back()).await.is_err());

    // No way back past a progress step (side effects); the wire shape.
    let v = fm.start("multi", "user", Map::new()).await.unwrap();
    fm.step(&v.flow_id, pick("wait")).await.unwrap();
    let mut cur = fm.get(&v.flow_id).await.unwrap();
    for _ in 0..100 {
        if matches!(cur.result, FlowResult::Form { .. }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        cur = fm.get(&v.flow_id).await.unwrap();
    }
    assert!(!cur.can_go_back && cur.step == Some(2), "{cur:?}");
    let w = serde_json::to_value(&cur).unwrap();
    assert_eq!((w["type"].as_str(), w["step"].as_u64(), w.get("can_go_back")), (Some("form"), Some(2), None));
}

#[test]
fn step_titles_and_totals_validate() {
    let r: FlowResult = serde_json::from_value(json!({ "type": "form", "step_id": "a", "title": "Pick", "total_steps": 2, "last_step": true })).unwrap();
    assert!(r.validate().is_ok());
    assert!(matches!(&r, FlowResult::Form { title: Some(t), total_steps: Some(2), .. } if t == "Pick"));
    let r: FlowResult = serde_json::from_value(json!({ "type": "menu", "step_id": "a", "options": { "y": "Why", "x": "Ex" } })).unwrap();
    assert!(matches!(&r, FlowResult::Menu { options, .. } if options.len() == 2 && options[0].id == "x" && options[1].label == "Why"), "{r:?}");
    let r: FlowResult = serde_json::from_value(json!({ "type": "menu", "step_id": "a", "options": ["x"], "total_steps": 0 })).unwrap();
    assert!(r.validate().is_err());
    let r: FlowResult = serde_json::from_value(json!({ "type": "form", "step_id": "a", "title": "x".repeat(201) })).unwrap();
    assert!(r.validate().is_err());
}
