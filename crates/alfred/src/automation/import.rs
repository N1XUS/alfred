//! Import Home Assistant `automations.yaml`, `scripts.yaml` and `scenes.yaml`.
//!
//! HA YAML is mostly compatible with Alfred's model already (same trigger,
//! condition and action shapes, both the pre-2024 `platform:`/`service:` and the
//! newer `trigger:`/`action:` keys). This module parses the YAML, strips HA-only
//! tags (`!secret`, `!include`, `!input`), maps ids and validates each item.

use super::blueprint;
use super::engine::Engine;
use super::model::{validate, validate_actions, Automation, Scene, Script};
use crate::core::{slugify, Hub};
use crate::i18n::Msg;
use anyhow::{anyhow, bail, Context as _, Result};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Default, Serialize)]
pub struct Section {
    pub imported: Vec<String>,
    pub skipped: Vec<Value>,
    pub errors: Vec<Value>,
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub blueprints: Section,
    pub automations: Section,
    pub scripts: Section,
    pub scenes: Section,
    pub warnings: Vec<String>,
    /// The same warnings with message keys (`{ text, i18n }`, see [`crate::i18n::item`]).
    pub warning_items: Vec<Value>,
    /// The first imported step that unlocks, disarms or opens an entry (also in a dry
    /// run): importing it from away needs a fresh step-up.
    #[serde(skip)]
    pub step_up: Option<String>,
}

/// Warnings by English text (sorted, no duplicates) with their message.
type Warnings = BTreeMap<String, Msg>;

fn warn(w: &mut Warnings, m: Msg) {
    w.insert(m.en(), m);
}

/// A skipped item: `reason` in English plus its key.
fn skipped(id: &str, alias: &str, kind: &str) -> Value {
    let m = Msg::new("import_ha.skip.exists").p("kind", kind);
    json!({ "id": id, "alias": alias, "reason": m.en(), "i18n": crate::i18n::fields(&[("reason", &m)]) })
}

/// YAML → JSON, replacing HA tags with their plain value and recording a warning.
fn yaml_to_json(v: serde_yaml_ng::Value, warnings: &mut Warnings) -> Value {
    use serde_yaml_ng::Value as Y;
    match v {
        Y::Null => Value::Null,
        Y::Bool(b) => json!(b),
        Y::Number(n) => n.as_i64().map(|i| json!(i)).or_else(|| n.as_u64().map(|u| json!(u))).or_else(|| n.as_f64().map(|f| json!(f))).unwrap_or(Value::Null),
        Y::String(s) => json!(s),
        Y::Sequence(s) => Value::Array(s.into_iter().map(|x| yaml_to_json(x, warnings)).collect()),
        Y::Mapping(m) => {
            let mut o = Map::new();
            for (k, v) in m {
                let k = match k {
                    Y::String(s) => s,
                    other => serde_yaml_ng::to_string(&other).unwrap_or_default().trim().to_owned(),
                };
                o.insert(k, yaml_to_json(v, warnings));
            }
            Value::Object(o)
        }
        Y::Tagged(t) => {
            let tag = t.tag.to_string();
            let inner = yaml_to_json(t.value, warnings);
            warn(warnings, Msg::new("import_ha.warn.tag").p("tag", tag).p("value", inner.as_str().unwrap_or("")));
            inner
        }
    }
}

fn parse(text: &str, warnings: &mut Warnings) -> Result<Value> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    let y: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).map_err(|e| anyhow!("invalid YAML: {e}"))?;
    Ok(yaml_to_json(y, warnings))
}

/// HA automation ids are often timestamps ("1700000000000"); derive ours from the alias then.
fn map_id(id: Option<&Value>) -> String {
    let id = id.map(|v| v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())).unwrap_or_default();
    if id.is_empty() || id.chars().all(|c| c.is_ascii_digit()) {
        String::new()
    } else {
        slugify(&id)
    }
}

/// Collect `domain.service` and entity ids referenced anywhere in a document.
fn refs(v: &Value, services: &mut BTreeSet<String>, entities: &mut BTreeSet<String>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                match (k.as_str(), x) {
                    ("service" | "action", Value::String(s)) if s.contains('.') && !s.contains("{{") => {
                        services.insert(s.clone());
                    }
                    ("entity_id", _) => {
                        for e in crate::core::value_to_list(x) {
                            if !e.contains("{{") {
                                entities.insert(e);
                            }
                        }
                    }
                    _ => refs(x, services, entities),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| refs(x, services, entities)),
        _ => {}
    }
}

/// `kind`: automation / script / scene; `name`: its alias.
fn check_refs(hub: &Hub, kind: &str, name: &str, v: &Value, warnings: &mut Warnings) {
    let (mut s, mut e) = (BTreeSet::new(), BTreeSet::new());
    refs(v, &mut s, &mut e);
    for svc in s {
        let (d, n) = svc.split_once('.').unwrap_or((&svc, ""));
        // Entity services (light.turn_on, …) route by owner; only flag unknown non-entity services.
        if !hub.services.has(d, n) && !crate::core::services::ENTITY_SERVICES.iter().any(|(dom, s, _, _)| *dom == d && *s == n) && d != "homeassistant" {
            warn(warnings, Msg::new("import_ha.warn.service").p("kind", kind).p("name", name).p("service", svc.clone()));
        }
    }
    for ent in e {
        if hub.states.get(&ent).is_none() {
            warn(warnings, Msg::new("import_ha.warn.entity").p("kind", kind).p("name", name).p("entity", ent.clone()));
        }
    }
}

/// Blueprint file from an HA config dir: `blueprints/<domain>/<path>`.
pub struct BlueprintFile {
    pub domain: String,
    pub path: String,
    pub yaml: String,
}

/// Import blueprint documents. Existing paths are skipped (built-in ones too, since the
/// shipped versions are compatible with HA's `homeassistant/*.yaml`).
pub fn import_blueprints(engine: &Arc<Engine>, files: &[BlueprintFile], dry_run: bool, section: &mut Section) {
    for (i, f) in files.iter().enumerate() {
        let label = format!("{}/{}", f.domain, f.path);
        let bp = match blueprint::parse(&f.yaml, &f.path) {
            Ok(bp) if bp.domain == f.domain => bp,
            Ok(bp) => {
                let m = Msg::new("import_ha.error.blueprint_domain").p("domain", bp.domain.clone()).p("folder", f.domain.clone());
                section.errors.push(json!({ "index": i, "alias": label, "error": m.en(), "i18n": crate::i18n::fields(&[("error", &m)]) }));
                continue;
            }
            Err(e) => {
                section.errors.push(json!({ "index": i, "alias": label, "error": format!("{e:#}") }));
                continue;
            }
        };
        if engine.blueprints.get(&bp.domain, &bp.path).is_some() {
            section.skipped.push(skipped(&label, &bp.name, "blueprint"));
            continue;
        }
        if !dry_run {
            if let Err(e) = engine.blueprints.save(&bp, false) {
                section.errors.push(json!({ "index": i, "alias": label, "error": format!("{e:#}") }));
                continue;
            }
        }
        section.imported.push(label);
    }
}

/// Max blueprint files read from a config dir.
const MAX_DIR_BLUEPRINTS: usize = 500;

/// Collect `blueprints/{automation,script}/**/*.yaml` from an HA config directory.
pub fn read_blueprint_dir(config_dir: &Path) -> Result<Vec<BlueprintFile>> {
    let mut out = vec![];
    for domain in blueprint::DOMAINS {
        let root = config_dir.join("blueprints").join(domain);
        if !root.is_dir() {
            continue;
        }
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
                let entry = entry?;
                let ft = entry.file_type()?;
                let p = entry.path();
                if ft.is_dir() {
                    stack.push(p);
                } else if ft.is_file() && p.extension().is_some_and(|e| e == "yaml" || e == "yml") {
                    if out.len() >= MAX_DIR_BLUEPRINTS {
                        bail!("more than {MAX_DIR_BLUEPRINTS} blueprint files");
                    }
                    if entry.metadata()?.len() as usize > blueprint::MAX_YAML {
                        continue;
                    }
                    let rel =
                        p.strip_prefix(&root).unwrap_or(&p).components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
                    out.push(BlueprintFile {
                        domain: domain.to_owned(),
                        path: rel,
                        yaml: std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| (&a.domain, &a.path).cmp(&(&b.domain, &b.path)));
    Ok(out)
}

/// Import a whole HA config directory: blueprints first (so blueprint automations
/// resolve), then automations.yaml, scripts.yaml and scenes.yaml.
pub fn import_config_dir(engine: &Arc<Engine>, hub: &Hub, dir: &Path, dry_run: bool) -> Result<Report> {
    if !dir.is_dir() {
        bail!("{} is not a directory", dir.display());
    }
    let read = |name: &str| -> Result<Option<String>> {
        let p = dir.join(name);
        if !p.is_file() {
            return Ok(None);
        }
        if std::fs::metadata(&p)?.len() > 8 * 1024 * 1024 {
            bail!("{name} is too large");
        }
        Ok(Some(std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?))
    };
    let files = read_blueprint_dir(dir)?;
    let (a, s, sc) = (read("automations.yaml")?, read("scripts.yaml")?, read("scenes.yaml")?);
    import(engine, hub, &files, a.as_deref(), s.as_deref(), sc.as_deref(), dry_run)
}

pub fn import(
    engine: &Arc<Engine>,
    hub: &Hub,
    blueprints: &[BlueprintFile],
    automations: Option<&str>,
    scripts: Option<&str>,
    scenes: Option<&str>,
    dry_run: bool,
) -> Result<Report> {
    let mut r = Report::default();
    let mut warnings = Warnings::new();
    import_blueprints(engine, blueprints, dry_run, &mut r.blueprints);
    if dry_run && !blueprints.is_empty() {
        // Blueprint automations of a dry run can only resolve against already stored blueprints.
        let new: Vec<&str> = r.blueprints.imported.iter().map(String::as_str).collect();
        if !new.is_empty() {
            warn(&mut warnings, Msg::new("import_ha.warn.dry_run_blueprints").p("list", new.join(", ")));
        }
    }

    if let Some(text) = automations {
        let doc = parse(text, &mut warnings)?;
        let items = match doc {
            Value::Array(a) => a,
            Value::Null => vec![],
            o @ Value::Object(_) => vec![o],
            _ => return Err(anyhow!("automations.yaml must be a list")),
        };
        for (i, mut item) in items.into_iter().enumerate() {
            let alias = item.get("alias").and_then(Value::as_str).unwrap_or("").to_owned();
            if let Some(o) = item.as_object_mut() {
                let id = map_id(o.get("id"));
                o.insert("id".into(), json!(id));
            }
            let mut a: Automation = match serde_json::from_value(item.clone()) {
                Ok(a) => a,
                Err(e) => {
                    r.automations.errors.push(json!({ "index": i, "alias": alias, "error": e.to_string() }));
                    continue;
                }
            };
            if a.id.is_empty() {
                a.id = slugify(if a.alias.is_empty() { "automation" } else { &a.alias });
            }
            if engine.get(&a.id).is_some() {
                r.automations.skipped.push(skipped(&a.id, &alias, "automation"));
                continue;
            }
            // Blueprint instances: validated (and checked for refs) in their instantiated form.
            let resolved = match engine.resolve(&a).and_then(|x| validate(&x).map(|_| x)) {
                Ok(x) => x,
                Err(e) => {
                    // A dry run cannot see through a blueprint that is not stored yet.
                    if dry_run && a.use_blueprint.is_some() {
                        r.step_up.get_or_insert_with(|| format!("automation {}", a.id));
                    }
                    r.automations.errors.push(json!({ "index": i, "alias": alias, "error": format!("{e:#}") }));
                    continue;
                }
            };
            r.step_up = r.step_up.take().or_else(|| engine.first_step_up(&resolved.actions));
            let checked = if a.use_blueprint.is_some() { serde_json::to_value(&resolved).unwrap_or_default() } else { item.clone() };
            check_refs(hub, "automation", &a.alias, &checked, &mut warnings);
            if !dry_run {
                match engine.save(a) {
                    Ok(saved) => r.automations.imported.push(saved.id),
                    Err(e) => r.automations.errors.push(json!({ "index": i, "alias": alias, "error": format!("{e:#}") })),
                }
            } else {
                r.automations.imported.push(a.id);
            }
        }
    }

    if let Some(text) = scripts {
        let doc = parse(text, &mut warnings)?;
        let map = match doc {
            Value::Object(m) => m,
            Value::Null => Map::new(),
            _ => return Err(anyhow!("scripts.yaml must be a mapping of script id → script")),
        };
        for (i, (id, mut body)) in map.into_iter().enumerate() {
            let id = slugify(&id);
            let alias = body.get("alias").and_then(Value::as_str).unwrap_or(&id).to_owned();
            if let Some(o) = body.as_object_mut() {
                o.insert("id".into(), json!(id));
            }
            let s: Script = match serde_json::from_value(body.clone()) {
                Ok(s) => s,
                Err(e) => {
                    r.scripts.errors.push(json!({ "index": i, "alias": alias, "error": e.to_string() }));
                    continue;
                }
            };
            if engine.scripts().iter().any(|x| x.id == id) {
                r.scripts.skipped.push(skipped(&id, &alias, "script"));
                continue;
            }
            match engine.resolve_script(&s).and_then(|x| validate_actions(&x.sequence, "step").map(|_| x)) {
                Ok(x) => r.step_up = r.step_up.take().or_else(|| engine.first_step_up(&x.sequence)),
                Err(e) => {
                    if dry_run && s.use_blueprint.is_some() {
                        r.step_up.get_or_insert_with(|| format!("script {id}"));
                    }
                    r.scripts.errors.push(json!({ "index": i, "alias": alias, "error": format!("{e:#}") }));
                    continue;
                }
            }
            check_refs(hub, "script", &alias, &body, &mut warnings);
            if dry_run {
                r.scripts.imported.push(id);
            } else {
                match engine.save_script(s) {
                    Ok(saved) => r.scripts.imported.push(saved.id),
                    Err(e) => r.scripts.errors.push(json!({ "index": i, "alias": alias, "error": format!("{e:#}") })),
                }
            }
        }
    }

    if let Some(text) = scenes {
        let doc = parse(text, &mut warnings)?;
        let items = match doc {
            Value::Array(a) => a,
            Value::Null => vec![],
            _ => return Err(anyhow!("scenes.yaml must be a list")),
        };
        for (i, mut item) in items.into_iter().enumerate() {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
            if let Some(o) = item.as_object_mut() {
                let id = map_id(o.get("id"));
                o.insert("id".into(), json!(if id.is_empty() { slugify(&name) } else { id }));
                // HA stores scene metadata here; not needed.
                o.remove("metadata");
            }
            let s: Scene = match serde_json::from_value::<Scene>(item.clone()) {
                Ok(s) if !s.name.is_empty() && !s.entities.is_empty() => s,
                Ok(_) => {
                    let m = Msg::new("import_ha.error.scene_incomplete");
                    r.scenes.errors.push(json!({ "index": i, "alias": name, "error": m.en(), "i18n": crate::i18n::fields(&[("error", &m)]) }));
                    continue;
                }
                Err(e) => {
                    r.scenes.errors.push(json!({ "index": i, "alias": name, "error": e.to_string() }));
                    continue;
                }
            };
            if engine.scenes().iter().any(|x| x.id == s.id) {
                r.scenes.skipped.push(skipped(&s.id, &name, "scene"));
                continue;
            }
            r.step_up = r.step_up.take().or_else(|| engine.entities_step_up(&s.entities));
            check_refs(hub, "scene", &name, &json!({ "entity_id": s.entities.keys().collect::<Vec<_>>() }), &mut warnings);
            if dry_run {
                r.scenes.imported.push(s.id);
            } else {
                match engine.save_scene(s) {
                    Ok(saved) => r.scenes.imported.push(saved.id),
                    Err(e) => r.scenes.errors.push(json!({ "index": i, "alias": name, "error": format!("{e:#}") })),
                }
            }
        }
    }

    r.warning_items = warnings.values().map(crate::i18n::item).collect();
    r.warnings = warnings.into_keys().collect();
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{storage::Storage, Context};

    const AUTOMATIONS: &str = r#"
- id: '1700000000001'
  alias: Hallway motion light
  mode: restart
  triggers:
    - trigger: state
      entity_id: binary_sensor.hall
      to: 'on'
  conditions:
    - condition: sun
      after: sunset
  actions:
    - action: light.turn_on
      target:
        entity_id: light.hall
    - wait_for_trigger:
        - platform: state
          entity_id: binary_sensor.hall
          to: 'off'
          for: '00:02:00'
- id: legacy_style
  alias: Legacy
  trigger:
    platform: time
    at: '07:00:00'
  action:
    service: notify.mobile_app_phone
    data:
      message: "Good morning {{ states('sensor.outside') }}"
      api_key: !secret notify_key
- alias: Blueprint one
  use_blueprint:
    path: homeassistant/motion_light.yaml
    input:
      motion_entity: binary_sensor.hall
      light_target:
        entity_id: light.hall
- alias: Blueprint missing
  use_blueprint:
    path: someone/missing.yaml
- alias: Broken
  trigger: []
  action: []
"#;

    #[tokio::test]
    async fn imports_ha_yaml() {
        let (st, _d) = Storage::temp();
        let hub = Hub::new(st, std::env::temp_dir()).unwrap();
        hub.set_state("binary_sensor.hall", "off", Default::default(), Context::new());
        let eng = Engine::new(hub.clone());
        eng.start().await.unwrap();

        let r = import(&eng, &hub, &[], Some(AUTOMATIONS), None, None, true).unwrap();
        // wait_for_trigger with `for:` is rejected at run time, not at validation;
        // the motion one validates. Built-in blueprint instance imports, missing one and broken error.
        assert!(r.automations.imported.contains(&"legacy_style".to_owned()), "{r:?}");
        assert!(r.automations.imported.contains(&"blueprint_one".to_owned()), "{r:?}");
        assert!(r.automations.skipped.is_empty(), "{r:?}");
        assert_eq!(r.automations.errors.len(), 2, "{r:?}");
        assert!(r.automations.errors.iter().any(|e| e["error"].as_str().unwrap().contains("someone/missing.yaml")), "{r:?}");
        assert!(r.warnings.iter().any(|w| w.contains("!secret")), "{:?}", r.warnings);
        assert!(r.warnings.iter().any(|w| w.contains("light.hall")), "{:?}", r.warnings);
        assert!(r.warnings.iter().any(|w| w.contains("notify.mobile_app_phone")), "{:?}", r.warnings);
        // Same warnings with message keys, in the same order; English unchanged.
        assert_eq!(r.warning_items.len(), r.warnings.len());
        assert!(r.warnings.contains(&"automation 'Hallway motion light': entity light.hall does not exist here".to_owned()), "{:?}", r.warnings);
        let w = r.warning_items.iter().find(|w| w["text"] == "automation 'Hallway motion light': entity light.hall does not exist here").unwrap();
        assert_eq!(w["i18n"]["text"], "import_ha.warn.entity");
        assert_eq!((w["i18n"]["params"]["kind"].as_str(), w["i18n"]["params"]["entity"].as_str()), (Some("automation"), Some("light.hall")));
        assert!(eng.list().is_empty(), "dry run saves nothing");

        let r = import(
            &eng,
            &hub,
            &[],
            Some(AUTOMATIONS),
            Some("morning:\n  alias: Morning\n  sequence:\n    - action: light.turn_on\n      target: { entity_id: light.hall }\n"),
            Some("- id: '1699'\n  name: Movie time\n  entities:\n    light.hall: 'off'\n    media_player.tv:\n      state: 'on'\n      source: HDMI1\n  metadata: {}\n"),
            false,
        )
        .unwrap();
        assert!(eng.get("hallway_motion_light").is_some(), "{r:?}");
        assert!(eng.get("legacy_style").is_some());
        assert_eq!(r.scripts.imported, vec!["morning"]);
        assert_eq!(r.scenes.imported, vec!["movie_time"]);
        assert_eq!(eng.scenes()[0].entities["media_player.tv"]["source"], "HDMI1");
        // Re-import skips existing.
        assert_eq!(eng.get("blueprint_one").unwrap().use_blueprint.unwrap().path, "homeassistant/motion_light.yaml");
        let again = import(&eng, &hub, &[], Some(AUTOMATIONS), None, None, false).unwrap();
        assert!(again.automations.imported.is_empty());
        assert!(again.automations.skipped.len() >= 2);
        let s = &again.automations.skipped[0];
        assert_eq!(s["reason"], "an automation with this id already exists");
        assert_eq!((s["i18n"]["reason"].as_str(), s["i18n"]["params"]["kind"].as_str()), (Some("import_ha.skip.exists"), Some("automation")));
    }

    #[tokio::test]
    async fn imports_ha_config_dir_with_blueprints() {
        let (st, _d) = Storage::temp();
        let hub = Hub::new(st, std::env::temp_dir()).unwrap();
        let eng = Engine::new(hub.clone());
        eng.start().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let bp_dir = dir.path().join("blueprints/automation/someone");
        std::fs::create_dir_all(&bp_dir).unwrap();
        std::fs::write(
            bp_dir.join("door_light.yaml"),
            "blueprint:\n  name: Door light\n  domain: automation\n  input:\n    door:\n      selector: { entity: { domain: binary_sensor } }\n    light:\n      selector: { entity: { domain: light } }\ntriggers:\n  - trigger: state\n    entity_id: !input door\n    to: 'on'\nactions:\n  - action: light.turn_on\n    entity_id: !input light\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("blueprints/script/x")).unwrap();
        std::fs::write(dir.path().join("blueprints/script/x/broken.yaml"), "blueprint: {name: b, domain: automation}\ntriggers: []\n").unwrap();
        std::fs::write(
            dir.path().join("automations.yaml"),
            "- id: '1'\n  alias: Door\n  use_blueprint:\n    path: someone/door_light.yaml\n    input:\n      door: binary_sensor.front\n      light: light.porch\n- id: '2'\n  alias: Bad input\n  use_blueprint:\n    path: someone/door_light.yaml\n    input:\n      door: light.nope\n      light: light.porch\n",
        )
        .unwrap();
        let r = import_config_dir(&eng, &hub, dir.path(), false).unwrap();
        assert_eq!(r.blueprints.imported, vec!["automation/someone/door_light.yaml"], "{r:?}");
        assert_eq!(r.blueprints.errors.len(), 1, "domain mismatch reported: {r:?}");
        assert_eq!(r.automations.imported, vec!["door"], "{r:?}");
        assert_eq!(r.automations.errors.len(), 1, "{r:?}");
        let a = eng.get("door").unwrap();
        assert_eq!(a.triggers[0]["entity_id"], "binary_sensor.front");
        assert_eq!(eng.blueprint_users("automation", "someone/door_light.yaml"), vec!["door"]);
        // Stored form keeps only the instance; a reload re-derives the body.
        let stored: Automation = hub.storage.get("automations/door").unwrap().unwrap();
        assert!(stored.triggers.is_empty() && stored.use_blueprint.is_some());
        let eng2 = Engine::new(hub.clone());
        eng2.start().await.unwrap();
        assert_eq!(eng2.get("door").unwrap().actions[0]["entity_id"], "light.porch");
    }
}
