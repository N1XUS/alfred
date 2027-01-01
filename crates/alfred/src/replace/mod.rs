//! Replace a device and keep its entities (`device.replace`, docs/replace-device.md).
//!
//! Everything in Alfred is keyed by entity id; integrations find their entities again by
//! `(platform, unique_id)`. So the two devices swap that hardware identity between matched
//! registry entries, in one atomic registry write: the new hardware then reports under the
//! old entity ids, and history, scenes, dashboards, the house plan and learning need no
//! change. Only references to the device id itself are rewritten ([`refs`]). Undo is the same
//! swap again.
//!
//! Order: stop what still holds the entity ids → registry write (with a journal of the
//! rest) → states, references, undo log → start again. A crash before the write changed
//! nothing; after it, [`finish_pending`] completes the rest at the next start.

pub mod matching;
pub mod refs;
#[cfg(test)]
mod tests;

use crate::ai::tools::undo::{Change, Snapshot, UndoLog};
use crate::ai::tools::Toolbox;
use crate::automation::Engine;
use crate::core::registry::{Device, EntityEntry};
use crate::core::{Access, Attributes, Context, Event, Hub, STATE_UNAVAILABLE};
use crate::i18n::{self, Msg};
use crate::integrations::IntegrationManager;
use anyhow::{anyhow, bail, Result};
use matching::{Matches, Unmatched};
use refs::{Kind, Ref, Swap};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// Steps after the registry write still to do (removed when done).
pub const K_PENDING: &str = "registry/replace_pending";
/// How long the call waits for stopped integrations to come back.
const RESUME_WAIT: Duration = Duration::from_secs(15);

/// One replacement (or undo) at a time.
static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Which hardware an entity is read from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Identity {
    platform: String,
    unique_id: Option<String>,
    device_id: Option<String>,
}

impl Identity {
    fn of(e: &EntityEntry) -> Self {
        Self { platform: e.platform.clone(), unique_id: e.unique_id.clone(), device_id: e.device_id.clone() }
    }
    fn put(&self, e: &mut EntityEntry) {
        e.platform.clone_from(&self.platform);
        e.unique_id.clone_from(&self.unique_id);
        e.device_id.clone_from(&self.device_id);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Pair {
    /// The old device's entity id: the one in use everywhere, now read from the new hardware.
    entity_id: String,
    /// The id the new device had got; the old hardware's from now on.
    other: String,
    old: Identity,
    new: Identity,
    /// Displayed names before. The old one is pinned as the entity's name when it had none
    /// of its own (`pin`), else it would change to what the new hardware calls it.
    old_name: Option<String>,
    new_name: Option<String>,
    pin: bool,
}

/// What the user sees of a device, as opposed to what the hardware says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Role {
    name: String,
    name_by_user: Option<String>,
    area_id: Option<String>,
}

impl Role {
    fn of(d: &Device) -> Self {
        Self { name: d.name.clone(), name_by_user: d.name_by_user.clone(), area_id: d.area_id.clone() }
    }
    /// Change `d` from `from` to `to`, keeping what was edited in between.
    fn shift(d: &mut Device, from: &Role, to: &Role) {
        if d.name == from.name && d.name_by_user == from.name_by_user {
            d.name.clone_from(&to.name);
            d.name_by_user.clone_from(&to.name_by_user);
        }
        if d.area_id == from.area_id {
            d.area_id.clone_from(&to.area_id);
        }
    }
}

/// A replacement: all that is needed to do it, finish it after a crash, and undo it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Replaced {
    old_device_id: String,
    new_device_id: String,
    pairs: Vec<Pair>,
    old_role: Role,
    new_role: Role,
    /// Entities that remain on the old / new hardware.
    old_stay: Vec<String>,
    new_stay: Vec<String>,
    refs: Vec<Ref>,
}

impl Replaced {
    /// Swapping back is a replacement too: does it concern something that opens?
    pub fn opens(&self, hub: &Hub) -> Option<String> {
        let data = json!({ "old_device_id": self.new_device_id, "new_device_id": self.old_device_id });
        crate::auth::perm::replaced_entries(hub, "device", "replace", data.as_object()?).into_iter().next().map(|e| format!("device.replace {e}"))
    }
    fn there(&self) -> Swap<'_> {
        Swap { from: &self.old_device_id, to: &self.new_device_id, stay: &self.old_stay }
    }
    fn back(&self) -> Swap<'_> {
        Swap { from: &self.new_device_id, to: &self.old_device_id, stay: &self.new_stay }
    }
    /// (old device, new device) after the replacement: they trade names, and rooms when the
    /// old one had a room.
    fn roles_after(&self) -> (Role, Role) {
        let named = |r: &Role, area_id: &Option<String>| Role { name: r.name.clone(), name_by_user: Some(r.name.clone()), area_id: area_id.clone() };
        let (o, n) = (&self.old_role, &self.new_role);
        match o.area_id {
            Some(_) => (named(n, &n.area_id), named(o, &o.area_id)),
            None => (named(n, &None), named(o, &n.area_id)),
        }
    }
    fn entity_ids(&self) -> Vec<String> {
        self.pairs.iter().flat_map(|p| [p.entity_id.clone(), p.other.clone()]).collect()
    }

    /// The registry part, inside [`crate::core::registry::Registry::edit_atomic`].
    fn edit(&self, undo: bool, entities: &mut BTreeMap<String, EntityEntry>, devices: &mut BTreeMap<String, Device>) -> Result<()> {
        let changed = || i18n::error(Msg::new("replace.error.changed"));
        for p in &self.pairs {
            let (keep, other) = if undo { (&p.new, &p.old) } else { (&p.old, &p.new) };
            for (id, now, next) in [(&p.entity_id, keep, other), (&p.other, other, keep)] {
                let e = entities.get_mut(id).filter(|e| Identity::of(e) == *now).ok_or_else(changed)?;
                next.put(e);
            }
            let e = entities.get_mut(&p.entity_id).ok_or_else(changed)?;
            if p.pin && !undo {
                e.name.clone_from(&p.old_name);
            } else if p.pin && e.name == p.old_name {
                e.name = None;
            }
        }
        let (old_after, new_after) = self.roles_after();
        for (id, before, after) in [(&self.old_device_id, &self.old_role, &old_after), (&self.new_device_id, &self.new_role, &new_after)] {
            let d = devices.get_mut(id).ok_or_else(changed)?;
            let (from, to) = if undo { (after, before) } else { (before, after) };
            Role::shift(d, from, to);
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Pending {
    undo: bool,
    record: Replaced,
    change: Change,
}

struct Plan {
    record: Replaced,
    matches: Matches,
    old: Device,
    new: Device,
}

fn fail<T>(key: &'static str) -> Result<T> {
    Err(i18n::error(Msg::new(key)))
}

/// `a` is reached through `b` (bridge, hub), directly or not.
fn behind(hub: &Hub, a: &Device, b: &str) -> bool {
    let (mut via, mut seen) = (a.via_device.clone(), HashSet::new());
    while let Some(v) = via {
        if v == b {
            return true;
        }
        if !seen.insert(v.clone()) {
            return false;
        }
        via = hub.registry.device(&v).and_then(|d| d.via_device);
    }
    false
}

fn plan(hub: &Hub, engine: &Engine, old_id: &str, new_id: &str) -> Result<Plan> {
    let device = |id: &str| hub.registry.device(id).ok_or_else(|| i18n::error(Msg::new("replace.error.unknown").p("id", id)));
    let (old, new) = (device(old_id)?, device(new_id)?);
    if old_id == new_id {
        return fail("replace.error.same");
    }
    if [&old, &new].iter().any(|d| d.platform == crate::mobile::PLATFORM) {
        return fail("replace.error.phone");
    }
    if behind(hub, &old, new_id) || behind(hub, &new, old_id) {
        return fail("replace.error.parent");
    }
    let entries = |id: &str| hub.registry.entities().into_iter().filter(|e| e.device_id.as_deref() == Some(id)).collect::<Vec<_>>();
    let matches = matching::pair_up(hub, &old, &entries(old_id), &new, &entries(new_id));
    if matches.pairs.is_empty() {
        return fail("replace.error.no_match");
    }
    let shown = |id: &str| hub.states.get(id).and_then(|s| s.attributes.get("friendly_name").and_then(Value::as_str).map(str::to_owned));
    let ids = |l: &[Unmatched]| l.iter().map(|u| u.entity_id.clone()).collect::<Vec<_>>();
    let mut record = Replaced {
        old_device_id: old_id.to_owned(),
        new_device_id: new_id.to_owned(),
        pairs: matches
            .pairs
            .iter()
            .map(|(o, n)| {
                let old_name = shown(&o.entity_id);
                Pair {
                    entity_id: o.entity_id.clone(),
                    other: n.entity_id.clone(),
                    old: Identity::of(o),
                    new: Identity::of(n),
                    pin: o.name.is_none() && old_name.is_some(),
                    old_name,
                    new_name: shown(&n.entity_id),
                }
            })
            .collect(),
        old_role: Role::of(&old),
        new_role: Role::of(&new),
        old_stay: ids(&matches.old),
        new_stay: ids(&matches.new),
        refs: vec![],
    };
    record.refs = refs::collect(hub, engine, record.there())?;
    Ok(Plan { record, matches, old, new })
}

impl Plan {
    fn json(&self, hub: &Hub, engine: &Engine) -> Value {
        let r = &self.record;
        let dev = |d: &Device| json!({ "id": d.id, "name": d.name, "area_id": d.area_id, "manufacturer": d.manufacturer, "model": d.model });
        let named = |id: &str, name: &Option<String>| name.clone().or_else(|| hub.registry.entity(id)?.name).unwrap_or_else(|| id.to_owned());
        let refs = |k: Kind| r.refs.iter().filter(|x| x.kind == k).map(|x| json!({ "id": x.id, "name": x.name })).collect::<Vec<_>>();
        // Already built on the new device's own entity ids: those go to the old hardware.
        let others: HashSet<&str> = r.pairs.iter().map(|p| p.other.as_str()).collect();
        let overview = crate::automation::related::device_overview(hub, engine, &self.new.id, &|_| true, 1).unwrap_or_default();
        let mut in_use = vec![];
        for (kind, list, name) in [("automation", "automations", "alias"), ("script", "scripts", "alias"), ("scene", "scenes", "name")] {
            for x in overview[list].as_array().into_iter().flatten() {
                let hit = x["uses"].as_array().is_some_and(|u| u.iter().filter_map(Value::as_str).any(|u| others.contains(u)));
                if hit {
                    in_use.push(json!({ "kind": kind, "id": x["id"], "name": x[name] }));
                }
            }
        }
        json!({
            "old": dev(&self.old),
            "new": dev(&self.new),
            "pairs": r.pairs.iter().map(|p| json!({
                "entity_id": p.entity_id, "name": named(&p.entity_id, &p.old_name),
                "new_entity_id": p.other, "new_name": named(&p.other, &p.new_name),
            })).collect::<Vec<_>>(),
            "not_matched": { "old": self.matches.old, "new": self.matches.new },
            "references": { "automations": refs(Kind::Automation), "scripts": refs(Kind::Script), "dashboards": refs(Kind::Dashboard) },
            "new_in_use": in_use,
        })
    }
}

/// Swap (or swap back) what a [`Replaced`] describes. `change` is its undo record.
async fn carry_out(
    hub: &Arc<Hub>,
    engine: &Arc<Engine>,
    integrations: Option<&Arc<IntegrationManager>>,
    log: &UndoLog,
    record: &Replaced,
    change: &Change,
    undo: bool,
) -> Result<Vec<String>> {
    let ids = record.entity_ids();
    let plugins = integrations.and_then(|im| im.plugins());
    let entries: Vec<EntityEntry> = ids.iter().filter_map(|id| hub.registry.entity(id)).collect();
    let mut platforms: Vec<String> = entries.iter().map(|e| e.platform.clone()).collect();
    platforms.sort();
    platforms.dedup();
    // Nothing that runs may still write to (or route commands for) the old assignment.
    let stopped_plugins = match &plugins {
        Some(p) => p.suspend(&platforms).await,
        None => vec![],
    };
    let stopped = integrations.map(|im| im.suspend(&entries)).unwrap_or_default();

    let pending = Pending { undo, record: record.clone(), change: change.clone() };
    let swapped = serde_json::to_value(&pending)
        .map_err(anyhow::Error::from)
        .and_then(|journal| hub.registry.edit_atomic(&[(K_PENDING, journal)], |e, d| record.edit(undo, e, d)));
    let result = match swapped {
        Ok(()) => {
            if let Some(p) = &plugins {
                p.reassign(&ids);
            }
            swap_states(hub, record, undo);
            finish(hub, engine, log, &pending)
        }
        Err(e) => Err(e),
    };
    if let Some(p) = &plugins {
        for id in &stopped_plugins {
            p.start_plugin(id);
        }
    }
    if let Some(im) = integrations {
        im.resume(stopped, RESUME_WAIT).await;
    }
    for t in ["entity_registry_updated", "device_registry_updated"] {
        hub.bus.fire(Event::new(t, json!({}), Context::new()));
    }
    result
}

/// Both ids wait for their new hardware: unavailable, with the attributes (class, unit,
/// options…) of what they are read from now, and no owner until it registers again.
fn swap_states(hub: &Hub, record: &Replaced, undo: bool) {
    for p in &record.pairs {
        let (keep, other) = (hub.states.get(&p.entity_id), hub.states.get(&p.other));
        let attrs = |from: &Option<crate::core::State>, own: &Option<crate::core::State>| from.as_ref().or(own.as_ref()).map(|s| s.attributes.clone());
        let next = [(&p.entity_id, attrs(&other, &keep), &p.old_name), (&p.other, attrs(&keep, &other), if undo { &p.new_name } else { &p.old_name })];
        for (id, attrs, name) in next {
            hub.services.remove_owner(id);
            let Some(mut attrs) = attrs else { continue };
            if attrs.get("state_class").and_then(Value::as_str).is_some_and(|c| c.starts_with("total")) {
                if let Err(e) = crate::core::statistics::mark_replaced(hub, id) {
                    tracing::warn!("{id}: marking the new meter: {e:#}");
                }
            }
            match name {
                Some(n) => drop(attrs.insert("friendly_name".into(), json!(n))),
                None => drop(attrs.remove("friendly_name")),
            }
            set_unavailable(hub, id, attrs);
        }
    }
}

fn set_unavailable(hub: &Hub, id: &str, attrs: Attributes) {
    if hub.set_state(id, STATE_UNAVAILABLE, attrs, Context::new()).is_none() {
        // Disabled entities have no state.
        hub.states.remove(id, Context::new());
    }
}

/// What follows the registry write; repeatable. Returns references that could not be saved.
fn finish(hub: &Hub, engine: &Arc<Engine>, log: &UndoLog, p: &Pending) -> Result<Vec<String>> {
    let failed = refs::rewrite(hub, engine, &p.record.refs, p.record.there(), p.undo.then(|| p.record.back()));
    if p.undo {
        log.forget(&p.change.id)?;
    } else {
        log.record(p.change.clone())?;
    }
    hub.storage.delete(K_PENDING)?;
    Ok(failed)
}

/// At start, after the automations are loaded: complete a replacement the hub was
/// stopped in the middle of.
pub fn finish_pending(t: &Toolbox) {
    match t.hub.storage.get::<Pending>(K_PENDING) {
        Ok(Some(p)) => {
            tracing::info!("finishing an interrupted device replacement: {}", p.change.summary);
            if let Err(e) = finish(&t.hub, &t.engine, &t.undo, &p) {
                tracing::error!("finishing the device replacement: {e:#}");
            }
        }
        Ok(None) => {}
        Err(e) => tracing::error!("interrupted device replacement unreadable: {e:#}"),
    }
}

/// `device.replace`.
pub async fn replace(t: &Toolbox, old_id: &str, new_id: &str, dry_run: bool, user_id: Option<String>) -> Result<Value> {
    let _one = BUSY.lock().await;
    let (hub, engine) = (&t.hub, &t.engine);
    let plan = plan(hub, engine, old_id, new_id)?;
    let mut out = plan.json(hub, engine);
    out["dry_run"] = json!(dry_run);
    if dry_run {
        return Ok(out);
    }
    let summary = format!("Replaced \"{}\" with \"{}\"", plan.old.name, plan.new.name);
    let change = Change::new(user_id, "device.replace", summary.clone(), Snapshot::Replace(Box::new(plan.record.clone())));
    let im = t.ext().ok().map(|e| e.integrations.clone());
    let failed = carry_out(hub, engine, im.as_ref(), &t.undo, &plan.record, &change, false).await?;
    tracing::info!("{summary}: {} entities moved", plan.record.pairs.len());
    out["failed"] = json!(failed);
    out["undo_id"] = json!(change.id);
    out["summary"] = json!(summary);
    out["ui_hint"] = json!({ "kind": "config_changed", "summary": summary, "undo_id": change.id });
    Ok(out)
}

/// Undo of a replacement ([`UndoLog::undo`]). The change stays in the log if it fails.
pub async fn undo(hub: &Arc<Hub>, engine: &Arc<Engine>, integrations: Option<&Arc<IntegrationManager>>, log: &UndoLog, change: &Change) -> Result<()> {
    let (hub, engine, im, log, change) = (hub.clone(), engine.clone(), integrations.cloned(), log.clone(), change.clone());
    // Like the replacement itself: never left half-way by a caller that goes away.
    let failed = tokio::spawn(async move {
        let _one = BUSY.lock().await;
        let Snapshot::Replace(record) = &change.snapshot else { bail!("not a device replacement") };
        carry_out(&hub, &engine, im.as_ref(), &log, record, &change, true).await
    })
    .await??;
    if !failed.is_empty() {
        bail!("the devices are swapped back, but these could not be saved: {}", failed.join("; "));
    }
    Ok(())
}

pub fn register(t: &Arc<Toolbox>) {
    let weak = Arc::downgrade(t);
    t.hub.register_service_access(
        Access::Admin,
        "device",
        "replace",
        "Replace a device",
        "Put a new device in the place of an old one: it takes over the old one's name, room, entity ids, history, automations, scenes and dashboards. \
         Always call with dry_run first and show the user the result: {pairs (entities that move), not_matched {old, new} (reason no_match | no_unique_id | ambiguous), \
         references (automations, scripts, dashboards whose device id will change), new_in_use (already built on the new device's entities: they would follow the old hardware)}. \
         Undo with undo_change. Phones cannot be replaced this way.",
        json!({
            "old_device_id": { "description": "device id to replace", "required": true },
            "new_device_id": { "description": "device id that takes its place (already added to Alfred)", "required": true },
            "dry_run": { "description": "only report what would change", "selector": { "boolean": {} } },
        }),
        Arc::new(move |_hub, call| {
            let weak = weak.clone();
            Box::pin(async move {
                let t = weak.upgrade().ok_or_else(|| anyhow!("hub is shutting down"))?;
                let id = |k: &str| call.get_str(k).map(str::to_owned).ok_or_else(|| anyhow!("{k} required"));
                let dry_run = match call.data.get("dry_run") {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(b)) => *b,
                    Some(_) => bail!("dry_run must be true or false"),
                };
                let (old, new) = (id("old_device_id")?, id("new_device_id")?);
                let user = call.context.user_id.clone();
                // Runs to the end even if the caller goes away half-way (closed browser tab).
                tokio::spawn(async move { replace(&t, &old, &new, dry_run, user).await }).await?
            })
        }),
    );
}
