//! Entity / device / area registries (persisted).

use super::storage::Storage;
use super::types::slugify;
use anyhow::Result;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct EntityEntry {
    pub entity_id: String,
    #[serde(default)]
    pub unique_id: Option<String>,
    #[serde(default)]
    pub platform: String,
    /// User override of the friendly name.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub area_id: Option<String>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub hidden: bool,
    /// Extra names for voice/assistant matching ("telly", "big lamp").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Free-form, namespaced per-entity options (e.g. `ui.widget`,
    /// `ui.widget_options`). Stored as-is; never merged into state.
    #[serde(default)]
    pub options: serde_json::Map<String, serde_json::Value>,
}

/// Max serialized size of an entity's `options`.
pub const MAX_ENTITY_OPTIONS_BYTES: usize = 16 * 1024;

/// Apply an options patch: each top-level key is a namespace whose object
/// replaces the stored one; `null` removes the namespace.
pub fn merge_entity_options(
    current: &serde_json::Map<String, serde_json::Value>,
    patch: serde_json::Map<String, serde_json::Value>,
) -> Result<serde_json::Map<String, serde_json::Value>> {
    let mut out = current.clone();
    for (ns, v) in patch {
        if ns.is_empty() || ns.len() > 64 || !ns.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.') {
            anyhow::bail!("invalid options namespace '{ns}' (1-64 chars of a-z, 0-9, _ - .)");
        }
        match v {
            serde_json::Value::Null => {
                out.remove(&ns);
            }
            serde_json::Value::Object(_) => {
                out.insert(ns, v);
            }
            _ => anyhow::bail!("options.{ns} must be an object or null"),
        }
    }
    let size = serde_json::to_vec(&out)?.len();
    if size > MAX_ENTITY_OPTIONS_BYTES {
        anyhow::bail!("entity options too large ({size} bytes, max {MAX_ENTITY_OPTIONS_BYTES})");
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Area {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub floor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// Name chosen in Alfred; wins over the one the integration reports at every setup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_by_user: Option<String>,
    #[serde(default)]
    pub manufacturer: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub sw_version: Option<String>,
    #[serde(default)]
    pub area_id: Option<String>,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub identifiers: Vec<String>,
    /// Parent device (hub / bridge) this one talks through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_device: Option<String>,
    /// Device web UI ("Visit device").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hw_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
}

impl Device {
    /// Name it in Alfred: kept when the integration registers the device again.
    pub fn rename(&mut self, name: impl Into<String>) {
        self.name = name.into();
        self.name_by_user = Some(self.name.clone());
    }
}

const K_ENTITIES: &str = "registry/entities";
const K_DEVICES: &str = "registry/devices";
const K_AREAS: &str = "registry/areas";

pub struct Registry {
    storage: Storage,
    /// Serialises registry writes to storage, so the disk sync happens
    /// outside the map locks while a newer snapshot never loses to an older.
    save_lock: parking_lot::Mutex<()>,
    entities: RwLock<BTreeMap<String, EntityEntry>>,
    devices: RwLock<BTreeMap<String, Device>>,
    areas: RwLock<BTreeMap<String, Area>>,
    /// Bumped on every registry write; permission caches recompile when it moves.
    generation: std::sync::atomic::AtomicU64,
}

impl Registry {
    pub fn load(storage: Storage) -> Result<Self> {
        Ok(Self {
            entities: RwLock::new(storage.get(K_ENTITIES)?.unwrap_or_default()),
            devices: RwLock::new(storage.get(K_DEVICES)?.unwrap_or_default()),
            areas: RwLock::new(storage.get(K_AREAS)?.unwrap_or_default()),
            save_lock: parking_lot::Mutex::new(()),
            generation: std::sync::atomic::AtomicU64::new(0),
            storage,
        })
    }

    /// Persist `map` without holding its lock across the (synced) write: the
    /// snapshot is taken after acquiring `save_lock`, so saves land in order.
    fn save<T: Serialize + Clone>(&self, key: &str, map: &RwLock<T>, what: &str) {
        self.generation.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _order = self.save_lock.lock();
        let snapshot = map.read().clone();
        if let Err(e) = self.storage.set(key, &snapshot) {
            tracing::error!("saving {what} registry: {e:#}");
        }
    }
    fn save_entities(&self) {
        self.save(K_ENTITIES, &self.entities, "entity");
    }
    fn save_devices(&self) {
        self.save(K_DEVICES, &self.devices, "device");
    }
    fn save_areas(&self) {
        self.save(K_AREAS, &self.areas, "area");
    }

    /// Changes on every entity / device / area write (cheap cache key).
    pub fn generation(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Edit entities and devices together: all or nothing. `f` works on copies; they reach the
    /// disk in one transaction (with `extra` key / value pairs, e.g. a journal) before
    /// they are visible in memory, so neither an error nor a crash leaves half an edit.
    pub fn edit_atomic(
        &self,
        extra: &[(&str, serde_json::Value)],
        f: impl FnOnce(&mut BTreeMap<String, EntityEntry>, &mut BTreeMap<String, Device>) -> Result<()>,
    ) -> Result<()> {
        // Same order as `save` (save lock, then maps): never deadlocks with it.
        let _order = self.save_lock.lock();
        let mut entities = self.entities.write();
        let mut devices = self.devices.write();
        let (mut e, mut d) = (entities.clone(), devices.clone());
        f(&mut e, &mut d)?;
        let mut items = vec![(K_ENTITIES, serde_json::to_value(&e)?), (K_DEVICES, serde_json::to_value(&d)?)];
        items.extend(extra.iter().cloned());
        self.storage.set_many(&items)?;
        *entities = e;
        *devices = d;
        self.generation.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    // ---- entities ----

    pub fn entity(&self, entity_id: &str) -> Option<EntityEntry> {
        self.entities.read().get(entity_id).cloned()
    }

    pub fn entities(&self) -> Vec<EntityEntry> {
        self.entities.read().values().cloned().collect()
    }

    pub fn entity_by_unique_id(&self, platform: &str, unique_id: &str) -> Option<EntityEntry> {
        self.entities.read().values().find(|e| e.platform == platform && e.unique_id.as_deref() == Some(unique_id)).cloned()
    }

    /// Register (or find) an entity for `platform`/`unique_id`. When new, the
    /// entity id is `suggested` made unique. Returns the entry.
    pub fn get_or_create_entity(
        &self,
        platform: &str,
        unique_id: Option<&str>,
        suggested_id: &str,
        device_id: Option<String>,
        area_id: Option<String>,
    ) -> EntityEntry {
        // Lookup and insert under one write lock: two concurrent callers for
        // the same unique id must not both create it (`light.x` + `light.x_2`).
        let mut map = self.entities.write();
        if let Some(uid) = unique_id {
            if let Some(e) = map.values_mut().find(|e| e.platform == platform && e.unique_id.as_deref() == Some(uid)) {
                let mut dirty = false;
                if device_id.is_some() && e.device_id != device_id {
                    e.device_id = device_id;
                    dirty = true;
                }
                if e.area_id.is_none() && area_id.is_some() {
                    e.area_id = area_id;
                    dirty = true;
                }
                let out = e.clone();
                drop(map);
                if dirty {
                    self.save_entities();
                }
                return out;
            }
        }
        if unique_id.is_none() {
            if let Some(e) = map.get(suggested_id) {
                return e.clone();
            }
        }
        let entity_id = unique_entity_id(suggested_id, |id| map.contains_key(id));
        let e = EntityEntry {
            entity_id: entity_id.clone(),
            unique_id: unique_id.map(str::to_owned),
            platform: platform.to_owned(),
            device_id,
            area_id,
            ..Default::default()
        };
        map.insert(entity_id, e.clone());
        drop(map);
        self.save_entities();
        e
    }

    pub fn update_entity(&self, entity_id: &str, f: impl FnOnce(&mut EntityEntry)) -> Option<EntityEntry> {
        let mut map = self.entities.write();
        let e = map.entry(entity_id.to_owned()).or_insert_with(|| EntityEntry { entity_id: entity_id.to_owned(), ..Default::default() });
        f(e);
        let out = e.clone();
        drop(map);
        self.save_entities();
        Some(out)
    }

    pub fn remove_entity(&self, entity_id: &str) -> bool {
        let removed = self.entities.write().remove(entity_id).is_some();
        if removed {
            self.save_entities();
        }
        removed
    }

    /// Effective area of an entity: own override, else its device's area.
    pub fn entity_area(&self, entity_id: &str) -> Option<String> {
        let e = self.entity(entity_id)?;
        e.area_id.or_else(|| e.device_id.and_then(|d| self.device(&d)?.area_id))
    }

    pub fn entities_in_area(&self, area_id: &str) -> Vec<String> {
        let ents: Vec<String> = self.entities.read().keys().cloned().collect();
        ents.into_iter().filter(|id| self.entity_area(id).as_deref() == Some(area_id)).collect()
    }

    pub fn entities_of_device(&self, device_id: &str) -> Vec<String> {
        self.entities.read().values().filter(|e| e.device_id.as_deref() == Some(device_id)).map(|e| e.entity_id.clone()).collect()
    }

    // ---- devices ----

    pub fn device(&self, id: &str) -> Option<Device> {
        self.devices.read().get(id).cloned()
    }
    pub fn devices(&self) -> Vec<Device> {
        self.devices.read().values().cloned().collect()
    }
    /// Insert or merge a device (identified by id). User-set name/area are kept.
    pub fn upsert_device(&self, mut d: Device) -> Device {
        let mut map = self.devices.write();
        if let Some(old) = map.get(&d.id) {
            if old.area_id.is_some() {
                d.area_id = old.area_id.clone();
            }
            if let Some(n) = &old.name_by_user {
                d.rename(n.clone());
            }
        }
        map.insert(d.id.clone(), d.clone());
        drop(map);
        self.save_devices();
        d
    }
    pub fn update_device(&self, id: &str, f: impl FnOnce(&mut Device)) -> Option<Device> {
        let mut map = self.devices.write();
        let d = map.get_mut(id)?;
        f(d);
        let out = d.clone();
        drop(map);
        self.save_devices();
        Some(out)
    }

    // ---- areas ----

    pub fn areas(&self) -> Vec<Area> {
        self.areas.read().values().cloned().collect()
    }
    pub fn area(&self, id: &str) -> Option<Area> {
        self.areas.read().get(id).cloned()
    }
    pub fn area_by_name(&self, name: &str) -> Option<Area> {
        let n = name.to_lowercase();
        self.areas.read().values().find(|a| a.name.to_lowercase() == n || a.id == slugify(name)).cloned()
    }
    pub fn create_area(&self, name: &str, icon: Option<String>, floor: Option<String>) -> Area {
        let mut map = self.areas.write();
        let id = unique_entity_id(&slugify(name), |id| map.contains_key(id));
        let a = Area { id: id.clone(), name: name.to_owned(), icon, floor };
        map.insert(id, a.clone());
        drop(map);
        self.save_areas();
        a
    }
    /// Find area by name or create it.
    pub fn ensure_area(&self, name: &str) -> Area {
        self.area_by_name(name).unwrap_or_else(|| self.create_area(name, None, None))
    }
    pub fn update_area(&self, id: &str, f: impl FnOnce(&mut Area)) -> Option<Area> {
        let mut map = self.areas.write();
        let a = map.get_mut(id)?;
        f(a);
        let out = a.clone();
        drop(map);
        self.save_areas();
        Some(out)
    }
    pub fn delete_area(&self, id: &str) -> bool {
        let removed = self.areas.write().remove(id).is_some();
        if removed {
            self.save_areas();
            let mut changed = false;
            for e in self.entities.write().values_mut() {
                if e.area_id.as_deref() == Some(id) {
                    e.area_id = None;
                    changed = true;
                }
            }
            if changed {
                self.save_entities();
            }
            let mut dchanged = false;
            for d in self.devices.write().values_mut() {
                if d.area_id.as_deref() == Some(id) {
                    d.area_id = None;
                    dchanged = true;
                }
            }
            if dchanged {
                self.save_devices();
            }
        }
        removed
    }
}

/// `base`, `base_2`, `base_3`... first one not taken.
fn unique_entity_id(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_owned();
    }
    (2..).map(|n| format!("{base}_{n}")).find(|c| !taken(c)).expect("infinite iterator")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_get_or_create_makes_one_entity() {
        let (s, _d) = Storage::temp();
        let r = std::sync::Arc::new(Registry::load(s).unwrap());
        let ids: Vec<String> = (0..8)
            .map(|_| {
                let r = r.clone();
                std::thread::spawn(move || r.get_or_create_entity("demo", Some("same"), "light.race", None, None).entity_id)
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect();
        assert!(ids.iter().all(|i| i == "light.race"), "{ids:?}");
        assert_eq!(r.entities().len(), 1);
    }

    #[test]
    fn unique_id_stable_and_collision_free() {
        let (s, _d) = Storage::temp();
        let r = Registry::load(s.clone()).unwrap();
        let a = r.get_or_create_entity("demo", Some("u1"), "light.lamp", None, None);
        let b = r.get_or_create_entity("demo", Some("u2"), "light.lamp", None, None);
        let a2 = r.get_or_create_entity("demo", Some("u1"), "light.other", None, None);
        assert_eq!(a.entity_id, "light.lamp");
        assert_eq!(b.entity_id, "light.lamp_2");
        assert_eq!(a2.entity_id, "light.lamp");
        // persisted
        let r2 = Registry::load(s).unwrap();
        assert_eq!(r2.entities().len(), 2);
    }

    #[test]
    fn entity_options_merge_validate_persist() {
        let (s, _d) = Storage::temp();
        let r = Registry::load(s.clone()).unwrap();
        r.get_or_create_entity("demo", Some("u"), "climate.t", None, None);
        let patch: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({"ui": {"widget": "thermostat_dial", "widget_options": {"show_schedule": true}}, "voice": {"x": 1}}))
                .unwrap();
        let o = merge_entity_options(&Default::default(), patch).unwrap();
        r.update_entity("climate.t", |e| e.options = o);
        let e = Registry::load(s).unwrap().entity("climate.t").unwrap();
        assert_eq!(e.options["ui"]["widget"], "thermostat_dial");
        // null removes a namespace, other namespaces kept
        let o = merge_entity_options(&e.options, serde_json::from_value(serde_json::json!({"voice": null})).unwrap()).unwrap();
        assert!(o.get("voice").is_none() && o.get("ui").is_some());
        assert!(merge_entity_options(&o, serde_json::from_value(serde_json::json!({"ui": "x"})).unwrap()).is_err());
        assert!(merge_entity_options(&o, serde_json::from_value(serde_json::json!({"": {}})).unwrap()).is_err());
        let big = "x".repeat(MAX_ENTITY_OPTIONS_BYTES);
        assert!(merge_entity_options(&o, serde_json::from_value(serde_json::json!({"ui": {"blob": big}})).unwrap())
            .unwrap_err()
            .to_string()
            .contains("too large"));
    }

    #[test]
    fn area_membership_via_device() {
        let (s, _d) = Storage::temp();
        let r = Registry::load(s).unwrap();
        let area = r.create_area("Living Room", None, None);
        r.upsert_device(Device { id: "d1".into(), name: "Hue".into(), area_id: Some(area.id.clone()), ..Default::default() });
        r.get_or_create_entity("demo", Some("u"), "light.hue", Some("d1".into()), None);
        assert_eq!(r.entities_in_area("living_room"), vec!["light.hue"]);
        assert!(r.delete_area("living_room"));
        assert!(r.entities_in_area("living_room").is_empty());
    }
}
