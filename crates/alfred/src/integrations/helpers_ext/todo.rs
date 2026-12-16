//! `local_todo` (HA-compatible `todo` entities stored on the hub).
//!
//! - State: number of items that still need action.
//! - Services `todo.add_item`, `update_item` (`item` = uid or summary; `rename`,
//!   `status`, `description`, `due_date`, `due_datetime`), `remove_item`,
//!   `remove_completed_items`, `get_items` (response
//!   `{"todo.x": {"items": [...]}}`), plus `move_item` (`uid`, `previous_uid`;
//!   HA exposes moving over its websocket API only).

use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall};
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

pub struct LocalTodo;

const META: Meta = Meta::new("local_todo", "To-do list", "A shopping or to-do list stored on the hub; automations can add and complete items");

#[async_trait]
impl Integration for LocalTodo {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": { "type": "string", "title": "Name", "default": "Shopping list" },
                "icon": { "type": "string", "title": "Icon" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let id = ctx.add_entity("todo", "todo", &name, None, None, None);
        let key = format!("local_todo/{}", ctx.entry.entry_id);
        let items: Vec<Item> = ctx.hub.storage.get(&key)?.unwrap_or_default();
        let rt = Arc::new(Rt {
            hub: ctx.hub.clone(),
            id: id.clone(),
            owner: format!("local_todo:{}", ctx.entry.entry_id),
            key,
            base: super::base_attrs(&name, ctx.opt_str("icon")),
            items: Mutex::new(items),
        });
        ctx.hub.services.set_owner(&id, rt.clone());
        rt.publish(&Context::new());
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub uid: String,
    pub summary: String,
    /// `needs_action` or `completed`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `YYYY-MM-DD` or an RFC 3339 date-time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    owner: String,
    key: String,
    base: Attributes,
    items: Mutex<Vec<Item>>,
}

fn check_status(s: &str) -> Result<String> {
    match s {
        "needs_action" | "completed" => Ok(s.to_owned()),
        _ => bail!("status must be needs_action or completed"),
    }
}

/// `due_date` / `due_datetime` from service data (validated).
fn due(data: &serde_json::Map<String, Value>) -> Result<Option<Option<String>>> {
    if let Some(d) = data.get("due_date") {
        let Some(s) = d.as_str() else { return Ok(Some(None)) };
        chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| anyhow!("due_date must be YYYY-MM-DD"))?;
        return Ok(Some(Some(s.to_owned())));
    }
    if let Some(d) = data.get("due_datetime") {
        let Some(s) = d.as_str() else { return Ok(Some(None)) };
        let ok = chrono::DateTime::parse_from_rfc3339(s).is_ok()
            || chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").is_ok()
            || chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").is_ok();
        if !ok {
            bail!("due_datetime must be a date and time");
        }
        return Ok(Some(Some(s.to_owned())));
    }
    Ok(None)
}

impl Rt {
    fn publish(&self, ctx: &Context) {
        let open = self.items.lock().iter().filter(|i| i.status == "needs_action").count();
        let mut a = self.base.clone();
        // CREATE | DELETE | UPDATE | MOVE | SET_DUE_DATE | SET_DUE_DATETIME | SET_DESCRIPTION
        a.insert("supported_features".into(), json!(127));
        self.hub.set_state(&self.id, &open.to_string(), a, ctx.clone());
    }

    fn save(&self, items: &[Item]) -> Result<()> {
        self.hub.storage.set(&self.key, items)
    }

    fn find(items: &[Item], key: &str) -> Option<usize> {
        items.iter().position(|i| i.uid == key).or_else(|| items.iter().position(|i| i.summary == key))
    }

    fn apply(&self, call: &ServiceCall) -> Result<Value> {
        let d = &call.data;
        let mut items = self.items.lock();
        let mut out = Value::Null;
        match call.service.as_str() {
            "add_item" => {
                let summary = call.get_str("item").map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("item is required"))?;
                let item = Item {
                    uid: ulid::Ulid::new().to_string().to_lowercase(),
                    summary: summary.to_owned(),
                    status: "needs_action".into(),
                    description: call.get_str("description").map(str::to_owned).filter(|s| !s.is_empty()),
                    due: due(d)?.flatten(),
                };
                items.push(item);
            }
            "update_item" => {
                let key = call.get_str("item").ok_or_else(|| anyhow!("item is required"))?;
                let n = Self::find(&items, key).ok_or_else(|| anyhow!("unable to find to-do list item: {key}"))?;
                let due = due(d)?;
                let it = &mut items[n];
                if let Some(r) = call.get_str("rename").map(str::trim).filter(|s| !s.is_empty()) {
                    it.summary = r.to_owned();
                }
                if let Some(s) = call.get_str("status") {
                    it.status = check_status(s)?;
                }
                if let Some(v) = d.get("description") {
                    it.description = v.as_str().map(str::to_owned).filter(|s| !s.is_empty());
                }
                if let Some(v) = due {
                    it.due = v;
                }
            }
            "remove_item" => {
                let keys = crate::core::value_to_list(d.get("item").unwrap_or(&Value::Null));
                if keys.is_empty() {
                    bail!("item is required");
                }
                for k in &keys {
                    let n = Self::find(&items, k).ok_or_else(|| anyhow!("unable to find to-do list item: {k}"))?;
                    items.remove(n);
                }
            }
            "remove_completed_items" => items.retain(|i| i.status != "completed"),
            "move_item" => {
                let uid = call.get_str("uid").ok_or_else(|| anyhow!("uid is required"))?;
                let from = items.iter().position(|i| i.uid == uid).ok_or_else(|| anyhow!("unknown item {uid}"))?;
                let it = items.remove(from);
                let to = match call.get_str("previous_uid").filter(|p| !p.is_empty()) {
                    None => 0,
                    Some(p) => items.iter().position(|i| i.uid == p).ok_or_else(|| anyhow!("unknown item {p}"))? + 1,
                };
                items.insert(to, it);
            }
            "get_items" => {
                let wanted = crate::core::value_to_list(d.get("status").unwrap_or(&Value::Null));
                let list: Vec<&Item> = items.iter().filter(|i| wanted.is_empty() || wanted.contains(&i.status)).collect();
                return Ok(json!({ self.id.clone(): { "items": list } }));
            }
            other => bail!("todo.{other} is not supported"),
        }
        self.save(&items)?;
        if call.service == "add_item" {
            out = json!({ "uid": items.last().map(|i| i.uid.clone()) });
        }
        Ok(out)
    }
}

#[async_trait]
impl EntityOwner for Rt {
    fn owner_name(&self) -> String {
        self.owner.clone()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        let r = self.apply(&call)?;
        if call.service != "get_items" {
            self.publish(&call.context);
        }
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn crud_move_and_get_items() {
        let (h, _d) = hub();
        let c = setup(&h, &LocalTodo, "local_todo", "l1", json!({"name": "Shopping"})).await.unwrap();
        let _o = setup(&h, &LocalTodo, "local_todo", "l2", json!({"name": "Chores"})).await.unwrap();
        let id = "todo.shopping";
        assert_eq!(state(&h, id), "0");
        for i in ["Milk", "Eggs", "Bread"] {
            call(&h, "todo", "add_item", json!({"entity_id": id, "item": i})).await.unwrap();
        }
        call(&h, "todo", "add_item", json!({"entity_id": "todo.chores", "item": "Vacuum", "due_date": "2026-12-24"})).await.unwrap();
        assert!(call(&h, "todo", "add_item", json!({"entity_id": id, "item": "X", "due_date": "tomorrow"})).await.is_err());
        assert_eq!(state(&h, id), "3");
        call(&h, "todo", "update_item", json!({"entity_id": id, "item": "Milk", "status": "completed", "rename": "Oat milk", "description": "2 l"}))
            .await
            .unwrap();
        assert_eq!(state(&h, id), "2");
        let r = call(&h, "todo", "get_items", json!({"entity_id": [id, "todo.chores"]})).await.unwrap().response;
        let items = r[id]["items"].as_array().unwrap();
        assert_eq!(items.iter().map(|i| i["summary"].as_str().unwrap()).collect::<Vec<_>>(), ["Oat milk", "Eggs", "Bread"]);
        assert_eq!(items[0]["description"], "2 l");
        assert_eq!(r["todo.chores"]["items"][0]["due"], "2026-12-24", "responses of several lists merge");
        // Move Bread to the top, then after Eggs.
        let bread = items[2]["uid"].as_str().unwrap().to_owned();
        let eggs = items[1]["uid"].as_str().unwrap().to_owned();
        call(&h, "todo", "move_item", json!({"entity_id": id, "uid": bread})).await.unwrap();
        call(&h, "todo", "move_item", json!({"entity_id": id, "uid": eggs, "previous_uid": bread})).await.unwrap();
        let r = call(&h, "todo", "get_items", json!({"entity_id": id, "status": "needs_action"})).await.unwrap().response;
        assert_eq!(r[id]["items"].as_array().unwrap().iter().map(|i| i["summary"].as_str().unwrap()).collect::<Vec<_>>(), ["Bread", "Eggs"]);
        call(&h, "todo", "remove_completed_items", json!({"entity_id": id})).await.unwrap();
        call(&h, "todo", "remove_item", json!({"entity_id": id, "item": ["Eggs"]})).await.unwrap();
        assert!(call(&h, "todo", "remove_item", json!({"entity_id": id, "item": "Nope"})).await.is_err());
        // Persisted across a reload.
        stop(c);
        let _c = setup(&h, &LocalTodo, "local_todo", "l1", json!({"name": "Shopping"})).await.unwrap();
        let r = call(&h, "todo", "get_items", json!({"entity_id": id})).await.unwrap().response;
        assert_eq!(r[id]["items"].as_array().unwrap().len(), 1);
        assert_eq!(state(&h, id), "1");
    }
}
