//! Admin configuration tools: automations/scripts/scenes, blueprints, integrations,
//! discovery, helpers, areas/floors/labels, entity registry, dashboards, users/tokens,
//! backups, system, undo. Every write snapshots state for undo first.

use super::undo::Snapshot;
use super::{obj_arg, str_arg, CallOpts, Grant, Level, Toolbox};
use crate::api::REDACTED;
use crate::automation::blueprint::{self, UseBlueprint};
use crate::automation::{Automation, Scene, Script};
use crate::core::Context;
use anyhow::{anyhow, bail, Result};
use chrono::Utc;
use serde_json::{json, Map, Value};
use std::sync::Arc;

fn changed(t: &Toolbox, grant: &Grant, tool: &str, summary: String, snap: Snapshot) -> String {
    t.undo.push(grant.user_id.clone(), tool, summary, snap)
}

fn config_hint(mut v: Value, summary: &str, undo_id: Option<&str>) -> Value {
    let hint = json!({ "kind": "config_changed", "summary": summary, "undo_id": undo_id });
    if let Some(o) = v.as_object_mut() {
        o.insert("ui_hint".into(), hint);
        o.insert("undo_id".into(), json!(undo_id));
    }
    v
}

fn use_blueprint_arg(args: &Value) -> Result<Option<UseBlueprint>> {
    let path = str_arg(args, "path").ok_or_else(|| anyhow!("path required"))?;
    Ok(Some(UseBlueprint { path, input: obj_arg(args, "input") }))
}

/// `use_blueprint` with domain automation (the default): the automation to save.
fn blueprint_automation(args: &Value) -> Result<Option<Automation>> {
    if str_arg(args, "domain").is_some_and(|d| d != "automation") {
        return Ok(None);
    }
    let s = |k: &str| str_arg(args, k).unwrap_or_default();
    Ok(Some(Automation {
        id: s("id"),
        alias: s("alias"),
        description: String::new(),
        enabled: true,
        mode: Default::default(),
        max: None,
        max_exceeded: None,
        triggers: vec![],
        conditions: vec![],
        actions: vec![],
        variables: Default::default(),
        trigger_variables: Default::default(),
        last_triggered: None,
        use_blueprint: use_blueprint_arg(args)?,
        recovery: Default::default(),
    }))
}

/// `use_blueprint` with domain script: the script to save.
fn blueprint_script(args: &Value) -> Result<Script> {
    let s = |k: &str| str_arg(args, k).unwrap_or_default();
    Ok(Script {
        id: s("id"),
        alias: s("alias"),
        icon: None,
        description: String::new(),
        mode: Default::default(),
        max: None,
        max_exceeded: None,
        sequence: vec![],
        fields: Default::default(),
        use_blueprint: use_blueprint_arg(args)?,
    })
}

/// Actions a `create_automation` / `save_script` / `use_blueprint` call would
/// store, resolved (blueprint inputs applied). `None` when the definition does
/// not parse or resolve: the call then fails without saving anything.
pub(super) fn planned_actions(engine: &crate::automation::Engine, name: &str, args: &Value) -> Option<Vec<Value>> {
    match name {
        "create_automation" => engine.resolve(&parse_def::<Automation>(args, "automation").ok()?).ok().map(|a| a.actions),
        "save_script" => engine.resolve_script(&parse_def::<Script>(args, "script").ok()?).ok().map(|s| s.sequence),
        "use_blueprint" => match blueprint_automation(args).ok()? {
            Some(a) => engine.resolve(&a).ok().map(|a| a.actions),
            None => engine.resolve_script(&blueprint_script(args).ok()?).ok().map(|s| s.sequence),
        },
        _ => None,
    }
}

/// Parse an automation/script from `key` (object) or `yaml` (text).
fn parse_def<T: serde::de::DeserializeOwned>(args: &Value, key: &str) -> Result<T> {
    if let Some(v) = args.get(key).filter(|v| v.is_object()) {
        return Ok(serde_json::from_value(v.clone())?);
    }
    if let Some(y) = str_arg(args, "yaml") {
        let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(&y)?;
        return Ok(serde_json::from_value(serde_json::to_value(v)?)?);
    }
    bail!("{key} (object) or yaml (text) required")
}

fn redacted_entry(im: &crate::integrations::IntegrationManager, e: &crate::integrations::ConfigEntry) -> Value {
    let mut st = im.entry_status(e);
    let schema = im.get(&e.domain).map(|i| i.config_schema());
    crate::api::redact_options(&mut st.entry.options, schema.as_ref());
    json!(st)
}

/// Helper integrations: `helpers` (input_* / counter types) + helpers_ext domains.
fn helper_domains() -> Vec<String> {
    crate::integrations::helpers_ext::all().iter().map(|i| i.domain().to_owned()).filter(|d| d != "update").collect()
}

const INPUT_TYPES: &[&str] = &["input_boolean", "input_number", "input_select", "input_text", "input_button", "input_datetime", "counter"];

/// Create an entry and wait for setup (pairing) with progress; returns the status.
async fn create_and_wait(t: &Toolbox, domain: &str, title: &str, options: Map<String, Value>, wait: u64, opts: &CallOpts) -> Result<Value> {
    let im = t.ext()?.integrations.clone();
    let (d, ti) = (domain.to_owned(), title.to_owned());
    let task = tokio::spawn(async move { im.create_entry(&d, &ti, options).await });
    let started = std::time::Instant::now();
    let mut task = task;
    loop {
        tokio::select! {
            r = &mut task => {
                let e = r.map_err(|e| anyhow!("setup task failed: {e}"))??;
                let im = &t.ext()?.integrations;
                return Ok(json!({ "status": "created", "entry": redacted_entry(im, &e) }));
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                let el = started.elapsed().as_secs();
                if let Some(p) = &opts.progress {
                    p(el as f64, Some(wait as f64), format!("Setting up {domain}… if the device shows a pairing prompt, accept it now ({el} s)"));
                }
                if el >= wait {
                    return Ok(json!({ "status": "pending", "message": format!("{domain} setup is still running (waiting for pairing?). It continues in the background; check list_integrations in a minute.") }));
                }
            }
        }
    }
}

fn merge_options(cur: &Map<String, Value>, patch: Map<String, Value>) -> Map<String, Value> {
    let mut out = cur.clone();
    for (k, v) in patch {
        // Redacted values echoed back by an agent keep the stored secret.
        if v.as_str() == Some(REDACTED) {
            continue;
        }
        if v.is_null() {
            out.remove(&k);
        } else {
            out.insert(k, v);
        }
    }
    out
}

fn redact_log(s: &str) -> String {
    crate::diagnostics::redact_text(s)
}

pub async fn run(t: &Arc<Toolbox>, grant: &Grant, name: &str, args: &Value, ctx: &Context, opts: &CallOpts) -> Result<Value> {
    let hub = &t.hub;
    let engine = &t.engine;
    let s = |k: &str| str_arg(args, k);
    let b = |k: &str| args.get(k).and_then(Value::as_bool);
    match name {
        // ------------------------------------------------------------ automations
        "create_automation" => {
            let mut a: Automation = parse_def(args, "automation")?;
            crate::automation::webhook::fill_new(engine, &mut a);
            let resolved = engine.resolve(&a)?;
            crate::automation::model::validate(&resolved)?;
            crate::automation::check::automation(hub, &resolved.triggers, &resolved.conditions, &resolved.actions)?;
            if b("dry_run") == Some(true) {
                return Ok(json!({ "valid": true, "automation": resolved }));
            }
            let before = (!a.id.is_empty()).then(|| engine.get(&a.id)).flatten();
            let saved = engine.save(a)?;
            let created = before.is_none();
            let summary = format!("{} automation \"{}\"", if created { "Created" } else { "Updated" }, saved.alias);
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Automation { id: saved.id.clone(), before });
            let mut out = json!({ "saved": saved.id, "alias": saved.alias, "created": created, "undo_id": undo, "summary": summary,
                "ui_hint": { "kind": "automation_saved", "id": saved.id, "alias": saved.alias, "created": created, "undo_id": undo } });
            let hooks: Vec<&Value> = saved.triggers.iter().filter_map(|t| t.get("webhook_id")).collect();
            if !hooks.is_empty() {
                out["webhook_ids"] = json!(hooks);
            }
            Ok(out)
        }
        "set_automation_enabled" => {
            let id = s("id").unwrap_or_default();
            let before = engine.get(&id);
            let a = engine.set_enabled(&id, b("enabled").unwrap_or(true))?;
            let summary = format!("{} automation \"{}\"", if a.enabled { "Enabled" } else { "Disabled" }, a.alias);
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Automation { id: a.id.clone(), before });
            Ok(config_hint(json!({ "id": a.id, "enabled": a.enabled }), &summary, Some(&undo)))
        }
        "take_control_heating_behaviour" => {
            let id = s("id").ok_or_else(|| anyhow!("id is required"))?;
            let rt = crate::integrations::heating::runtime().ok_or_else(|| anyhow!("heating is not set up"))?;
            if b("dry_run") == Some(true) {
                return crate::integrations::heating::services::take_control_plan(&rt, &id);
            }
            let r = crate::integrations::heating::services::take_control(&rt, engine, &id)?;
            let n = r["automations"].as_array().map_or(0, Vec::len);
            let summary = format!("Took control of heating \"{id}\": {n} automation(s) created, built-in turned off");
            Ok(config_hint(r, &summary, None))
        }
        "delete_automation" => {
            let id = s("id").unwrap_or_default();
            let before = engine.get(&id).ok_or_else(|| anyhow!("automation not found"))?;
            engine.delete(&id)?;
            let summary = format!("Deleted automation \"{}\"", before.alias);
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Automation { id: id.clone(), before: Some(before) });
            Ok(config_hint(json!({ "deleted": id }), &summary, Some(&undo)))
        }
        "trigger_automation" => {
            let id = s("id").unwrap_or_default();
            engine.get(&id).ok_or_else(|| anyhow!("automation not found"))?;
            engine.trigger_by(&id, json!({ "platform": null, "description": "agent" }), ctx.clone(), b("check_conditions") != Some(true), grant.actor())?;
            Ok(json!({ "triggered": id }))
        }
        "automation_traces" => {
            let id = s("id").unwrap_or_default();
            let n = args.get("limit").and_then(Value::as_u64).unwrap_or(5).min(20) as usize;
            Ok(json!(engine.traces(&id).into_iter().take(n).collect::<Vec<_>>()))
        }
        "save_script" => {
            let sc: Script = parse_def(args, "script")?;
            let resolved = engine.resolve_script(&sc)?;
            crate::automation::model::validate_actions(&resolved.sequence, "step")?;
            crate::automation::check::script(hub, &resolved.sequence)?;
            if b("dry_run") == Some(true) {
                return Ok(json!({ "valid": true, "script": resolved }));
            }
            let id = crate::core::slugify(if sc.id.is_empty() {
                if sc.alias.is_empty() {
                    "script"
                } else {
                    &sc.alias
                }
            } else {
                &sc.id
            });
            let before = engine.scripts().into_iter().find(|x| x.id == id);
            let saved = engine.save_script(sc)?;
            let summary = format!("{} script \"{}\"", if before.is_none() { "Created" } else { "Updated" }, saved.alias);
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Script { id: saved.id.clone(), before });
            Ok(config_hint(json!({ "saved": saved.id, "alias": saved.alias }), &summary, Some(&undo)))
        }
        "delete_script" => {
            let id = s("id").unwrap_or_default();
            let before = engine.scripts().into_iter().find(|x| x.id == id).ok_or_else(|| anyhow!("script not found"))?;
            engine.delete_script(&id)?;
            let summary = format!("Deleted script \"{}\"", before.alias);
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Script { id: id.clone(), before: Some(before) });
            Ok(config_hint(json!({ "deleted": id }), &summary, Some(&undo)))
        }
        "save_scene" => {
            let sc = if let Some(ids) = args.get("snapshot_entities").and_then(Value::as_array) {
                let ids: Vec<String> = ids.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
                let nm = s("name").ok_or_else(|| anyhow!("name required"))?;
                let id = crate::core::slugify(&nm);
                let before = engine.scenes().into_iter().find(|x| x.id == id);
                let sc = engine.snapshot_scene(&id, &nm, &ids)?;
                let summary = format!("Captured scene \"{}\" ({} entities)", sc.name, sc.entities.len());
                let undo = changed(t, grant, name, summary.clone(), Snapshot::Scene { id: sc.id.clone(), before });
                return Ok(config_hint(json!({ "saved": sc.id }), &summary, Some(&undo)));
            } else {
                serde_json::from_value::<Scene>(args.get("scene").cloned().ok_or_else(|| anyhow!("scene or snapshot_entities required"))?)?
            };
            let id = crate::core::slugify(if sc.id.is_empty() { &sc.name } else { &sc.id });
            let before = engine.scenes().into_iter().find(|x| x.id == id);
            let saved = engine.save_scene(sc)?;
            let summary = format!("{} scene \"{}\"", if before.is_none() { "Created" } else { "Updated" }, saved.name);
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Scene { id: saved.id.clone(), before });
            Ok(config_hint(json!({ "saved": saved.id }), &summary, Some(&undo)))
        }
        "delete_scene" => {
            let id = s("id").unwrap_or_default();
            let before = engine.scenes().into_iter().find(|x| x.id == id).ok_or_else(|| anyhow!("scene not found"))?;
            engine.delete_scene(&id)?;
            let summary = format!("Deleted scene \"{}\"", before.name);
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Scene { id: id.clone(), before: Some(before) });
            Ok(config_hint(json!({ "deleted": id }), &summary, Some(&undo)))
        }
        // -------------------------------------------------------------- blueprints
        "list_blueprints" => Ok(json!(engine.blueprints.list(s("domain").as_deref()).iter().map(|b| b.details()).collect::<Vec<_>>())),
        "import_blueprint" => {
            let allow_private = t.ext()?.allow_private_blueprints;
            let bp = match (s("url"), s("yaml")) {
                (Some(url), None) => blueprint::fetch_blueprint(&url, s("path").as_deref(), allow_private).await?,
                (None, Some(yaml)) => {
                    let probe = blueprint::parse(&yaml, "custom/probe.yaml")?;
                    let path = s("path").unwrap_or_else(|| blueprint::suggested_path(&probe.name, probe.author.as_deref()));
                    blueprint::parse(&yaml, &path)?
                }
                _ => bail!("give either url or yaml"),
            };
            if b("dry_run") == Some(true) {
                return Ok(json!({ "blueprint": bp.details(), "saved": false }));
            }
            let saved = engine.blueprints.save(&bp, b("overwrite") == Some(true))?;
            let errors = engine.reload_blueprint_users(&saved.domain, &saved.path);
            Ok(config_hint(
                json!({ "blueprint": saved.details(), "saved": true, "errors": errors }),
                &format!("Imported blueprint {}/{}", saved.domain, saved.path),
                None,
            ))
        }
        "use_blueprint" => {
            if let Some(a) = blueprint_automation(args)? {
                let r = engine.resolve(&a)?;
                crate::automation::model::validate(&r)?;
                if b("dry_run") == Some(true) {
                    return Ok(json!({ "valid": true, "resolved": r }));
                }
                let mut args2 = args.clone();
                args2["automation"] = serde_json::to_value(&a)?;
                Box::pin(run(t, grant, "create_automation", &args2, ctx, opts)).await
            } else {
                let sc = blueprint_script(args)?;
                let r = engine.resolve_script(&sc)?;
                crate::automation::model::validate_actions(&r.sequence, "step")?;
                if b("dry_run") == Some(true) {
                    return Ok(json!({ "valid": true, "resolved": r }));
                }
                let mut args2 = args.clone();
                args2["script"] = serde_json::to_value(&sc)?;
                Box::pin(run(t, grant, "save_script", &args2, ctx, opts)).await
            }
        }
        // ------------------------------------------------------------ integrations
        "list_integrations" => {
            let im = &t.ext()?.integrations;
            let entries = im.entries();
            let q = s("query").map(|q| q.to_lowercase());
            let only = b("configured_only") == Some(true);
            let mut out = vec![];
            for i in im.list() {
                let es: Vec<Value> = entries.iter().filter(|e| e.domain == i.domain()).map(|e| redacted_entry(im, e)).collect();
                if only && es.is_empty() {
                    continue;
                }
                if q.as_deref().is_some_and(|q| !i.domain().contains(q) && !i.name().to_lowercase().contains(q) && !i.description().to_lowercase().contains(q))
                {
                    continue;
                }
                out.push(json!({ "domain": i.domain(), "name": i.name(), "description": i.description(), "single_instance": i.single_instance(), "scannable": i.can_scan(), "entries": es }));
            }
            for p in t.ext()?.plugins.list() {
                out.push(json!({ "domain": p.id, "name": p.name, "description": p.description, "kind": "plugin" }));
            }
            Ok(json!(out))
        }
        "describe_integration" => {
            let ext = t.ext()?;
            let d = s("domain").unwrap_or_default();
            let i = ext.integrations.get(&d).ok_or_else(|| anyhow!("unknown integration {d}"))?;
            let es: Vec<Value> = ext.integrations.entries().iter().filter(|e| e.domain == d).map(|e| redacted_entry(&ext.integrations, e)).collect();
            Ok(
                json!({ "domain": d, "name": i.name(), "description": i.description(), "config_schema": i.config_schema(), "single_instance": i.single_instance(), "scannable": i.can_scan(), "entries": es }),
            )
        }
        "add_integration" => {
            let d = s("domain").ok_or_else(|| anyhow!("domain required"))?;
            if crate::integrations::RUNS_CODE.contains(&d.as_str()) {
                bail!("{d} runs commands on the hub: only the owner sets it up, in the app");
            }
            let im = t.ext()?.integrations.clone();
            let i = im.get(&d).ok_or_else(|| anyhow!("unknown integration {d}"))?;
            let options = obj_arg(args, "options");
            crate::integrations::validate_options(&i.config_schema(), &options)?;
            let title = s("title").unwrap_or_else(|| i.name().to_owned());
            let wait = args.get("wait_seconds").and_then(Value::as_u64).unwrap_or(30).min(180);
            let before_ids: Vec<String> = im.entries().iter().map(|e| e.entry_id.clone()).collect();
            let r = create_and_wait(t, &d, &title, options, wait, opts).await?;
            let new_id = im.entries().into_iter().find(|e| !before_ids.contains(&e.entry_id)).map(|e| e.entry_id);
            let summary = format!("Added integration {} \"{title}\"", i.name());
            let undo = new_id.map(|id| changed(t, grant, name, summary.clone(), Snapshot::Entry { id, before: None }));
            Ok(config_hint(r, &summary, undo.as_deref()))
        }
        "update_integration" => {
            let im = t.ext()?.integrations.clone();
            let id = s("entry_id").unwrap_or_default();
            let before = im.entries().into_iter().find(|e| e.entry_id == id).ok_or_else(|| anyhow!("entry not found"))?;
            if crate::integrations::RUNS_CODE.contains(&before.domain.as_str()) {
                bail!("{} runs commands on the hub: only the owner changes it, in the app", before.domain);
            }
            let options = args.get("options").and_then(Value::as_object).cloned().map(|o| {
                let mut o = if b("replace") == Some(true) { merge_options(&Map::new(), o) } else { merge_options(&before.options, o) };
                // Redacted keys echoed back inside device lists keep the stored ones.
                crate::api::keep_nested_secrets(&mut o, &before.options);
                o
            });
            let e = im.update_entry(&id, s("title"), options, b("enabled")).await?;
            let summary = format!("Updated integration entry \"{}\"", e.title);
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Entry { id: id.clone(), before: Some(before) });
            Ok(config_hint(json!({ "entry": redacted_entry(&im, &e) }), &summary, Some(&undo)))
        }
        "remove_integration" => {
            let im = t.ext()?.integrations.clone();
            let id = s("entry_id").unwrap_or_default();
            let before = im.entries().into_iter().find(|e| e.entry_id == id).ok_or_else(|| anyhow!("entry not found"))?;
            im.delete_entry(&id).await?;
            let summary = format!("Removed integration entry \"{}\" ({})", before.title, before.domain);
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Entry { id: id.clone(), before: Some(before) });
            Ok(config_hint(json!({ "removed": id }), &summary, Some(&undo)))
        }
        "scan_integration" => {
            let d = s("domain").unwrap_or_default();
            let i = t.ext()?.integrations.get(&d).ok_or_else(|| anyhow!("unknown integration {d}"))?;
            if !i.can_scan() {
                bail!("{} has no network scan; use list_discovered", i.name());
            }
            if let Some(p) = &opts.progress {
                p(0.0, None, format!("Scanning the network for {}…", i.name()));
            }
            Ok(json!(i.scan().await?))
        }
        "list_discovered" => {
            let all = t.ext()?.discovery.list();
            let inc = b("include_ignored") == Some(true);
            Ok(json!(all.into_iter().filter(|x| inc || x.get("ignored") != Some(&json!(true))).collect::<Vec<_>>()))
        }
        "configure_discovered" => {
            let ext = t.ext()?;
            let id = s("id").ok_or_else(|| anyhow!("id required"))?;
            let flow = ext.discovery.flow(&id)?;
            let mut options = merge_options(&flow.options, obj_arg(args, "options"));
            if flow.kind == "plugin" {
                if b("dry_run") == Some(true) {
                    let mut shown = flow.clone();
                    crate::api::redact_options(&mut shown.options, ext.plugins.info(&flow.domain).and_then(|p| p.config_schema).as_ref());
                    return Ok(json!({ "flow": shown, "note": "plugin: options are applied with set_options" }));
                }
                ext.plugins.set_options(&flow.domain, std::mem::take(&mut options)).await?;
                return Ok(config_hint(json!({ "configured": flow.domain }), &format!("Configured plugin {}", flow.domain), None));
            }
            let schema = ext.integrations.get(&flow.domain).map(|i| i.config_schema());
            if b("dry_run") == Some(true) {
                let mut shown = options.clone();
                crate::api::redact_options(&mut shown, schema.as_ref());
                return Ok(json!({ "domain": flow.domain, "title": flow.title, "options": shown, "entry_id": flow.entry_id, "config_schema": schema }));
            }
            if let Some(entry_id) = flow.entry_id {
                let mut a = json!({ "entry_id": entry_id, "options": options, "replace": true });
                a["title"] = json!(s("title"));
                return Box::pin(run(t, grant, "update_integration", &a, ctx, opts)).await;
            }
            let a = json!({ "domain": flow.domain, "title": s("title").unwrap_or(flow.title), "options": options, "wait_seconds": args.get("wait_seconds") });
            Box::pin(run(t, grant, "add_integration", &a, ctx, opts)).await
        }
        "ignore_discovered" => {
            let d = &t.ext()?.discovery;
            let id = s("id").unwrap_or_default();
            if b("ignore") == Some(false) {
                d.unignore(&id)?;
            } else {
                d.ignore(&id)?;
            }
            Ok(json!({ "id": id, "ignored": b("ignore") != Some(false) }))
        }
        // ----------------------------------------------------------------- helpers
        "list_helpers" => {
            let im = &t.ext()?.integrations;
            let doms = helper_domains();
            let with_schema = b("include_schemas") == Some(true);
            let mut types = vec![];
            let base_schema = im.get("helpers").map(|i| i.config_schema());
            for ty in INPUT_TYPES {
                types.push(json!({ "type": ty, "integration": "helpers", "schema": if with_schema { base_schema.clone() } else { None } }));
            }
            for d in &doms {
                if let Some(i) = im.get(d) {
                    types.push(json!({ "type": d, "name": i.name(), "description": i.description(), "schema": if with_schema { Some(i.config_schema()) } else { None } }));
                }
            }
            let existing: Vec<Value> =
                im.entries().iter().filter(|e| e.domain == "helpers" || doms.contains(&e.domain)).map(|e| redacted_entry(im, e)).collect();
            Ok(json!({ "types": types, "helpers": existing, "note": "Pass include_schemas=true for option schemas." }))
        }
        "create_helper" => {
            let ty = s("type").ok_or_else(|| anyhow!("type required"))?;
            let nm = s("name").ok_or_else(|| anyhow!("name required"))?;
            let mut options = obj_arg(args, "options");
            let domain = if INPUT_TYPES.contains(&ty.as_str()) {
                options.insert("type".into(), json!(ty));
                options.insert("name".into(), json!(nm));
                "helpers".to_owned()
            } else if helper_domains().contains(&ty) {
                options.entry("name").or_insert(json!(nm));
                ty.clone()
            } else {
                bail!("unknown helper type {ty}; see list_helpers")
            };
            // Drop keys the schema doesn't know (the name may not be an option there).
            if let Some(i) = t.ext()?.integrations.get(&domain) {
                let schema = i.config_schema();
                if let Some(props) = schema.get("properties").and_then(Value::as_object) {
                    if schema.get("additionalProperties") == Some(&json!(false)) {
                        options.retain(|k, _| props.contains_key(k));
                    }
                }
            }
            let a = json!({ "domain": domain, "title": nm, "options": options, "wait_seconds": 10 });
            Box::pin(run(t, grant, "add_integration", &a, ctx, opts)).await
        }
        "update_helper" => {
            let mut a = json!({ "entry_id": s("entry_id"), "options": args.get("options").cloned().unwrap_or(json!({})) });
            if let Some(n) = s("name") {
                a["title"] = json!(n);
                a["options"]["name"] = json!(n);
            }
            Box::pin(run(t, grant, "update_integration", &a, ctx, opts)).await
        }
        "delete_helper" => {
            let im = t.ext()?.integrations.clone();
            let id = s("entry_id").unwrap_or_default();
            let before = im.entries().into_iter().find(|e| e.entry_id == id).ok_or_else(|| anyhow!("helper not found"))?;
            if !(before.domain == "helpers" || helper_domains().contains(&before.domain)) {
                bail!("{id} is not a helper; use remove_integration");
            }
            im.delete_entry(&id).await?;
            let summary = format!("Deleted helper \"{}\"", before.title);
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Entry { id: id.clone(), before: Some(before) });
            Ok(config_hint(json!({ "deleted": id }), &summary, Some(&undo)))
        }
        // ---------------------------------------------------------------- registry
        "manage_area" => {
            let action = s("action").unwrap_or_default();
            if let Some(f) = s("floor") {
                if !super::labels::floors(hub).iter().any(|x| x.id == f) {
                    bail!("unknown floor {f}; create it with manage_floor");
                }
            }
            match action.as_str() {
                "create" => {
                    let nm = s("name").ok_or_else(|| anyhow!("name required"))?;
                    let a = hub.registry.create_area(&nm, s("icon"), s("floor"));
                    let summary = format!("Created area \"{}\"", a.name);
                    let undo = changed(t, grant, name, summary.clone(), Snapshot::Area { id: a.id.clone(), before: None });
                    Ok(config_hint(json!(a), &summary, Some(&undo)))
                }
                "update" => {
                    let id = s("id").unwrap_or_default();
                    let before = hub.registry.area(&id).ok_or_else(|| anyhow!("area not found"))?;
                    let a = hub
                        .registry
                        .update_area(&id, |a| {
                            if let Some(n) = s("name") {
                                a.name = n;
                            }
                            if let Some(i) = s("icon") {
                                a.icon = Some(i);
                            }
                            if let Some(f) = s("floor") {
                                a.floor = Some(f);
                            }
                        })
                        .ok_or_else(|| anyhow!("area not found"))?;
                    let summary = format!("Updated area \"{}\"", a.name);
                    let undo = changed(t, grant, name, summary.clone(), Snapshot::Area { id, before: Some(before) });
                    Ok(config_hint(json!(a), &summary, Some(&undo)))
                }
                "delete" => {
                    let id = s("id").unwrap_or_default();
                    let before = hub.registry.area(&id).ok_or_else(|| anyhow!("area not found"))?;
                    hub.registry.delete_area(&id);
                    let summary = format!("Deleted area \"{}\"", before.name);
                    let undo = changed(t, grant, name, summary.clone(), Snapshot::Area { id: id.clone(), before: Some(before) });
                    Ok(config_hint(json!({ "deleted": id }), &summary, Some(&undo)))
                }
                _ => bail!("action must be create, update or delete"),
            }
        }
        "manage_floor" => {
            let before = super::labels::floors(hub);
            let r = super::labels::manage_floor(
                hub,
                &s("action").unwrap_or_default(),
                s("id").as_deref(),
                s("name").as_deref(),
                args.get("level").and_then(Value::as_i64),
            )?;
            let summary = format!("Floors: {} {}", s("action").unwrap_or_default(), s("name").or(s("id")).unwrap_or_default());
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Floors { before });
            Ok(config_hint(r, &summary, Some(&undo)))
        }
        "manage_label" => {
            let before = super::labels::labels(hub);
            let ents: Vec<String> = crate::core::value_to_list(args.get("entity_ids").unwrap_or(&Value::Null));
            let affected: Vec<String> = if matches!(s("action").as_deref(), Some("delete")) {
                hub.registry.entities().into_iter().map(|e| e.entity_id).collect()
            } else {
                ents.clone()
            };
            let ent_before: Vec<(String, Vec<String>)> = affected
                .iter()
                .map(|e| (e.clone(), super::labels::entity_labels(hub, e)))
                .filter(|(_, l)| !l.is_empty() || ents.contains(&String::new()) || true)
                .collect();
            let r = super::labels::manage_label(hub, &s("action").unwrap_or_default(), s("id").as_deref(), s("name").as_deref(), s("color").as_deref(), &ents)?;
            let summary = format!("Labels: {} {}", s("action").unwrap_or_default(), s("name").or(s("id")).unwrap_or_default());
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Labels { before, entities: ent_before });
            Ok(config_hint(r, &summary, Some(&undo)))
        }
        "update_entity" => {
            let id = s("entity_id").unwrap_or_default();
            if hub.registry.entity(&id).is_none() && hub.states.get(&id).is_none() {
                bail!("entity not found");
            }
            if hub.registry.entity(&id).is_none() {
                hub.registry.get_or_create_entity("api", None, &id, None, None);
            }
            let before = hub.registry.entity(&id);
            let options = match args.get("options").and_then(Value::as_object) {
                Some(p) => Some(crate::core::registry::merge_entity_options(&before.as_ref().map(|e| e.options.clone()).unwrap_or_default(), p.clone())?),
                None => None,
            };
            let opt_str = |k: &str| -> Option<Option<String>> { args.get(k).map(|v| v.as_str().map(str::to_owned).filter(|x| !x.is_empty())) };
            if let Some(Some(a)) = opt_str("area_id") {
                if hub.registry.area(&a).is_none() {
                    bail!("unknown area {a}");
                }
            }
            let e = hub
                .registry
                .update_entity(&id, |e| {
                    if let Some(o) = options {
                        e.options = o;
                    }
                    if let Some(n) = opt_str("name") {
                        e.name = n;
                    }
                    if let Some(i) = opt_str("icon") {
                        e.icon = i;
                    }
                    if let Some(a) = opt_str("area_id") {
                        e.area_id = a;
                    }
                    if let Some(h) = b("hidden") {
                        e.hidden = h;
                    }
                    if let Some(d) = b("disabled") {
                        e.disabled = d;
                    }
                    if let Some(a) = args.get("aliases").and_then(Value::as_array) {
                        e.aliases = a.iter().filter_map(|x| x.as_str()).map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect();
                    }
                })
                .ok_or_else(|| anyhow!("entity not found"))?;
            if let Some(l) = args.get("labels").and_then(Value::as_array) {
                super::labels::set_entity_labels(hub, &id, l.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())?;
            }
            hub.refresh_entity(&id);
            let summary = format!("Updated entity {id}");
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Entity { id: id.clone(), before });
            Ok(config_hint(json!({ "entity": hub.registry.entity(&id).unwrap_or(e) }), &summary, Some(&undo)))
        }
        "update_device" => {
            let id = s("device_id").unwrap_or_default();
            let before = hub.registry.device(&id).ok_or_else(|| anyhow!("device not found"))?;
            let area = args.get("area_id").map(|v| v.as_str().map(str::to_owned).filter(|x| !x.is_empty()));
            let d = hub
                .registry
                .update_device(&id, |d| {
                    if let Some(n) = s("name") {
                        d.rename(n);
                    }
                    if let Some(a) = area {
                        d.area_id = a;
                    }
                })
                .ok_or_else(|| anyhow!("device not found"))?;
            let summary = format!("Updated device \"{}\"", d.name);
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Device { id, before: Some(before) });
            Ok(config_hint(json!(d), &summary, Some(&undo)))
        }
        // -------------------------------------------------------------- dashboards
        "list_dashboards" => Ok(json!(hub.storage.scan::<Value>("dashboards/")?.into_iter().map(|(_, v)| v).collect::<Vec<_>>())),
        "save_dashboard" => {
            let id = s("id").ok_or_else(|| anyhow!("id required"))?;
            if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                bail!("dashboard id: letters, digits, _ and - only");
            }
            let key = format!("dashboards/{id}");
            let before: Option<Value> = hub.storage.get(&key)?;
            let mut d = match (args.get("dashboard").filter(|v| v.is_object()), args.get("add_cards").and_then(Value::as_array)) {
                (Some(d), _) => d.clone(),
                (None, Some(cards)) => {
                    let mut d = before.clone().unwrap_or_else(|| json!({ "title": id, "icon": null, "views": [{ "title": "Home", "cards": [] }] }));
                    append_cards(&mut d, cards, args.get("view"))?;
                    d
                }
                _ => bail!("dashboard or add_cards required"),
            };
            crate::core::dashboards::validate(&d)?;
            d["id"] = json!(id);
            hub.storage.set(&key, &d)?;
            let summary = format!("Saved dashboard \"{}\"", d.get("title").and_then(Value::as_str).unwrap_or(&id));
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Dashboard { id, before });
            Ok(config_hint(d, &summary, Some(&undo)))
        }
        "delete_dashboard" => {
            let id = s("id").unwrap_or_default();
            let key = format!("dashboards/{id}");
            let before: Option<Value> = hub.storage.get(&key)?;
            if before.is_none() {
                bail!("dashboard not found");
            }
            hub.storage.delete(&key)?;
            let summary = format!("Deleted dashboard {id}");
            let undo = changed(t, grant, name, summary.clone(), Snapshot::Dashboard { id: id.clone(), before });
            Ok(config_hint(json!({ "deleted": id }), &summary, Some(&undo)))
        }
        // --------------------------------------------------------------- users/tokens
        "list_users" => Ok(json!(t.ext()?.auth.users())),
        "list_tokens" => {
            let auth = &t.ext()?.auth;
            let names: std::collections::HashMap<String, String> = auth.users().into_iter().map(|u| (u.id, u.username)).collect();
            Ok(json!(auth.all_tokens().into_iter().filter(|x| x.kind != crate::auth::TokenKind::OauthRefresh && x.kind != crate::auth::TokenKind::Session).map(|x| json!({ "id": x.id, "name": x.name, "user": names.get(&x.user_id), "kind": x.kind, "scope": x.grant.as_ref().map(|g| g.scope.clone()), "client": x.grant.as_ref().and_then(|g| g.client_name.clone()), "created_at": x.created_at, "last_used_at": x.last_used_at, "expires_at": x.expires_at })).collect::<Vec<_>>()))
        }
        "create_token" => {
            let auth = &t.ext()?.auth;
            let uid = grant.user_id.clone().ok_or_else(|| anyhow!("no user"))?;
            let scope = Level::parse(&s("scope").unwrap_or_default()).ok_or_else(|| anyhow!("scope must be read, control or admin"))?;
            // A new token never gets more than the caller has: its level, and acting
            // without confirmation only if the caller may.
            if scope > grant.level {
                bail!("a new token cannot have more access ({}) than this one ({})", scope.as_str(), grant.level.as_str());
            }
            if b("allow_sensitive") == Some(true) && !grant.allow_sensitive {
                bail!("a new token cannot act without confirmation when this one cannot");
            }
            let g = crate::auth::TokenGrant {
                scope: scope.as_str().into(),
                allow_sensitive: b("allow_sensitive") == Some(true),
                entities: crate::core::value_to_list(args.get("entities").unwrap_or(&Value::Null)),
                areas: crate::core::value_to_list(args.get("areas").unwrap_or(&Value::Null)),
                ..Default::default()
            };
            if scope == Level::Admin && (!g.entities.is_empty() || !g.areas.is_empty()) {
                bail!("admin tokens cannot have an allowlist");
            }
            let exp = args.get("expires_days").and_then(Value::as_i64).filter(|d| *d > 0).map(|d| Utc::now() + chrono::Duration::days(d));
            let (tok, info) = auth.issue_with(&uid, &s("name").unwrap_or_else(|| "MCP token".into()), crate::auth::TokenKind::LongLived, Some(g), exp)?;
            Ok(
                json!({ "id": info.id, "name": info.name, "scope": scope.as_str(), "token": tok, "note": "Shown once. Give it to the user; do not store it elsewhere.", "ui_hint": { "kind": "config_changed", "summary": format!("Created {} token \"{}\"", scope.as_str(), info.name), "undo_id": null } }),
            )
        }
        "revoke_token" => {
            let id = s("id").unwrap_or_default();
            let auth = &t.ext()?.auth;
            // Same rule as managing the token's user: admins cannot revoke the owner's or
            // other admins' tokens.
            let actor = grant.user_id.as_deref().and_then(|u| auth.user(u)).ok_or_else(|| anyhow!("revoking tokens needs a signed-in admin"))?;
            let owner = auth.all_tokens().into_iter().find(|x| x.id == id).map(|x| x.user_id).ok_or_else(|| anyhow!("token not found"))?;
            auth.check_manage(&actor, &owner)?;
            if !auth.revoke_id(&id)? {
                bail!("token not found");
            }
            Ok(config_hint(json!({ "revoked": id }), "Revoked an access token", None))
        }
        "create_user" => {
            let auth = t.ext()?.auth.clone();
            // Acts as the grant's user: admins add members, only the owner adds admins.
            let actor = grant.user_id.as_deref().and_then(|id| auth.user(id)).ok_or_else(|| anyhow::anyhow!("creating users needs a signed-in admin"))?;
            let role = match s("role") {
                Some(r) => Some(crate::auth::Role::parse(&r).ok_or_else(|| anyhow::anyhow!("role must be admin, member, restricted or guest"))?),
                None => None,
            };
            let new = crate::auth::NewUser {
                username: s("username").unwrap_or_default(),
                password: s("password").unwrap_or_default(),
                name: s("name").unwrap_or_default(),
                role,
                is_admin: b("is_admin") == Some(true),
                ..Default::default()
            };
            let user = tokio::task::spawn_blocking(move || auth.create_user_as(&actor, &new)).await??;
            Ok(config_hint(
                json!({ "id": user.id, "username": user.username, "role": user.role, "is_admin": user.role.is_admin() }),
                &format!("Created user {}", user.username),
                None,
            ))
        }
        // -------------------------------------------------------------------- system
        "create_backup" => {
            if let Some(p) = &opts.progress {
                p(0.0, None, "Writing backup…".into());
            }
            let i = crate::core::backups::run(hub, false).await?;
            let st = crate::core::backups::status(hub);
            Ok(config_hint(
                json!({ "backup": i.name, "size_bytes": i.size_bytes, "encrypted": i.encrypted, "location": ".backups/ in the config dir", "copy_warnings": st.warnings }),
                &format!("Created backup {}", i.name),
                None,
            ))
        }
        "list_backups" => Ok(json!({
            "backups": crate::core::backups::list(hub),
            "settings": crate::core::backups::public_config(hub),
            "status": crate::core::backups::status(hub),
        })),
        "configure_backups" => {
            // Owner only (as in the app), and only the schedule: where backups go (NAS,
            // folder) and their passwords are set by the owner in Settings, never by an agent.
            let ext = t.ext()?;
            if !grant.user_id.as_deref().and_then(|u| ext.auth.user(u)).is_some_and(|u| u.role == crate::auth::Role::Owner) {
                bail!("backup settings are owner only");
            }
            let mut patch = serde_json::Map::new();
            for (k, v) in args.as_object().into_iter().flatten() {
                match k.as_str() {
                    "enabled" | "every" | "at" | "weekday" | "keep" => {
                        patch.insert(k.clone(), v.clone());
                    }
                    "webdav" | "copy_to" | "password" => bail!("where backups go and their passwords are set by the owner in Settings › Backups"),
                    _ => {}
                }
            }
            crate::core::backups::update_config(hub, &Value::Object(patch))?;
            let pc = crate::core::backups::public_config(hub);
            let summary = if pc["enabled"] == true {
                format!("Backups scheduled {} at {}, keeping {}", pc["every"].as_str().unwrap_or("daily"), pc["at"].as_str().unwrap_or(""), pc["keep"])
            } else {
                "Scheduled backups off".to_owned()
            };
            Ok(config_hint(pc, &summary, None))
        }
        "system_health" => {
            let ext = t.ext().ok();
            let failed: Vec<Value> = ext.map(|e| e.integrations.entries().iter().map(|x| e.integrations.entry_status(x)).filter(|st| st.state == "failed" || st.state == "reauth_required").map(|st| json!({ "entry_id": st.entry.entry_id, "domain": st.entry.domain, "title": st.entry.title, "state": st.state, "error": st.error })).collect()).unwrap_or_default();
            let states = hub.states.all();
            let unavailable: Vec<&str> = states.iter().filter(|s| s.state == "unavailable").map(|s| s.entity_id.as_str()).take(50).collect();
            let rss = std::fs::read_to_string("/proc/self/status")
                .ok()
                .and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok()));
            let repairs = crate::repairs::collect(hub, Some(engine), ext.map(|e| e.integrations.as_ref()), ext.map(|e| e.auth.as_ref()));
            let disk = crate::repairs::disk_space(&hub.config_dir).map(|(free, total)| json!({ "free_bytes": free, "total_bytes": total }));
            Ok(json!({
                "version": hub.version, "uptime_s": hub.started_at.elapsed().as_secs(), "memory_rss_kb": rss, "db_size_bytes": hub.storage.size_bytes(), "disk": disk,
                "repairs": { "open": repairs.issues.len(), "errors": repairs.issues.iter().filter(|i| i.severity == crate::repairs::Severity::Error).count(), "titles": repairs.issues.iter().take(10).map(|i| i.title.clone()).collect::<Vec<_>>() },
                "entities": states.len(), "unavailable_count": states.iter().filter(|s| s.state == "unavailable").count(), "unavailable": unavailable,
                "automations": engine.list().len(), "failed_integrations": failed,
                "remote": ext.map(|e| e.remote.info()),
            }))
        }
        "list_repairs" => Ok({
            let ext = t.ext().ok();
            crate::repairs::to_json(&crate::repairs::collect(hub, Some(engine), ext.map(|e| e.integrations.as_ref()), ext.map(|e| e.auth.as_ref())))
        }),
        "retry_integration" => {
            let id = s("entry_id").ok_or_else(|| anyhow::anyhow!("entry_id is required"))?.to_owned();
            let im = &t.ext()?.integrations;
            let e = im.entries().into_iter().find(|e| e.entry_id == id).ok_or_else(|| anyhow::anyhow!("entry not found"))?;
            let loaded = im.retry_entry(&id).await;
            Ok(json!({ "loaded": loaded, "error": im.entry_status(&e).error }))
        }
        "get_diagnostics" => {
            let im = t.ext()?.integrations.clone();
            let id = s("id").unwrap_or_default();
            match s("kind").as_deref() {
                Some("config_entry") => crate::diagnostics::config_entry(&im, &id).await,
                Some("device") => {
                    let (h, e) = (hub.clone(), engine.clone());
                    tokio::task::spawn_blocking(move || crate::diagnostics::device(&h, &e, &im, &id)).await?.ok_or_else(|| anyhow::anyhow!("device not found"))
                }
                _ => {
                    let ext = t.ext()?;
                    let extras = crate::diagnostics::HubExtras {
                        file_config: None,
                        remote: Some(crate::diagnostics::remote_summary(&ext.remote.info())),
                        auth: Some(ext.auth.clone()),
                    };
                    let (h, e) = (hub.clone(), engine.clone());
                    Ok(tokio::task::spawn_blocking(move || crate::diagnostics::hub(&h, &e, &im, extras)).await?)
                }
            }
        }
        "system_logs" => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(100).min(500) as usize;
            let lvl = s("level").map(|l| l.to_uppercase());
            let q = s("query").map(|q| q.to_lowercase());
            let rank = |l: &str| match l {
                "ERROR" => 0,
                "WARN" => 1,
                "INFO" => 2,
                "DEBUG" => 3,
                _ => 4,
            };
            let lines: Vec<Value> = crate::logbuf::tail(2000)
                .into_iter()
                .filter(|l| lvl.as_deref().is_none_or(|x| rank(&l.level) <= rank(x)))
                .filter(|l| q.as_deref().is_none_or(|q| l.message.to_lowercase().contains(q) || l.target.contains(q)))
                .take(limit)
                .map(|l| json!({ "time": l.time, "level": l.level, "target": l.target, "message": redact_log(&l.message) }))
                .collect();
            Ok(json!(lines))
        }
        "restart_hub" => {
            tracing::warn!("restart requested by an agent");
            let h = hub.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                crate::RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
                h.trigger_shutdown();
            });
            Ok(json!({ "restarting": true }))
        }
        // ---------------------------------------------------------------------- undo
        "list_changes" => {
            Ok(json!(t.undo.list().into_iter().map(|c| json!({ "undo_id": c.id, "at": c.at, "tool": c.tool, "summary": c.summary })).collect::<Vec<_>>()))
        }
        "undo_change" => {
            let im = t.ext().ok().map(|e| e.integrations.clone());
            t.undo.undo(hub, engine, im.as_ref(), s("undo_id").as_deref()).await
        }
        other => bail!("unknown tool {other}"),
    }
}

/// `save_dashboard` `add_cards`: append to a view (`view` = index or title; default the first). Dashboards stored with
/// top-level `cards` (older saves) keep that shape.
fn append_cards(d: &mut Value, cards: &[Value], view: Option<&Value>) -> Result<()> {
    if let Some(views) = d.get_mut("views").and_then(Value::as_array_mut).filter(|v| !v.is_empty()) {
        let i = match view {
            None | Some(Value::Null) => 0,
            Some(Value::Number(n)) => n.as_u64().map(|n| n as usize).filter(|n| *n < views.len()).ok_or_else(|| anyhow!("view index out of range"))?,
            Some(Value::String(t)) => {
                views.iter().position(|v| v.get("title").and_then(Value::as_str) == Some(t)).ok_or_else(|| anyhow!("no view titled \"{t}\""))?
            }
            Some(_) => bail!("view: an index or a view title"),
        };
        let v = &mut views[i];
        // A sections view: into its last section (a new one when it has none).
        if v.get("type").and_then(Value::as_str) == Some("sections") {
            if !v.get("sections").is_some_and(|s| s.as_array().is_some_and(|a| !a.is_empty())) {
                v["sections"] = json!([{ "type": "grid", "cards": [] }]);
            }
            if let Some(last) = v["sections"].as_array_mut().and_then(|a| a.last_mut()) {
                if !last.get("cards").is_some_and(Value::is_array) {
                    last["cards"] = json!([]);
                }
                if let Some(a) = last["cards"].as_array_mut() {
                    a.extend(cards.iter().cloned());
                }
            }
            return Ok(());
        }
        if !v.get("cards").is_some_and(Value::is_array) {
            v["cards"] = json!([]);
        }
        if let Some(a) = v["cards"].as_array_mut() {
            a.extend(cards.iter().cloned());
        }
        return Ok(());
    }
    if !d.get("cards").is_some_and(Value::is_array) {
        d["cards"] = json!([]);
    }
    if let Some(a) = d["cards"].as_array_mut() {
        a.extend(cards.iter().cloned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn add_cards_targets_a_view() {
        let card = json!({ "type": "heading", "title": "Hi" });
        let mut d = json!({ "views": [{ "title": "Home", "cards": [{ "type": "tile" }] }, { "title": "Garden" }] });
        super::append_cards(&mut d, std::slice::from_ref(&card), None).unwrap();
        assert_eq!(d["views"][0]["cards"].as_array().unwrap().len(), 2);
        super::append_cards(&mut d, std::slice::from_ref(&card), Some(&json!("Garden"))).unwrap();
        assert_eq!(d["views"][1]["cards"], json!([card]));
        super::append_cards(&mut d, std::slice::from_ref(&card), Some(&json!(1))).unwrap();
        assert_eq!(d["views"][1]["cards"].as_array().unwrap().len(), 2);
        assert!(super::append_cards(&mut d, std::slice::from_ref(&card), Some(&json!(5))).is_err());
        assert!(super::append_cards(&mut d, std::slice::from_ref(&card), Some(&json!("Attic"))).is_err());
        assert!(d.get("cards").is_none(), "no stray top-level cards");
        // A sections view: the last section.
        let mut sec = json!({ "views": [{ "title": "S", "type": "sections", "sections": [{ "cards": [] }, { "cards": [{ "type": "tile" }] }] }] });
        super::append_cards(&mut sec, std::slice::from_ref(&card), None).unwrap();
        assert_eq!(sec["views"][0]["sections"][1]["cards"].as_array().unwrap().len(), 2);
        assert!(sec["views"][0].get("cards").is_none());
        let mut empty = json!({ "views": [{ "title": "S", "type": "sections" }] });
        super::append_cards(&mut empty, std::slice::from_ref(&card), None).unwrap();
        assert_eq!(empty["views"][0]["sections"][0]["cards"], json!([card]));
        // Older top-level shape keeps its shape.
        let mut old = json!({ "title": "x", "cards": [] });
        super::append_cards(&mut old, std::slice::from_ref(&card), None).unwrap();
        assert_eq!(old["cards"], json!([card]));
    }

    #[test]
    fn log_redaction() {
        let s = super::redact_log("auth with Bearer abcdef123 token=xyz password: hunter2 id 0123456789abcdef0123456789abcdef ok");
        assert!(!s.contains("abcdef123") && !s.contains("xyz") && !s.contains("hunter2") && !s.contains("0123456789abcdef0123456789abcdef"), "{s}");
        assert!(s.contains("ok"));
    }
}
