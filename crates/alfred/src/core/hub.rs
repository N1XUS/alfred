//! The hub: wires bus, states, services, registry and storage together.

use super::bus::EventBus;
use super::registry::Registry;
use super::services::{is_on_state, on_off_services, EntityOwner, ServiceFn, ServiceRegistry};
use super::states::StateMachine;
use super::storage::Storage;
use super::types::*;
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::watch;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreConfig {
    pub location_name: String,
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default)]
    pub elevation: f64,
    pub time_zone: String,
    #[serde(default = "metric")]
    pub unit_system: String,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    /// UI languages people may pick (locale codes); empty = `en` + `language`. `en` is always on.
    /// See [`Self::enabled_languages`].
    #[serde(default)]
    pub languages: Vec<String>,
    /// `zone.home` radius in metres (Settings › Zones; docs/map.md).
    #[serde(default = "home_radius")]
    pub home_radius: f64,
    /// Map panel street-map tiles: off by default (the tile server sees the viewed area).
    #[serde(default)]
    pub map_tiles: MapTiles,
    /// Address search in the zone editor / for the assistant (Nominatim): off by default.
    #[serde(default)]
    pub geocoding: crate::geocode::Geocoding,
    /// Someone set the home location (onboarding or Settings › General). While false and
    /// the coordinates are still the placeholder ([`CoreConfig::location_unset`]), Repairs asks for it.
    #[serde(default)]
    pub location_confirmed: bool,
}

fn metric() -> String {
    "metric".into()
}

fn home_radius() -> f64 {
    100.0
}

/// Street-map tiles for the Map panel. The browser fetches them straight from `url`
/// (never through the hub), so they are off unless an admin turns them on.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MapTiles {
    pub enabled: bool,
    /// `{z}/{x}/{y}` template (https).
    pub url: String,
    /// Credit shown on the map (required by most tile servers, e.g. OpenStreetMap).
    pub attribution: String,
}

pub const OSM_TILES: &str = "https://tile.openstreetmap.org/{z}/{x}/{y}.png";

impl Default for MapTiles {
    fn default() -> Self {
        Self { enabled: false, url: OSM_TILES.into(), attribution: "© OpenStreetMap contributors".into() }
    }
}

impl MapTiles {
    /// An https URL with `{z}`, `{x}` and `{y}`; attribution non-empty while enabled.
    pub fn validate(&self) -> Result<(), String> {
        let u = self.url.trim();
        if !u.starts_with("https://") || u.len() > 500 || u.chars().any(|c| c.is_whitespace() || c == '"' || c == '<' || c == '>') {
            return Err("tile URL must be an https:// address".into());
        }
        if !["{z}", "{x}", "{y}"].iter().all(|p| u.contains(p)) {
            return Err("tile URL needs {z}, {x} and {y}".into());
        }
        if self.enabled && self.attribution.trim().is_empty() {
            return Err("tile attribution required".into());
        }
        if self.attribution.len() > 300 {
            return Err("tile attribution too long".into());
        }
        Ok(())
    }
}

impl Default for CoreConfig {
    fn default() -> Self {
        Self {
            location_name: "Home".into(),
            latitude: 52.37,
            longitude: 4.89,
            elevation: 0.0,
            time_zone: "UTC".into(),
            unit_system: metric(),
            currency: None,
            language: None,
            languages: Vec::new(),
            home_radius: home_radius(),
            map_tiles: MapTiles::default(),
            geocoding: Default::default(),
            location_confirmed: false,
        }
    }
}

impl CoreConfig {
    /// Enabled UI languages (shipped codes, `en` first, plus the hub language).
    pub fn enabled_languages(&self) -> Vec<&'static str> {
        crate::i18n::enabled(&self.languages, self.language.as_deref())
    }
    /// The language someone sees: [`crate::i18n::resolve`] among the enabled languages.
    pub fn resolve_language(&self, user: Option<&str>, accept_language: Option<&str>) -> &'static str {
        crate::i18n::resolve(user, self.language.as_deref(), accept_language, &self.enabled_languages())
    }
    /// Still the placeholder location (Amsterdam) nobody confirmed: sun, weather and the
    /// home zone are wrong until it is set.
    pub fn location_unset(&self) -> bool {
        let d = Self::default();
        !self.location_confirmed && self.latitude == d.latitude && self.longitude == d.longitude
    }
    pub fn tz(&self) -> chrono_tz::Tz {
        self.time_zone.parse().unwrap_or(chrono_tz::UTC)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CallResult {
    pub changed_states: Vec<State>,
    pub response: Value,
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hub").field("version", &self.version).finish_non_exhaustive()
    }
}

pub struct Hub {
    pub bus: EventBus,
    pub states: StateMachine,
    pub services: ServiceRegistry,
    pub registry: Registry,
    pub storage: Storage,
    /// Persistent notifications (the UI inbox).
    pub notifications: super::notifications::Notifications,
    pub config: RwLock<CoreConfig>,
    pub config_dir: PathBuf,
    pub started_at: Instant,
    pub version: &'static str,
    /// When the previous run was last known alive (heartbeat written with the
    /// state snapshot every minute and on shutdown). `None` on first boot.
    /// The gap to now is the outage that automations may catch up on.
    pub previous_alive: Option<DateTime<Utc>>,
    /// Who may see whose coordinates (phone app trackers and their persons).
    pub location_privacy: super::privacy::LocationPrivacy,
    shutdown_tx: watch::Sender<bool>,
    /// Hub-owned attributes merged into an entity's state on every write:
    /// entity id → source (e.g. "climate_schedule") → attributes.
    overlays: RwLock<std::collections::HashMap<String, BTreeMap<String, Attributes>>>,
    /// Last successful command per entity (not persisted): lets a late retry or
    /// catch-up see that someone else has acted on the entity since.
    commands: RwLock<std::collections::HashMap<String, Command>>,
    /// [`StateMachine::change_count`] at the last state snapshot (`u64::MAX`: none yet).
    snapshot_at: std::sync::atomic::AtomicU64,
}

/// A successful service call that targeted an entity.
#[derive(Debug, Clone)]
pub struct Command {
    pub at: DateTime<Utc>,
    pub service: String,
    pub context: Context,
}

const K_CORE_CONFIG: &str = "core/config";
const K_STATES: &str = "core/states";
const K_ALIVE: &str = "core/alive";

impl Hub {
    pub fn new(storage: Storage, config_dir: PathBuf) -> Result<Arc<Self>> {
        let bus = EventBus::new();
        let config = storage.get::<CoreConfig>(K_CORE_CONFIG)?.unwrap_or_default();
        let registry = Registry::load(storage.clone())?;
        let (shutdown_tx, _) = watch::channel(false);
        let previous_alive = storage.get::<DateTime<Utc>>(K_ALIVE).ok().flatten();
        let notifications = super::notifications::Notifications::load(storage.clone(), bus.clone());
        let hub = Arc::new(Self {
            states: StateMachine::new(bus.clone()),
            bus,
            services: ServiceRegistry::default(),
            registry,
            notifications,
            storage,
            config: RwLock::new(config),
            config_dir,
            started_at: Instant::now(),
            version: env!("CARGO_PKG_VERSION"),
            previous_alive,
            location_privacy: Default::default(),
            shutdown_tx,
            overlays: RwLock::new(Default::default()),
            commands: RwLock::new(Default::default()),
            snapshot_at: std::sync::atomic::AtomicU64::new(u64::MAX),
        });
        Ok(hub)
    }

    pub fn shutdown_signal(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// Resolves once shutdown has started. Owned, so it can end long-lived
    /// streams (`StreamExt::take_until`) that would otherwise hold the server open.
    pub fn shutdown_wait(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let mut sd = self.shutdown_signal();
        async move {
            let _ = sd.wait_for(|v| *v).await;
        }
    }

    /// Shutdown has started (tasks being dropped now are not cancelled by a user).
    pub fn is_shutting_down(&self) -> bool {
        *self.shutdown_tx.borrow()
    }

    pub fn trigger_shutdown(&self) {
        // `send` fails (and stores nothing) without receivers; the flag must stick.
        self.shutdown_tx.send_replace(true);
    }

    pub fn core_config(&self) -> CoreConfig {
        self.config.read().clone()
    }

    pub fn set_core_config(&self, cfg: CoreConfig) -> Result<()> {
        self.storage.set(K_CORE_CONFIG, &cfg)?;
        *self.config.write() = cfg;
        self.bus.fire(Event::new("core_config_updated", json!({}), Context::new()));
        Ok(())
    }

    pub fn now_local(&self) -> chrono::DateTime<chrono_tz::Tz> {
        chrono::Utc::now().with_timezone(&self.core_config().tz())
    }

    // ---------------- states ----------------

    /// Set state applying registry overrides (name, icon). Disabled entities are ignored.
    pub fn set_state(&self, entity_id: &str, state: &str, mut attributes: Attributes, context: Context) -> Option<State> {
        if let Some(entry) = self.registry.entity(entity_id) {
            if entry.disabled {
                return None;
            }
            if let Some(name) = entry.name {
                attributes.insert("friendly_name".into(), Value::String(name));
            }
            if let Some(icon) = entry.icon {
                attributes.insert("icon".into(), Value::String(icon));
            }
        }
        self.apply_overlays(entity_id, &mut attributes);
        Some(self.states.set(entity_id, state, attributes, false, context))
    }

    fn apply_overlays(&self, entity_id: &str, attributes: &mut Attributes) {
        if let Some(o) = self.overlays.read().get(entity_id) {
            for attrs in o.values() {
                for (k, v) in attrs {
                    attributes.insert(k.clone(), v.clone());
                }
            }
        }
    }

    /// Current overlay attributes of `source` for an entity.
    pub fn attribute_overlay(&self, entity_id: &str, source: &str) -> Option<Attributes> {
        self.overlays.read().get(entity_id)?.get(source).cloned()
    }

    /// Set (or, with empty `attrs`, remove) the attribute overlay `source` of an
    /// entity. Overlays are merged into the entity's attributes on every
    /// `set_state`, so integrations don't need to know about hub features such as
    /// climate schedules. The live state is updated immediately; keys dropped
    /// from the overlay are removed from it.
    pub fn set_attribute_overlay(&self, entity_id: &str, source: &str, attrs: Attributes) {
        let removed: Vec<String> = {
            let mut map = self.overlays.write();
            let per = map.entry(entity_id.to_owned()).or_default();
            let old = if attrs.is_empty() { per.remove(source) } else { per.insert(source.to_owned(), attrs.clone()) };
            if per.is_empty() {
                map.remove(entity_id);
            }
            if old.as_ref() == Some(&attrs) {
                return;
            }
            old.map(|o| o.keys().filter(|k| !attrs.contains_key(*k)).cloned().collect()).unwrap_or_default()
        };
        if let Some(cur) = self.states.get(entity_id) {
            let mut a = cur.attributes.clone();
            for k in &removed {
                a.remove(k);
            }
            self.apply_overlays(entity_id, &mut a);
            self.states.set(entity_id, &cur.state, a, false, Context::new());
        }
    }

    /// Merge attributes into existing state (keeps state when `state` is None).
    pub fn update_state(&self, entity_id: &str, state: Option<&str>, attrs: Attributes, context: Context) -> Option<State> {
        let current = self.states.get(entity_id);
        let mut merged = current.as_ref().map(|s| s.attributes.clone()).unwrap_or_default();
        for (k, v) in attrs {
            if v.is_null() {
                merged.remove(&k);
            } else {
                merged.insert(k, v);
            }
        }
        let st = state.map(str::to_owned).or_else(|| current.map(|c| c.state)).unwrap_or_else(|| STATE_UNKNOWN.into());
        self.set_state(entity_id, &st, merged, context)
    }

    /// Re-apply registry overrides to a live state after registry edits.
    pub fn refresh_entity(&self, entity_id: &str) {
        if let Some(s) = self.states.get(entity_id) {
            let mut attrs = s.attributes.clone();
            if let Some(e) = self.registry.entity(entity_id) {
                if e.disabled {
                    self.states.remove(entity_id, Context::new());
                    return;
                }
                if e.name.is_none() {
                    // Keep original friendly_name if user cleared override; nothing to do.
                }
                if let Some(n) = e.name {
                    attrs.insert("friendly_name".into(), Value::String(n));
                }
                if let Some(i) = e.icon {
                    attrs.insert("icon".into(), Value::String(i));
                }
            }
            self.apply_overlays(entity_id, &mut attrs);
            self.states.set(entity_id, &s.state, attrs, true, Context::new());
        }
    }

    /// Persist current states so they survive restarts (restored as-is on boot,
    /// integrations then overwrite them).
    pub fn snapshot_states(&self) {
        let n = self.states.change_count();
        if self.write_snapshot(Some(&self.states.snapshot())) {
            self.snapshot_at.store(n, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// [`Self::snapshot_states`] for the periodic tick: the states only when they
    /// changed since the last snapshot (the heartbeat always), serialized and
    /// written on a blocking thread.
    pub async fn snapshot_states_if_changed(self: &Arc<Self>) {
        let n = self.states.change_count();
        let changed = self.snapshot_at.load(std::sync::atomic::Ordering::Relaxed) != n;
        let states = changed.then(|| self.states.snapshot());
        let hub = self.clone();
        match tokio::task::spawn_blocking(move || hub.write_snapshot(states.as_deref())).await {
            Ok(true) if changed => self.snapshot_at.store(n, std::sync::atomic::Ordering::Relaxed),
            Ok(_) => {}
            Err(e) => tracing::error!("state snapshot task failed: {e}"),
        }
    }

    /// Write `states` (if given) and the heartbeat. Returns whether the states were saved.
    fn write_snapshot(&self, states: Option<&[Arc<State>]>) -> bool {
        /// Serializes like `Vec<State>`.
        struct Seq<'a>(&'a [Arc<State>]);
        impl serde::Serialize for Seq<'_> {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_seq(self.0.iter().map(|st| &**st))
            }
        }
        let saved = match states {
            Some(st) => match self.storage.set(K_STATES, &Seq(st)) {
                Ok(()) => true,
                Err(e) => {
                    tracing::error!("saving state snapshot: {e:#}");
                    false
                }
            },
            None => false,
        };
        // Never move the heartbeat backwards (clock not synced yet after a power cut).
        let now = Utc::now();
        if self.previous_alive.is_none_or(|p| now >= p) {
            let _ = self.storage.set(K_ALIVE, &now);
        }
        saved
    }

    pub fn restore_states(&self) {
        match self.storage.get::<Vec<State>>(K_STATES) {
            Ok(Some(states)) => {
                let n = states.len();
                self.states.restore(states);
                tracing::info!("restored {n} states");
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("state snapshot unreadable: {e:#}"),
        }
    }

    // ---------------- entities ----------------

    /// Register an entity owned by `owner`. Returns final entity id.
    #[allow(clippy::too_many_arguments)]
    pub fn register_entity(
        &self,
        platform: &str,
        unique_id: Option<&str>,
        domain: &str,
        name: &str,
        device_id: Option<String>,
        area_name: Option<&str>,
        owner: Option<Arc<dyn EntityOwner>>,
    ) -> String {
        let suggested = format!("{domain}.{}", slugify(name));
        let area_id = area_name.map(|a| self.registry.ensure_area(a).id);
        let entry = self.registry.get_or_create_entity(platform, unique_id, &suggested, device_id, area_id);
        if let Some(o) = owner {
            self.services.set_owner(&entry.entity_id, o);
        }
        entry.entity_id
    }

    // ---------------- services ----------------

    /// Register an admin-only service (deny by default). Services members may call
    /// declare it with [`Hub::register_service_access`]. Well-known entity services
    /// (`light.turn_on`, `weather.get_forecasts`…) act on their targets: `Control`.
    pub fn register_service(&self, domain: &str, service: &str, name: &str, description: &str, fields: Value, f: ServiceFn) {
        let access = if super::services::entity_service_desc(domain, service).is_some() { Access::Control } else { Access::Admin };
        self.register_service_access(access, domain, service, name, description, fields, f)
    }

    /// Register a service with its access level ([`Access`]).
    #[allow(clippy::too_many_arguments)]
    pub fn register_service_access(&self, access: Access, domain: &str, service: &str, name: &str, description: &str, fields: Value, f: ServiceFn) {
        let fields = fields.as_object().cloned().unwrap_or_default();
        self.services
            .register(ServiceDesc { domain: domain.into(), service: service.into(), name: name.into(), description: description.into(), fields, access }, f);
        self.bus.fire(Event::new(EVENT_SERVICE_REGISTERED, json!({"domain": domain, "service": service}), Context::new()));
    }

    pub fn describe_services(&self) -> Vec<ServiceDesc> {
        self.services.describe(&self.states.domains())
    }

    /// Resolve a target into concrete entity ids.
    pub fn resolve_target(&self, target: &Target) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for id in &target.entity_id {
            if id == "all" {
                ids.extend(self.states.entity_ids());
            } else {
                ids.push(id.clone());
            }
        }
        for a in &target.area_id {
            ids.extend(self.registry.entities_in_area(a));
        }
        for d in &target.device_id {
            ids.extend(self.registry.entities_of_device(d));
        }
        let mut seen = std::collections::HashSet::new();
        ids.retain(|i| seen.insert(i.clone()));
        ids
    }

    /// Call a service. `data` may contain `entity_id`/`area_id`/`device_id` (merged into target).
    pub fn call_service<'a>(
        self: &'a Arc<Self>,
        domain: &'a str,
        service: &'a str,
        target: Target,
        data: Map<String, Value>,
        context: Context,
    ) -> futures::future::BoxFuture<'a, Result<CallResult>> {
        Box::pin(async move { self.call_service_inner(domain, service, target, data, context, None).await })
    }

    /// Call a service for a caller (users via REST / WS / assistant / MCP, and every step
    /// of a run they started): the single permission choke point. The target (merged with
    /// data's ids, expanded through areas / devices) must be allowed as a whole, else
    /// nothing runs (errors: [`crate::auth::perm::Deny`], step-up
    /// [`crate::auth::actor::StepUpRequired`]). The caller rides along in
    /// [`ServiceCall::actor`], so what the service then does (a script's steps, a scene's
    /// states, a manually triggered automation) is authorized as them too. `None`: the hub.
    pub fn call_service_by<'a>(
        self: &'a Arc<Self>,
        actor: Option<&'a Arc<crate::auth::Actor>>,
        domain: &'a str,
        service: &'a str,
        mut target: Target,
        mut data: Map<String, Value>,
        context: Context,
    ) -> futures::future::BoxFuture<'a, Result<CallResult>> {
        Box::pin(async move {
            take_target(&mut target, &mut data);
            if let Some(a) = actor {
                a.authorize(self, domain, service, &target, &data)?;
            }
            self.call_service_inner(domain, service, target, data, context, actor.cloned()).await
        })
    }

    async fn call_service_inner(
        self: &Arc<Self>,
        domain: &str,
        service: &str,
        mut target: Target,
        mut data: Map<String, Value>,
        context: Context,
        actor: Option<Arc<crate::auth::Actor>>,
    ) -> Result<CallResult> {
        take_target(&mut target, &mut data);
        let has_target = !target.is_empty();
        let entity_ids = self.resolve_target(&target);
        self.bus.fire(Event::new(EVENT_CALL_SERVICE, json!({ "domain": domain, "service": service, "service_data": data, "target": target }), context.clone()));

        // Explicit handler wins.
        if let Some(h) = self.services.handler(domain, service) {
            let call = ServiceCall {
                domain: domain.into(),
                service: service.into(),
                entity_ids: entity_ids.clone(),
                data,
                context: context.clone(),
                actor: actor.clone(),
            };
            let response = h(self.clone(), call).await?;
            return Ok(self.result(domain, service, &entity_ids, &context, response));
        }

        // homeassistant.turn_on/off/toggle: fan out per domain.
        if domain == "homeassistant" && matches!(service, "turn_on" | "turn_off" | "toggle") {
            let mut by_domain: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for id in &entity_ids {
                if let Some((d, _)) = split_entity_id(id) {
                    by_domain.entry(d.to_owned()).or_default().push(id.clone());
                }
            }
            for (d, ids) in by_domain {
                let Some((on, off)) = on_off_services(&d) else { continue };
                let svc = match service {
                    "turn_on" => on,
                    "turn_off" => off,
                    _ => "toggle",
                };
                if let Err(e) = self.call_service_by(actor.as_ref(), &d, svc, Target::entities(ids), data.clone(), context.child()).await {
                    tracing::warn!("homeassistant.{service} on {d}: {e:#}");
                }
            }
            return Ok(self.result(domain, service, &entity_ids, &context, Value::Null));
        }

        if !has_target {
            bail!("service {domain}.{service} not found");
        }
        if entity_ids.is_empty() {
            return Ok(CallResult { changed_states: vec![], response: Value::Null });
        }

        // Generic toggle → on/off split, unless the owner implements toggle itself.
        if service == "toggle" {
            if let Some((on, off)) = on_off_services(domain) {
                let (mut ons, mut offs) = (vec![], vec![]);
                for id in &entity_ids {
                    let st = self.states.get(id).map(|s| s.state).unwrap_or_default();
                    if is_on_state(domain, &st) {
                        offs.push(id.clone());
                    } else {
                        ons.push(id.clone());
                    }
                }
                if !offs.is_empty() {
                    self.route(domain, off, offs, data.clone(), context.clone(), &actor).await?;
                }
                if !ons.is_empty() {
                    self.route(domain, on, ons, data, context.clone(), &actor).await?;
                }
                return Ok(self.result(domain, service, &entity_ids, &context, Value::Null));
            }
        }

        let response = self.route(domain, service, entity_ids.clone(), data, context.clone(), &actor).await?;
        Ok(self.result(domain, service, &entity_ids, &context, response))
    }

    /// Route an entity service to the owners of the entities.
    async fn route(
        self: &Arc<Self>,
        domain: &str,
        service: &str,
        entity_ids: Vec<String>,
        data: Map<String, Value>,
        context: Context,
        actor: &Option<Arc<crate::auth::Actor>>,
    ) -> Result<Value> {
        let mut groups: Vec<(Arc<dyn EntityOwner>, Vec<String>)> = Vec::new();
        let mut missing = Vec::new();
        for id in entity_ids {
            if split_entity_id(&id).map(|(d, _)| d) != Some(domain) {
                missing.push(format!("{id} (not a {domain} entity)"));
                continue;
            }
            match self.services.owner(&id) {
                Some(o) => {
                    let name = o.owner_name();
                    match groups.iter_mut().find(|(g, _)| g.owner_name() == name) {
                        Some((_, v)) => v.push(id),
                        None => groups.push((o, vec![id])),
                    }
                }
                None => missing.push(id),
            }
        }
        if groups.is_empty() {
            return Err(anyhow!("no integration handles {domain}.{service} for: {}", missing.join(", ")));
        }
        if !missing.is_empty() {
            tracing::warn!("{domain}.{service}: skipped {}", missing.join(", "));
        }
        let futs = groups.into_iter().map(|(owner, ids)| {
            let call = ServiceCall {
                domain: domain.into(),
                service: service.into(),
                entity_ids: ids,
                data: data.clone(),
                context: context.clone(),
                actor: actor.clone(),
            };
            let hub = self.clone();
            async move { owner.handle_service(hub, call).await }
        });
        let results = futures::future::join_all(futs).await;
        let mut responses = Vec::new();
        for r in results {
            responses.push(r?);
        }
        Ok(match responses.len() {
            1 => responses.pop().unwrap_or(Value::Null),
            // Per-entity responses keyed by entity id (todo.get_items, weather.get_forecasts …) merge like HA's.
            _ if responses.iter().all(Value::is_object) => {
                let mut merged = Map::new();
                for r in responses {
                    if let Value::Object(o) = r {
                        merged.extend(o);
                    }
                }
                Value::Object(merged)
            }
            _ => Value::Array(responses),
        })
    }

    fn result(&self, domain: &str, service: &str, entity_ids: &[String], context: &Context, response: Value) -> CallResult {
        // Reads (get_forecasts, get_events …) are not commands.
        if !service.starts_with("get_") && !matches!(service, "browse_media" | "search_media") && !entity_ids.is_empty() {
            let now = Utc::now();
            let mut c = self.commands.write();
            for id in entity_ids {
                c.insert(id.clone(), Command { at: now, service: format!("{domain}.{service}"), context: context.clone() });
            }
        }
        CallResult { changed_states: entity_ids.iter().filter_map(|id| self.states.get(id)).collect(), response }
    }

    /// A late run (caught-up trigger) dates its command to when it was due, so
    /// another late run that was due later still counts as newer.
    pub fn backdate_command(&self, entity_id: &str, context_id: &str, at: DateTime<Utc>) {
        if let Some(c) = self.commands.write().get_mut(entity_id).filter(|c| c.context.id == context_id) {
            c.at = c.at.min(at);
        }
    }

    /// Last successful command that targeted `entity_id` (since start).
    pub fn last_command(&self, entity_id: &str) -> Option<Command> {
        self.commands.read().get(entity_id).cloned()
    }

    /// Persistent notification shown in the UI inbox and the logbook.
    pub fn notify(&self, title: &str, message: &str) {
        self.notify_with(super::notifications::NewNotification { title: title.into(), message: message.into(), source: "hub".into(), ..Default::default() });
    }

    /// [`Self::notify`] with texts from the hub catalog (English fields + message keys for the UI).
    pub fn notify_msg(&self, title: crate::i18n::Msg, message: crate::i18n::Msg) {
        let i18n = Some(crate::i18n::fields(&[("title", &title), ("message", &message)]));
        self.notify_with(super::notifications::NewNotification { title: title.en(), message: message.en(), source: "hub".into(), i18n, ..Default::default() });
    }

    /// [`Self::notify`] with an id (replaces an earlier one), source and link.
    pub fn notify_with(&self, n: super::notifications::NewNotification) -> super::notifications::Notification {
        // The logbook event first (listeners wait for it), then the store (fires `persistent_notifications_updated`).
        self.bus.fire(Event::new(EVENT_NOTIFICATION, json!({ "title": n.title, "message": n.message }), Context::new()));
        self.notifications.create(n)
    }
}

/// Move `entity_id` / `area_id` / `device_id` from service data into the target.
pub fn take_target(target: &mut Target, data: &mut Map<String, Value>) {
    for (key, list) in [("entity_id", &mut target.entity_id), ("area_id", &mut target.area_id), ("device_id", &mut target.device_id)] {
        if let Some(v) = data.remove(key) {
            list.extend(value_to_list(&v));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn periodic_snapshot_skips_unchanged_states() {
        let (h, _d) = crate::testkit::hub();
        h.set_state("light.a", "on", Default::default(), Context::new());
        h.snapshot_states_if_changed().await;
        let saved = h.storage.get::<Vec<State>>(K_STATES).unwrap().unwrap();
        assert_eq!(saved, h.states.all(), "same form as Vec<State>");
        // Nothing changed: the states are not written again (the heartbeat is).
        h.storage.delete(K_STATES).unwrap();
        h.storage.delete(K_ALIVE).unwrap();
        h.snapshot_states_if_changed().await;
        assert!(h.storage.get::<Vec<State>>(K_STATES).unwrap().is_none());
        assert!(h.storage.get::<DateTime<Utc>>(K_ALIVE).unwrap().is_some());
        h.set_state("light.b", "off", Default::default(), Context::new());
        h.snapshot_states_if_changed().await;
        assert_eq!(h.storage.get::<Vec<State>>(K_STATES).unwrap().unwrap().len(), 2);
        // The explicit snapshot (shutdown, backups) always writes.
        h.storage.delete(K_STATES).unwrap();
        h.snapshot_states();
        assert!(h.storage.get::<Vec<State>>(K_STATES).unwrap().is_some());
        assert_eq!(h.states.domains(), vec!["light"]);
    }
}
