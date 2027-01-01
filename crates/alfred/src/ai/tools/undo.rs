//! Undo for agent configuration writes: each admin tool snapshots what it is about to
//! change; `undo_change` restores it. The last [`KEEP`] changes are kept.

use crate::auth::perm::{opener_device_into_area, opener_into_area, opener_into_group};
use crate::automation::{Automation, Engine, Scene, Script};
use crate::core::registry::{Area, Device, EntityEntry};
use crate::core::storage::Storage;
use crate::core::Hub;
use crate::integrations::ConfigEntry;
use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

const K_UNDO: &str = "ai/undo";
pub const KEEP: usize = 20;

/// State before a change (`None` = did not exist → undo deletes it).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Snapshot {
    Automation { id: String, before: Option<Automation> },
    Script { id: String, before: Option<Script> },
    Scene { id: String, before: Option<Scene> },
    Entry { id: String, before: Option<ConfigEntry> },
    Area { id: String, before: Option<Area> },
    Device { id: String, before: Option<Device> },
    Entity { id: String, before: Option<EntityEntry> },
    Dashboard { id: String, before: Option<Value> },
    Floors { before: Vec<super::labels::Floor> },
    Labels { before: Vec<super::labels::Label>, entities: Vec<(String, Vec<String>)> },
    Zone { id: String, before: Option<crate::integrations::zone::ZoneCfg> },
    Replace(Box<crate::replace::Replaced>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Change {
    pub id: String,
    pub at: DateTime<Utc>,
    pub user_id: Option<String>,
    pub tool: String,
    pub summary: String,
    pub snapshot: Snapshot,
}

impl Change {
    pub fn new(user_id: Option<String>, tool: &str, summary: String, snapshot: Snapshot) -> Self {
        Self { id: ulid::Ulid::new().to_string().to_lowercase(), at: Utc::now(), user_id, tool: tool.into(), summary, snapshot }
    }
}

#[derive(Clone)]
pub struct UndoLog {
    storage: Storage,
    lock: Arc<Mutex<()>>,
}

impl UndoLog {
    pub fn new(storage: Storage) -> Self {
        Self { storage, lock: Default::default() }
    }

    pub fn list(&self) -> Vec<Change> {
        let mut v: Vec<Change> = self.storage.get(K_UNDO).ok().flatten().unwrap_or_default();
        v.reverse();
        v
    }

    /// Record a change; returns its undo id.
    pub fn push(&self, user_id: Option<String>, tool: &str, summary: String, snapshot: Snapshot) -> String {
        let c = Change::new(user_id, tool, summary, snapshot);
        let id = c.id.clone();
        if let Err(e) = self.record(c) {
            tracing::warn!("undo log write failed: {e:#}");
        }
        id
    }

    /// Add a prepared change (once: a repeated id is ignored).
    pub fn record(&self, c: Change) -> Result<()> {
        let _g = self.lock.lock();
        let mut v: Vec<Change> = self.storage.get(K_UNDO).ok().flatten().unwrap_or_default();
        if v.iter().any(|x| x.id == c.id) {
            return Ok(());
        }
        v.push(c);
        let excess = v.len().saturating_sub(KEEP);
        v.drain(..excess);
        self.storage.set(K_UNDO, &v)
    }

    /// Drop a change that was undone.
    pub fn forget(&self, id: &str) -> Result<()> {
        let _g = self.lock.lock();
        let mut v: Vec<Change> = self.storage.get(K_UNDO)?.unwrap_or_default();
        v.retain(|c| c.id != id);
        self.storage.set(K_UNDO, &v)
    }

    /// Remove a change (default: newest) and return it.
    fn take(&self, id: Option<&str>) -> Result<Change> {
        let _g = self.lock.lock();
        let mut v: Vec<Change> = self.storage.get(K_UNDO)?.unwrap_or_default();
        let i = match id {
            Some(id) => v.iter().position(|c| c.id == id).ok_or_else(|| anyhow!("change {id} not found (already undone or too old)"))?,
            None => v.len().checked_sub(1).ok_or_else(|| anyhow!("nothing to undo"))?,
        };
        let c = v.remove(i);
        self.storage.set(K_UNDO, &v)?;
        Ok(c)
    }

    /// The first step needing step-up in what undoing this change (default: the newest)
    /// would bring back.
    pub fn step_up(&self, engine: &Engine, id: Option<&str>) -> Option<String> {
        let c = self.list().into_iter().find(|c| id.is_none_or(|id| c.id == id))?;
        match c.snapshot {
            Snapshot::Automation { before: Some(a), .. } => engine.first_step_up(&engine.resolve(&a).map_or(a.actions, |r| r.actions)),
            Snapshot::Script { before: Some(s), .. } => engine.first_step_up(&engine.resolve_script(&s).map_or(s.sequence, |r| r.sequence)),
            Snapshot::Scene { before: Some(s), .. } => engine.entities_step_up(&s.entities),
            Snapshot::Entity { id, before: Some(b) } => opener_into_area(&engine.hub, &id, b.area_id.as_deref()),
            Snapshot::Device { id, before: Some(b) } => opener_device_into_area(&engine.hub, &id, b.area_id.as_deref()),
            Snapshot::Entry { before: Some(b), .. } if b.domain == "group" => opener_into_group(&engine.hub, &Default::default(), &json!(b.options)),
            Snapshot::Replace(r) => r.opens(&engine.hub),
            _ => None,
        }
    }

    /// Undo a change: restore the snapshot.
    pub async fn undo(
        &self,
        hub: &Arc<Hub>,
        engine: &Arc<Engine>,
        integrations: Option<&Arc<crate::integrations::IntegrationManager>>,
        id: Option<&str>,
    ) -> Result<Value> {
        let list = self.list();
        if let Some(c) = list.iter().find(|c| id.is_none_or(|id| c.id == id)).filter(|c| matches!(c.snapshot, Snapshot::Replace(_))) {
            crate::replace::undo(hub, engine, integrations, self, c).await?;
            return Ok(undone(c));
        }
        let c = self.take(id)?;
        match c.snapshot.clone() {
            Snapshot::Automation { id, before } => match before {
                Some(a) => drop(engine.save(a)?),
                None => drop(engine.delete(&id)?),
            },
            Snapshot::Script { id, before } => match before {
                Some(s) => drop(engine.save_script(s)?),
                None => drop(engine.delete_script(&id)?),
            },
            Snapshot::Scene { id, before } => match before {
                Some(s) => drop(engine.save_scene(s)?),
                None => drop(engine.delete_scene(&id)?),
            },
            Snapshot::Entry { id, before } => {
                let im = integrations.ok_or_else(|| anyhow!("integrations unavailable"))?;
                match before {
                    Some(e) => {
                        if im.entries().iter().any(|x| x.entry_id == e.entry_id) {
                            im.update_entry(&e.entry_id, Some(e.title.clone()), Some(e.options.clone()), Some(e.enabled)).await?;
                        } else {
                            // Re-create with the same id.
                            hub.storage.set(&format!("config_entries/{}", e.entry_id), &e)?;
                            im.update_entry(&e.entry_id, None, None, Some(e.enabled)).await?;
                        }
                    }
                    None => im.delete_entry(&id).await?,
                }
            }
            Snapshot::Area { id, before } => match before {
                Some(a) => {
                    if hub.registry.update_area(&id, |x| *x = a.clone()).is_none() {
                        let n = hub.registry.create_area(&a.name, a.icon.clone(), a.floor.clone());
                        tracing::info!("undo re-created area as {}", n.id);
                    }
                }
                None => drop(hub.registry.delete_area(&id)),
            },
            Snapshot::Device { id, before } => {
                if let Some(d) = before {
                    hub.registry.update_device(&id, |x| *x = d);
                }
            }
            Snapshot::Entity { id, before } => {
                if let Some(e) = before {
                    hub.registry.update_entity(&id, |x| {
                        // Which hardware it is read from is not part of the edit: the device may
                        // have been replaced since.
                        let now = std::mem::replace(x, e);
                        if now.unique_id.is_some() {
                            (x.platform, x.unique_id, x.device_id) = (now.platform, now.unique_id, now.device_id);
                        }
                    });
                    hub.refresh_entity(&id);
                }
            }
            Snapshot::Dashboard { id, before } => match before {
                Some(d) => hub.storage.set(&format!("dashboards/{id}"), &d)?,
                None => drop(hub.storage.delete(&format!("dashboards/{id}"))?),
            },
            Snapshot::Floors { before } => super::labels::set_floors(hub, &before)?,
            Snapshot::Zone { id, before } => match before {
                Some(z) => drop(crate::integrations::zone::update(hub, &id, z)?),
                None => drop(crate::integrations::zone::delete(hub, &id)?),
            },
            Snapshot::Replace(_) => unreachable!("handled above"),
            Snapshot::Labels { before, entities } => {
                super::labels::set_labels(hub, &before)?;
                for (e, ids) in entities {
                    let _ = super::labels::set_entity_labels(hub, &e, ids);
                }
            }
        }
        Ok(undone(&c))
    }
}

fn undone(c: &Change) -> Value {
    json!({ "ok": true, "undone": c.id, "summary": c.summary, "ui_hint": { "kind": "undone", "summary": c.summary } })
}
