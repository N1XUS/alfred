use super::*;

#[test]
fn entity_config_serializes_minimal() {
    let v = serde_json::to_value(EntityConfig::new("switch", "a", "A")).unwrap();
    assert_eq!(
        v,
        json!({ "domain": "switch", "unique_id": "a", "name": "A" })
    );
    let v = serde_json::to_value(
        EntityConfig::new("sensor", "t", "T")
            .attr("unit_of_measurement", "°C")
            .state("1"),
    )
    .unwrap();
    assert_eq!(v["attributes"]["unit_of_measurement"], "°C");
    assert_eq!(v["state"], "1");
}

#[test]
fn entity_config_v2_fields() {
    let v = serde_json::to_value(
        EntityConfig::new("sensor", "t", "Temperature")
            .entry("e1")
            .device_class("temperature")
            .unit("°C")
            .state_class("measurement")
            .category("diagnostic")
            .has_entity_name()
            .device(Device { connections: vec![("mac".into(), "aa:bb".into())], suggested_area: Some("Garage".into()), ..Device::new("d1", "Box") }),
    )
    .unwrap();
    assert_eq!(v["entry_id"], "e1");
    assert_eq!((v["device_class"].as_str(), v["unit_of_measurement"].as_str()), (Some("temperature"), Some("°C")));
    assert_eq!((v["state_class"].as_str(), v["entity_category"].as_str()), (Some("measurement"), Some("diagnostic")));
    assert_eq!(v["has_entity_name"], true);
    assert_eq!(v["device"]["connections"], json!([["mac", "aa:bb"]]));
    assert_eq!(v["device"]["suggested_area"], "Garage");
    assert!(v.get("attributes").is_none());
}

fn take_out(p: &Plugin) -> mpsc::UnboundedReceiver<Out> {
    p.inner.out_rx.lock().unwrap_or_else(PoisonError::into_inner).take().unwrap()
}

async fn next_json(rx: &mut mpsc::UnboundedReceiver<Out>) -> Value {
    loop {
        match tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap() {
            Out::Line(l) => return serde_json::from_str(&l).unwrap(),
            Out::Flush(tx) => {
                let _ = tx.send(());
            }
        }
    }
}

#[tokio::test]
async fn v2_entries_flows_and_diagnostics() {
    let p = Plugin::new();
    let mut rx = take_out(&p);
    p.on_setup_entry(|e| async move {
        if e.get::<String>("host").as_deref() == Some("bad") {
            anyhow::bail!("cannot reach bad");
        }
        Ok(())
    });
    p.on_flow(|f| async move {
        Ok(match (f.step_id.as_str(), &f.input) {
            ("user", None) => FlowResult::form("user", json!({"type": "object"})),
            ("user", Some(i)) => {
                f.context.lock().unwrap_or_else(PoisonError::into_inner).insert("host".into(), i["host"].clone());
                FlowResult::menu("user", [("go", "Go on"), ("stop", "Stop")]).title("How next").total_steps(2)
            }
            ("go", _) => {
                let host = f.context.lock().unwrap_or_else(PoisonError::into_inner)["host"].clone();
                FlowResult::create("Box", json!({ "host": host }))
            }
            _ => FlowResult::abort("unknown"),
        })
    });
    p.on_diagnostics(|e| async move { Ok(json!({ "entry": e.map(|e| e.title) })) });
    let mut init = None::<fn(Plugin, Value) -> std::future::Ready<anyhow::Result<()>>>;
    let mut send = |v: Value| p.handle_line(&v.to_string(), &mut init);

    send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"api": 2}}));
    next_json(&mut rx).await;
    assert_eq!(p.hub_api(), 2);
    send(json!({"jsonrpc": "2.0", "id": 2, "method": "setup_entry", "params": {"entry_id": "e1", "title": "One", "options": {"host": "h"}}}));
    assert_eq!(next_json(&mut rx).await["result"], json!({}));
    assert_eq!(p.entries().len(), 1);
    send(json!({"jsonrpc": "2.0", "id": 3, "method": "setup_entry", "params": {"entry_id": "e2", "title": "Two", "options": {"host": "bad"}}}));
    assert!(next_json(&mut rx).await["error"]["message"].as_str().unwrap().contains("cannot reach bad"));
    assert_eq!(p.entries().len(), 1, "failed entries are not kept");

    send(json!({"jsonrpc": "2.0", "id": 4, "method": "flow_start", "params": {"flow_id": "f1", "source": "user"}}));
    assert_eq!(next_json(&mut rx).await["result"]["type"], "form");
    send(json!({"jsonrpc": "2.0", "id": 5, "method": "flow_step", "params": {"flow_id": "f1", "step_id": "user", "input": {"host": "10.0.0.9"}}}));
    assert_eq!(
        next_json(&mut rx).await["result"],
        json!({"type": "menu", "step_id": "user", "options": [{"id": "go", "label": "Go on"}, {"id": "stop", "label": "Stop"}], "title": "How next", "total_steps": 2})
    );
    send(json!({"jsonrpc": "2.0", "id": 6, "method": "flow_step", "params": {"flow_id": "f1", "step_id": "go", "input": null}}));
    let r = next_json(&mut rx).await;
    assert_eq!(r["result"], json!({"type": "create_entry", "title": "Box", "data": {"host": "10.0.0.9"}}));
    send(json!({"jsonrpc": "2.0", "id": 7, "method": "flow_step", "params": {"flow_id": "f1", "step_id": "go"}}));
    assert_eq!(next_json(&mut rx).await["error"]["code"], INVALID_PARAMS, "finished flows are forgotten");

    send(json!({"jsonrpc": "2.0", "id": 8, "method": "diagnostics", "params": {"entry_id": "e1"}}));
    assert_eq!(next_json(&mut rx).await["result"], json!({"entry": "One"}));
    send(json!({"jsonrpc": "2.0", "id": 9, "method": "unload_entry", "params": {"entry_id": "e1"}}));
    next_json(&mut rx).await;
    assert!(p.entries().is_empty());
}

#[tokio::test]
async fn entry_flows_and_oauth_tokens() {
    let p = Plugin::new();
    let mut rx = take_out(&p);
    p.on_flow(|f| async move {
        let title = f.entry.as_ref().map(|e| e.title.clone()).unwrap_or_default();
        Ok(match (f.source.as_str(), f.step_id.as_str()) {
            ("reconfigure", "reconfigure") => FlowResult::create(title, json!({ "host": "new" })),
            (s, st) => FlowResult::abort(format!("{s}/{st}")),
        })
    });
    let mut init = None::<fn(Plugin, Value) -> std::future::Ready<anyhow::Result<()>>>;
    p.handle_line(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"api": 2}}).to_string(), &mut init);
    next_json(&mut rx).await;
    let entry = json!({"entry_id": "e1", "title": "Box", "options": {"host": "old"}});
    p.handle_line(&json!({"jsonrpc": "2.0", "id": 2, "method": "flow_start", "params": {"flow_id": "f1", "source": "reconfigure", "step_id": "reconfigure", "entry": entry}}).to_string(), &mut init);
    assert_eq!(next_json(&mut rx).await["result"], json!({"type": "create_entry", "title": "Box", "data": {"host": "new"}}));
    // Older hubs send no step_id: `user`.
    p.handle_line(&json!({"jsonrpc": "2.0", "id": 3, "method": "flow_start", "params": {"flow_id": "f2", "source": "user"}}).to_string(), &mut init);
    assert_eq!(next_json(&mut rx).await["result"]["reason"], "user/user");

    // Token requests: entry (forced refresh) and flow; only the access token comes back.
    let q = p.clone();
    let t = tokio::spawn(async move { q.oauth2_token("e1", true).await });
    let req = next_json(&mut rx).await;
    assert_eq!((req["method"].as_str(), &req["params"]), (Some("oauth2_token"), &json!({"entry_id": "e1", "force_refresh": true})));
    p.handle_line(&json!({"jsonrpc": "2.0", "id": req["id"], "result": {"access_token": "a1", "token_type": "Bearer", "expires_at": 9}}).to_string(), &mut init);
    assert_eq!(t.await.unwrap().unwrap(), "a1");
    let q = p.clone();
    let flow = Flow { flow_id: "f9".into(), source: "user".into(), step_id: "user".into(), input: None, discovery: Map::new(), entries: vec![], context: Default::default(), entry: None };
    let t = tokio::spawn(async move { q.flow_oauth2_token(&flow).await });
    let req = next_json(&mut rx).await;
    assert_eq!(req["params"], json!({"flow_id": "f9"}));
    p.handle_line(&json!({"jsonrpc": "2.0", "id": req["id"], "error": {"code": -32000, "message": "flow f9 has no sign-in (yet)"}}).to_string(), &mut init);
    assert!(t.await.unwrap().unwrap_err().to_string().contains("no sign-in"));
    let q = p.clone();
    let t = tokio::spawn(async move { q.request_reauth("e1", "401 from cloud").await });
    let req = next_json(&mut rx).await;
    assert_eq!((req["method"].as_str(), &req["params"]), (Some("request_reauth"), &json!({"entry_id": "e1", "message": "401 from cloud"})));
    p.handle_line(&json!({"jsonrpc": "2.0", "id": req["id"], "result": {}}).to_string(), &mut init);
    t.await.unwrap().unwrap();
    assert!(auth_failed("bad key").to_string().starts_with("reauth required"));
}

#[test]
fn flow_results_wire_shape() {
    assert_eq!(
        serde_json::to_value(FlowResult::form("user", json!({})).error("base", "nope").describe("hi")).unwrap(),
        json!({"type": "form", "step_id": "user", "schema": {}, "errors": {"base": "nope"}, "description": "hi"})
    );
    assert_eq!(serde_json::to_value(FlowResult::abort("x")).unwrap(), json!({"type": "abort", "reason": "x"}));
    // Multi-step: last step, title, total steps; menus from ids or (id, label).
    assert_eq!(
        serde_json::to_value(FlowResult::form("creds", json!({})).last_step().title("Sign in").total_steps(3)).unwrap(),
        json!({"type": "form", "step_id": "creds", "schema": {}, "last_step": true, "title": "Sign in", "total_steps": 3})
    );
    assert_eq!(serde_json::to_value(FlowResult::menu("m", ["a"]).describe("Pick")).unwrap(), json!({"type": "menu", "step_id": "m", "options": [{"id": "a", "label": "a"}], "description": "Pick"}));
    let r: FlowResult = serde_json::from_value(json!({"type": "menu", "step_id": "m", "options": ["a", {"id": "b", "label": "Bee"}, {"id": "c"}]})).unwrap();
    assert_eq!(r, FlowResult::menu("m", [("a", "a"), ("b", "Bee"), ("c", "c")]));
}

#[test]
fn service_desc_name() {
    assert_eq!(ServiceDesc::new("x", "set_hvac_mode").name, "Set hvac mode");
}

#[tokio::test]
async fn dispatch_and_announce() {
    let p = Plugin::new();
    p.on_service("switch", "turn_on", |c| async move {
        Ok(json!({ "ids": c.entity_ids }))
    });
    p.on_service("demo", "*", |c| async move { Ok(c.service) });
    let r = p
        .dispatch_service(
            json!({ "domain": "switch", "service": "turn_on", "entity_ids": ["switch.a"] }),
        )
        .await
        .unwrap();
    assert_eq!(r, json!({ "ids": ["switch.a"] }));
    let r = p
        .dispatch_service(json!({ "domain": "demo", "service": "zap" }))
        .await
        .unwrap();
    assert_eq!(r, json!("zap"));
    let e = p
        .dispatch_service(json!({ "domain": "nope", "service": "x" }))
        .await
        .unwrap_err();
    assert_eq!(e.downcast::<RpcError>().unwrap().code, METHOD_NOT_FOUND);
    // Entity-domain and wildcard services are not announced.
    assert!(p
        .inner
        .services
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .all(|e| !e.announce));
}
