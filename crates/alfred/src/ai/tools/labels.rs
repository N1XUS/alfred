//! Floors and labels (small registries next to areas). Area → floor uses the area's
//! existing `floor` field (floor id); entity labels live in the entity's
//! `labels` options namespace (`{"ids": [...]}`).

use crate::core::{slugify, Hub};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const K_FLOORS: &str = "registry/floors";
const K_LABELS: &str = "registry/labels";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Floor {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub level: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Label {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
}

pub fn floors(hub: &Hub) -> Vec<Floor> {
    hub.storage.get(K_FLOORS).ok().flatten().unwrap_or_default()
}

pub fn set_floors(hub: &Hub, f: &[Floor]) -> Result<()> {
    hub.storage.set(K_FLOORS, f)
}

pub fn labels(hub: &Hub) -> Vec<Label> {
    hub.storage.get(K_LABELS).ok().flatten().unwrap_or_default()
}

pub fn set_labels(hub: &Hub, l: &[Label]) -> Result<()> {
    hub.storage.set(K_LABELS, l)
}

fn unique(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_owned();
    }
    (2..).map(|n| format!("{base}_{n}")).find(|c| !taken(c)).unwrap_or_else(|| base.to_owned())
}

pub fn entity_labels(hub: &Hub, entity_id: &str) -> Vec<String> {
    hub.registry
        .entity(entity_id)
        .and_then(|e| e.options.get("labels").and_then(|l| l.get("ids")).and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

pub fn set_entity_labels(hub: &Hub, entity_id: &str, ids: Vec<String>) -> Result<()> {
    let known = labels(hub);
    for i in &ids {
        if !known.iter().any(|l| &l.id == i) {
            bail!("unknown label {i}");
        }
    }
    hub.registry.get_or_create_entity("api", None, entity_id, None, None);
    hub.registry
        .update_entity(entity_id, |e| {
            if ids.is_empty() {
                e.options.remove("labels");
            } else {
                e.options.insert("labels".into(), json!({ "ids": ids }));
            }
        })
        .ok_or_else(|| anyhow!("entity not found"))?;
    Ok(())
}

pub fn manage_floor(hub: &Hub, action: &str, id: Option<&str>, name: Option<&str>, level: Option<i64>) -> Result<Value> {
    let mut all = floors(hub);
    let out = match action {
        "create" => {
            let name = name.ok_or_else(|| anyhow!("name required"))?;
            let f = Floor { id: unique(&slugify(name), |c| all.iter().any(|x| x.id == c)), name: name.into(), level };
            all.push(f.clone());
            json!(f)
        }
        "update" => {
            let f = all.iter_mut().find(|f| Some(f.id.as_str()) == id).ok_or_else(|| anyhow!("floor not found"))?;
            if let Some(n) = name {
                f.name = n.into();
            }
            if level.is_some() {
                f.level = level;
            }
            json!(f)
        }
        "delete" => {
            let id = id.ok_or_else(|| anyhow!("id required"))?;
            let before = all.len();
            all.retain(|f| f.id != id);
            if all.len() == before {
                bail!("floor not found");
            }
            for a in hub.registry.areas().into_iter().filter(|a| a.floor.as_deref() == Some(id)) {
                hub.registry.update_area(&a.id, |a| a.floor = None);
            }
            json!({ "deleted": id })
        }
        _ => bail!("action must be create, update or delete"),
    };
    set_floors(hub, &all)?;
    Ok(out)
}

pub fn manage_label(hub: &Hub, action: &str, id: Option<&str>, name: Option<&str>, color: Option<&str>, entity_ids: &[String]) -> Result<Value> {
    let mut all = labels(hub);
    let out = match action {
        "create" => {
            let name = name.ok_or_else(|| anyhow!("name required"))?;
            let l = Label { id: unique(&slugify(name), |c| all.iter().any(|x| x.id == c)), name: name.into(), color: color.map(str::to_owned) };
            all.push(l.clone());
            json!(l)
        }
        "update" => {
            let l = all.iter_mut().find(|l| Some(l.id.as_str()) == id).ok_or_else(|| anyhow!("label not found"))?;
            if let Some(n) = name {
                l.name = n.into();
            }
            if let Some(c) = color {
                l.color = Some(c.into());
            }
            json!(l)
        }
        "delete" => {
            let id = id.ok_or_else(|| anyhow!("id required"))?;
            let before = all.len();
            all.retain(|l| l.id != id);
            if all.len() == before {
                bail!("label not found");
            }
            set_labels(hub, &all)?;
            for e in hub.registry.entities() {
                let cur = entity_labels(hub, &e.entity_id);
                if cur.iter().any(|x| x == id) {
                    set_entity_labels(hub, &e.entity_id, cur.into_iter().filter(|x| x != id).collect())?;
                }
            }
            return Ok(json!({ "deleted": id }));
        }
        "assign" | "unassign" => {
            let id = id.ok_or_else(|| anyhow!("id required"))?;
            if !all.iter().any(|l| l.id == id) {
                bail!("label not found");
            }
            for e in entity_ids {
                if hub.states.get(e).is_none() && hub.registry.entity(e).is_none() {
                    bail!("unknown entity {e}");
                }
                let mut cur = entity_labels(hub, e);
                cur.retain(|x| x != id);
                if action == "assign" {
                    cur.push(id.to_owned());
                }
                set_entity_labels(hub, e, cur)?;
            }
            return Ok(json!({ "label": id, action: entity_ids }));
        }
        _ => bail!("action must be create, update, delete, assign or unassign"),
    };
    set_labels(hub, &all)?;
    Ok(out)
}
