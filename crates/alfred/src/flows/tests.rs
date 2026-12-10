use super::*;
use crate::integrations::{Meta, SetupCtx};
use async_trait::async_trait;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn input(v: Value) -> StepInput {
    StepInput { input: Some(obj(v)), next_step_id: None }
}

fn pick(id: &str) -> StepInput {
    StepInput { input: None, next_step_id: Some(id.into()) }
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
            ("user", None) => FlowResult::Menu { step_id: "user".into(), options: vec![MenuOption { id: "wait".into(), label: "Wait".into() }, MenuOption { id: "web".into(), label: "Web".into() }, MenuOption { id: "boom".into(), label: "Boom".into() }, MenuOption { id: "bad".into(), label: "Bad".into() }], description: None },
            ("wait", _) => {
                let n = ctx.context.get("n").and_then(Value::as_u64).unwrap_or(0) + 1;
                ctx.context.insert("n".into(), json!(n));
                if n < 3 {
                    FlowResult::Progress { step_id: "wait".into(), progress_action: "pairing".into(), description: None }
                } else {
                    FlowResult::form("confirm", json!({ "type": "object", "properties": {} })).last_step()
                }
            }
            ("confirm", Some(_)) => FlowResult::create("Waited", obj(json!({ "n": ctx.context["n"] }))),
            ("web", None) => FlowResult::External { step_id: "web".into(), url: "https://example.invalid/consent".into(), description: None },
            ("web", Some(i)) if i.get("code").and_then(Value::as_str) == Some("ok") => FlowResult::create("Web", i),
            ("web", Some(_)) => FlowResult::abort("denied"),
            ("boom", _) => bail!("device exploded"),
            ("bad", _) => FlowResult::External { step_id: "bad".into(), url: "javascript:alert(1)".into(), description: None },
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
        Some(crate::integrations::oauth2::Spec { authorize_url: "https://example.invalid/a".into(), token_url: "https://example.invalid/t".into(), ..Default::default() })
    }
    async fn setup(&self, _ctx: &mut SetupCtx) -> Result<()> {
        Ok(())
    }
}

fn manager() -> (Arc<FlowManager>, Arc<IntegrationManager>, tempfile::TempDir) {
    let (s, d) = crate::core::storage::Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    let im = IntegrationManager::with_integrations(hub.clone(), vec![Arc::new(Plain), Arc::new(Multi), Arc::new(Cloud)]);
    (FlowManager::new(im.clone(), PluginManager::new(hub)), im, d)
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
    assert!(matches!(&boom.result, FlowResult::Abort { reason, description: Some(d) } if reason == "flow_error" && d.contains("exploded")), "{boom:?}");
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
    assert_eq!(r, FlowResult::Menu { step_id: "m".into(), options: vec![MenuOption { id: "a".into(), label: "a".into() }, MenuOption { id: "b".into(), label: "Bee".into() }], description: None });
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
