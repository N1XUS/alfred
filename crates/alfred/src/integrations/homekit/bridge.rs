//! Bridge runtime: accessory database built from hub entities, value cache,
//! event fan-out to HAP sessions, controller writes → service calls, mDNS
//! advertisement and persistence of pairing data.

use super::mapping::{self, Filter};
use super::model::{Accessory, Bind, Char};
use super::pairing::Persist;
use crate::core::{Context, Hub, State, Target};
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use tokio::sync::broadcast;

/// HAP limit: 150 accessories per bridge (bridge itself included).
pub const MAX_ACCESSORIES: usize = 150;

/// Characteristic changes: (origin connection, [(aid, iid, value)]).
pub type EventBatch = Arc<(u64, Vec<(u64, u64, Value)>)>;

#[derive(Default)]
pub struct Db {
    pub accessories: Vec<Accessory>,
    pub by_entity: HashMap<String, usize>,
    /// TVs matched by the filter but needing accessory mode.
    pub needs_accessory_mode: Vec<String>,
    /// Entities dropped by the 150-accessory limit.
    pub truncated: Vec<String>,
}

impl Db {
    pub fn get(&self, aid: u64) -> Option<&Accessory> {
        self.accessories.iter().find(|a| a.aid == aid)
    }
}

pub struct Bridge {
    pub hub: Arc<Hub>,
    pub entry_id: String,
    pub name: String,
    pub port: u16,
    /// Accessory mode: the single entity exposed (aid 1).
    pub entity: Option<String>,
    pub filter: Filter,
    pub persist: Mutex<Persist>,
    pub db: RwLock<Arc<Db>>,
    cache: Mutex<HashMap<(u64, u64), Value>>,
    pub events: broadcast::Sender<EventBatch>,
    /// Controller ids whose sessions must close (pairing removed / reset).
    pub kicks: broadcast::Sender<String>,
    /// Connection currently running pair-setup (HAP allows one at a time).
    pub setup_owner: Mutex<Option<u64>>,
    /// Idle limit (ms) for connections before pair-verify (see `server::IDLE_BEFORE_VERIFY`).
    pub idle_before_verify_ms: AtomicU64,
    pub next_conn: AtomicU64,
    pub sessions: Mutex<BTreeMap<u64, String>>,
    advert: Mutex<Option<super::advertise::Advert>>,
}

pub fn storage_key(entry_id: &str) -> String {
    format!("homekit/{entry_id}")
}

impl Bridge {
    pub fn new(hub: Arc<Hub>, entry_id: &str, name: &str, port: u16, entity: Option<String>, filter: Filter) -> Arc<Self> {
        let key = storage_key(entry_id);
        let persist = match hub.storage.get::<Persist>(&key) {
            Ok(Some(p)) => p,
            _ => {
                let p = Persist::generate();
                if let Err(e) = hub.storage.set(&key, &p) {
                    tracing::error!("homekit: saving pairing data: {e:#}");
                }
                p
            }
        };
        let (events, _) = broadcast::channel(256);
        let (kicks, _) = broadcast::channel(16);
        Arc::new(Self {
            hub,
            entry_id: entry_id.into(),
            name: name.into(),
            port,
            entity,
            filter,
            persist: Mutex::new(persist),
            db: RwLock::new(Arc::new(Db::default())),
            cache: Mutex::new(HashMap::new()),
            events,
            kicks,
            setup_owner: Mutex::new(None),
            idle_before_verify_ms: AtomicU64::new(super::server::IDLE_BEFORE_VERIFY.as_millis() as u64),
            next_conn: AtomicU64::new(1),
            sessions: Mutex::new(BTreeMap::new()),
            advert: Mutex::new(None),
        })
    }

    pub fn save(&self) {
        let p = self.persist.lock().clone();
        if let Err(e) = self.hub.storage.set(&storage_key(&self.entry_id), &p) {
            tracing::error!("homekit: saving pairing data: {e:#}");
        }
    }

    pub fn category(&self) -> u8 {
        if self.entity.is_some() {
            self.db.read().accessories.first().map_or(super::model::category::OTHER, |a| a.category)
        } else {
            super::model::category::BRIDGE
        }
    }

    fn firmware(&self) -> &'static str {
        self.hub.version
    }

    fn area_names(&self, entity_id: &str) -> Vec<String> {
        let reg = &self.hub.registry;
        let area = reg.entity_area(entity_id).or_else(|| reg.entity(entity_id)?.device_id.and_then(|d| reg.device(&d)?.area_id));
        match area {
            Some(id) => {
                let name = reg.area(&id).map(|a| a.name);
                std::iter::once(id).chain(name).collect()
            }
            None => vec![],
        }
    }

    /// Whether an entity would be exposed by this bridge's filter (any kind).
    pub fn wants(&self, s: &State) -> bool {
        match &self.entity {
            Some(e) => *e == s.entity_id,
            None => {
                if self.hub.registry.entity(&s.entity_id).is_some_and(|e| e.hidden || e.disabled) {
                    return false;
                }
                self.filter.matches(&s.entity_id, &self.area_names(&s.entity_id)) && mapping::kind(s, Some(&self.hub)).is_some()
            }
        }
    }

    /// Rebuild the accessory database from current states. Returns true when
    /// the configuration (`c#`) changed.
    pub fn rebuild(&self) -> bool {
        let mut states = self.hub.states.all();
        states.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
        let mut db = Db::default();
        let fw = self.firmware();
        let mut aids_changed = false;
        if let Some(e) = &self.entity {
            if let Some(acc) = states.iter().find(|s| &s.entity_id == e).and_then(|s| mapping::build(1, s, Some(&self.hub), fw)) {
                db.by_entity.insert(e.clone(), 0);
                db.accessories.push(acc);
            }
        } else {
            let pid = self.persist.lock().pairing_id.clone();
            db.accessories.push(mapping::bridge_accessory(&self.name, &pid, fw));
            let mut p = self.persist.lock();
            for s in &states {
                if !self.wants(s) {
                    continue;
                }
                let Some(kind) = mapping::kind(s, Some(&self.hub)) else { continue };
                if mapping::ACCESSORY_ONLY.contains(&kind) {
                    db.needs_accessory_mode.push(s.entity_id.clone());
                    continue;
                }
                if db.accessories.len() >= MAX_ACCESSORIES {
                    db.truncated.push(s.entity_id.clone());
                    continue;
                }
                let aid = match p.aids.get(&s.entity_id) {
                    Some(a) => *a,
                    None => {
                        let a = p.next_aid;
                        p.next_aid += 1;
                        p.aids.insert(s.entity_id.clone(), a);
                        aids_changed = true;
                        a
                    }
                };
                if let Some(acc) = mapping::build(aid, s, Some(&self.hub), fw) {
                    db.by_entity.insert(s.entity_id.clone(), db.accessories.len());
                    db.accessories.push(acc);
                }
            }
            if !db.truncated.is_empty() {
                tracing::warn!("homekit {}: {} entities over the {MAX_ACCESSORIES}-accessory limit are not exposed", self.name, db.truncated.len());
            }
        }
        let sig: String = db.accessories.iter().map(Accessory::signature).collect::<Vec<_>>().join("|");
        let hash = hex::encode(&<sha2::Sha256 as sha2::Digest>::digest(sig.as_bytes())[..8]);
        let changed = {
            let mut p = self.persist.lock();
            if p.config_hash == hash {
                false
            } else {
                if !p.config_hash.is_empty() {
                    p.config_num = p.config_num % 65535 + 1;
                }
                p.config_hash = hash;
                true
            }
        };
        if changed || aids_changed {
            self.save();
        }
        // Fresh value cache.
        let mut cache = HashMap::new();
        for acc in &db.accessories {
            let st = acc.entity_id.as_ref().and_then(|e| self.hub.states.get(e));
            for c in acc.chars() {
                if c.readable() {
                    cache.insert((acc.aid, c.iid), compute(acc, c, st.as_ref()));
                }
            }
        }
        *self.cache.lock() = cache;
        *self.db.write() = Arc::new(db);
        changed
    }

    /// Current value of a characteristic.
    pub fn value(&self, acc: &Accessory, c: &Char) -> Value {
        if let Some(v) = self.cache.lock().get(&(acc.aid, c.iid)) {
            return v.clone();
        }
        let st = acc.entity_id.as_ref().and_then(|e| self.hub.states.get(e));
        compute(acc, c, st.as_ref())
    }

    /// State change of an exposed entity: refresh values, emit events.
    /// Returns true when the accessory structure changed (rebuild needed).
    pub fn on_state(&self, s: &State) -> bool {
        let db = self.db.read().clone();
        let Some(&idx) = db.by_entity.get(&s.entity_id) else { return false };
        let acc = &db.accessories[idx];
        if s.is_unavailable() {
            return false;
        }
        if mapping::build(acc.aid, s, Some(&self.hub), self.firmware()).is_none_or(|n| n.signature() != acc.signature()) {
            return true;
        }
        let mut changes = vec![];
        {
            let mut cache = self.cache.lock();
            for c in acc.chars() {
                if !c.readable() {
                    continue;
                }
                let v = compute(acc, c, Some(s));
                if cache.get(&(acc.aid, c.iid)) != Some(&v) {
                    cache.insert((acc.aid, c.iid), v.clone());
                    if c.notifies() {
                        changes.push((acc.aid, c.iid, v));
                    }
                }
            }
        }
        if !changes.is_empty() {
            let _ = self.events.send(Arc::new((0, changes)));
        }
        false
    }

    /// Controller writes `(aid, iid, coerced value)` from connection `conn`.
    pub fn write(self: &Arc<Self>, conn: u64, writes: Vec<(u64, u64, Value)>) {
        let db = self.db.read().clone();
        let mut by_aid: BTreeMap<u64, Vec<(&'static str, u64, Value)>> = BTreeMap::new();
        for (aid, iid, v) in writes {
            let Some(c) = db.get(aid).and_then(|a| a.char(iid)) else { continue };
            if let Bind::Role(r) = c.bind {
                by_aid.entry(aid).or_default().push((r, iid, v));
            }
        }
        let mut echoed = vec![];
        for (aid, ws) in by_aid {
            let Some(acc) = db.get(aid) else { continue };
            let Some(eid) = &acc.entity_id else { continue };
            let Some(st) = self.hub.states.get(eid) else { continue };
            let calls = {
                let cache = self.cache.lock();
                let cur = |role: &str| acc.chars().find(|c| c.bind == Bind::Role(match_role(role))).and_then(|c| cache.get(&(aid, c.iid)).cloned());
                let roles: Vec<(&str, Value)> = ws.iter().map(|(r, _, v)| (*r, v.clone())).collect();
                mapping::write(acc, &st, &roles, &cur)
            };
            {
                let mut cache = self.cache.lock();
                for (_, iid, v) in &ws {
                    if acc.char(*iid).is_some_and(Char::readable) {
                        cache.insert((aid, *iid), v.clone());
                        echoed.push((aid, *iid, v.clone()));
                    }
                }
            }
            if acc.kind == "stateless" {
                if let Some(c) = acc.chars().find(|c| c.bind == Bind::Role("on")) {
                    let (me, iid) = (self.clone(), c.iid);
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                        me.cache.lock().insert((aid, iid), json!(false));
                        let _ = me.events.send(Arc::new((0, vec![(aid, iid, json!(false))])));
                    });
                }
            }
            for c in calls {
                let hub = self.hub.clone();
                tokio::spawn(async move {
                    let target = Target { entity_id: vec![c.entity_id.clone()], ..Default::default() };
                    if let Err(e) = hub.call_service(&c.domain, &c.service, target, c.data, Context::new()).await {
                        tracing::warn!("homekit: {}.{} for {}: {e:#}", c.domain, c.service, c.entity_id);
                    }
                });
            }
        }
        // Other sessions see the written values right away.
        let changes: Vec<_> = echoed.into_iter().filter(|(aid, iid, _)| db.get(*aid).and_then(|a| a.char(*iid)).is_some_and(Char::notifies)).collect();
        if !changes.is_empty() {
            let _ = self.events.send(Arc::new((conn, changes)));
        }
    }

    /// (Re-)announce `_hap._tcp` with current `c#` / `sf`.
    pub fn advertise(&self) {
        let (pid, cnum, paired, setup_id) = {
            let p = self.persist.lock();
            (p.pairing_id.clone(), p.config_num, p.is_paired(), p.setup_id.clone())
        };
        let txt = super::advertise::Txt { name: self.name.clone(), pairing_id: pid, config_num: cnum, paired, category: self.category(), setup_id, port: self.port };
        let mut a = self.advert.lock();
        match a.as_mut() {
            Some(adv) => adv.update(txt),
            None => *a = super::advertise::Advert::start(txt),
        }
    }

    pub fn stop_advertising(&self) {
        self.advert.lock().take();
    }

    /// Forget all controllers and rotate identity + setup code.
    pub fn reset_pairing(&self) {
        let removed: Vec<String> = {
            let mut p = self.persist.lock();
            let ids = p.pairings.keys().cloned().collect();
            p.reset();
            ids
        };
        self.save();
        for id in removed {
            let _ = self.kicks.send(id);
        }
        // New pairing id = new mDNS identity.
        self.stop_advertising();
        self.rebuild();
        self.advertise();
    }
}

/// Role names are `&'static str` in binds; map a lookup key to the static one.
fn match_role(role: &str) -> &'static str {
    match role {
        "hue" => "hue",
        "saturation" => "saturation",
        "temp_high" => "temp_high",
        "temp_low" => "temp_low",
        _ => "",
    }
}

fn compute(acc: &Accessory, c: &Char, st: Option<&State>) -> Value {
    match &c.bind {
        Bind::Const(v) => v.clone(),
        Bind::Ignore => Value::Null,
        Bind::Role(r) => match st {
            Some(s) => c.coerce(&mapping::read(acc, r, s)),
            None => c.coerce(&Value::Null),
        },
    }
}
