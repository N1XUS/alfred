//! Roles, capabilities and per-user scopes: the one permission check used by every
//! surface (REST, WebSocket, service calls, templates, AI assistant, MCP, voice).
//! Design: `docs/design/user-roles.md`.
//!
//! Cheap by construction (the hub is a Raspberry Pi 2): a user's scope is compiled
//! once into hash sets ([`Permissions`]) and cached per user until the user or the
//! registry changes (the registry's write generation is the cache key). A check is a
//! few hash lookups; owner / admin short-circuit and store nothing.

use crate::core::{split_entity_id, Access, Hub, State, Target};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::sync::Arc;

/// Built-in roles, ordered by trust.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Visitor: like `restricted`, but the account expires.
    Guest,
    /// Child, cleaner…: view + control only inside an explicit scope, never sensitive.
    Restricted,
    /// Household adult: view + control in scope (default: everything), sensitive only when granted.
    #[default]
    Member,
    /// Configures everything; manages members.
    Admin,
    /// The person who set up the hub (exactly one): admin + manages admins, transfers ownership.
    Owner,
}

impl Role {
    pub const ALL: [Role; 5] = [Role::Owner, Role::Admin, Role::Member, Role::Restricted, Role::Guest];

    /// Owner or admin.
    pub fn is_admin(self) -> bool {
        self >= Role::Admin
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Guest => "guest",
            Role::Restricted => "restricted",
            Role::Member => "member",
            Role::Admin => "admin",
            Role::Owner => "owner",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s.trim().to_ascii_lowercase())
    }
}

/// What a user may see and control, on top of the role. Matching syntax for
/// `entities` / `deny` / `view_only`: exact entity ids or `domain.*`; `sensitive`
/// also takes a bare domain (`lock`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    /// Every entity (members by default). Restricted users and guests never get `all`.
    #[serde(default)]
    pub all: bool,
    /// Entities whose effective area (own, else device's) is one of these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub areas: Vec<String>,
    /// Floors (id or name), expanded to their areas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floors: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entities: Vec<String>,
    /// Never visible nor controllable; wins over every allow.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
    /// Sensitive domains / entities granted (members only), e.g. `lock`, `cover`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sensitive: Vec<String>,
    /// Visible but not controllable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub view_only: Vec<String>,
    /// Extra access that ends on its own ("let Bob unlock the front door until
    /// Sunday 18:00"). Expired grants are ignored when compiling and removed by the
    /// hub's expiry timer. Managed with `/api/users/{id}/grants`; scope edits keep them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub temporary: Vec<TempGrant>,
}

/// What a temporary grant adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TempKind {
    /// A room (area id): see and control what is in it.
    Area,
    /// An entity id or `domain.*`: see and control it.
    Entity,
    /// Sensitive actions (unlock, disarm, open the garage) on an entity (or, for
    /// members, a whole domain); implies seeing and controlling it.
    Sensitive,
}

/// One temporary grant on a user's scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TempGrant {
    pub id: String,
    pub kind: TempKind,
    /// Area id, entity id, `domain.*` or (sensitive, members) a bare domain.
    pub value: String,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl TempGrant {
    pub fn active_at(&self, now: chrono::DateTime<chrono::Utc>) -> bool {
        self.expires_at > now
    }
}

/// May `role` hold a temporary sensitive grant on `value`? Members: entity, `domain.*`
/// or bare domain; restricted users / guests: one exact entity only.
pub fn temp_sensitive_ok(role: Role, value: &str) -> bool {
    if role >= Role::Member {
        return true;
    }
    split_entity_id(value).is_some_and(|(_, obj)| obj != "*")
}

impl Scope {
    /// Default scope of a new user with `role`.
    pub fn for_role(role: Role) -> Self {
        Scope { all: matches!(role, Role::Member | Role::Admin | Role::Owner), ..Default::default() }
    }
    /// Normalise for `role`: restricted users and guests never hold `all` or sensitive grants.
    pub fn normalized(mut self, role: Role) -> Self {
        if role <= Role::Restricted {
            self.all = false;
            self.sensitive.clear();
        }
        for v in [&mut self.areas, &mut self.floors, &mut self.entities, &mut self.deny, &mut self.sensitive, &mut self.view_only] {
            *v = v.iter().map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect();
            v.sort();
            v.dedup();
        }
        // Restricted users / guests: temporary sensitive grants only for exact entities.
        if role <= Role::Restricted {
            self.temporary.retain(|g| g.kind != TempKind::Sensitive || temp_sensitive_ok(role, &g.value));
        }
        self
    }

    /// Temporary grants still running at `now`.
    pub fn active_temporary(&self, now: chrono::DateTime<chrono::Utc>) -> impl Iterator<Item = &TempGrant> {
        self.temporary.iter().filter(move |g| g.active_at(now))
    }
}

/// Capabilities (design §5.1). Entity capabilities: `View`, `Control`, `Sensitive`;
/// global: `Configure`, `Admin`, `Approve` (others' pending actions), `Owner`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    View,
    Control,
    Sensitive,
    Configure,
    Admin,
    Approve,
    Owner,
}

impl Cap {
    pub fn as_str(self) -> &'static str {
        match self {
            Cap::View => "view",
            Cap::Control => "control",
            Cap::Sensitive => "sensitive",
            Cap::Configure => "configure",
            Cap::Admin => "admin",
            Cap::Approve => "approve",
            Cap::Owner => "owner",
        }
    }
}

// ------------------------------------------------------------------ sensitive table

/// Entity domains whose control is sensitive (members need a grant; restricted users
/// and guests never). The first three are view-sensitive as well (privacy).
pub const SENSITIVE_DOMAINS: &[&str] = &["camera", "person", "device_tracker", "lock", "alarm_control_panel", "siren"];
/// Sensitive to *see*: cameras and presence.
pub const VIEW_SENSITIVE_DOMAINS: &[&str] = &["camera", "person", "device_tracker"];
/// Cover device classes that guard a way into the house.
const ENTRY_COVER_CLASSES: &[&str] = &["garage", "door", "gate"];

/// The service opens (or may open) a cover / valve: everything but close / stop / off.
pub fn opening(service: &str) -> bool {
    !matches!(service, "close_cover" | "close_valve" | "stop_cover" | "stop_valve" | "turn_off" | "close_cover_tilt")
}

/// The one table of sensitive entity actions (design §5.3): `service` on
/// `entity_id` (its state gives the cover device class). AI / voice confirmation is
/// a separate, additional gate ([`crate::ai::ai_sensitive_action`]) built on the same pieces.
pub fn sensitive(entity_id: &str, service: &str, state: Option<&State>) -> bool {
    let dom = domain_of(entity_id);
    if SENSITIVE_DOMAINS.contains(&dom) {
        return true;
    }
    match dom {
        "valve" => opening(service),
        "cover" => {
            opening(service) && state.and_then(|s| s.attributes.get("device_class")).and_then(Value::as_str).is_some_and(|c| ENTRY_COVER_CLASSES.contains(&c))
        }
        _ => false,
    }
}

/// Actions that need a fresh second factor from away (step-up): unlocking, disarming,
/// opening a way into the house (garage / gate / door covers) and opening a valve.
/// Any lock service but `lock` and any alarm service but arming counts (safer for
/// generic services such as `toggle`).
pub fn step_up_action(entity_id: &str, service: &str, state: Option<&State>) -> bool {
    match domain_of(entity_id) {
        "lock" => service != "lock",
        "alarm_control_panel" => !service.starts_with("alarm_arm"),
        "cover" | "valve" => sensitive(entity_id, service, state),
        _ => false,
    }
}

/// Device actions recorded in the access log: locks, alarm panels, entry covers and
/// valves when opening, sirens and cameras ([`sensitive`] minus presence).
pub fn audited_action(entity_id: &str, service: &str, state: Option<&State>) -> bool {
    !matches!(domain_of(entity_id), "person" | "device_tracker") && sensitive(entity_id, service, state)
}

/// Who may call `domain.service`: the level declared where the service was
/// registered (deny by default: a registered service that declares nothing is
/// admin-only); services nobody registered:
/// [`crate::core::services::unregistered_access`], and admin-only when nothing could
/// handle them (not a well-known entity service, no entity of that domain to route
/// to: deny by default, e.g. `onboarding.answer` before onboarding registers it).
/// Whether a service also acts on
/// sensitive entities (unlocking, disarming, opening the garage) depends on its
/// targets: [`sensitive`], checked per entity in [`Principal::check_call`].
pub fn service_access(hub: &Hub, domain: &str, service: &str) -> Access {
    let declared = hub.services.access(domain, service);
    let routable = || {
        hub.services.handler(domain, service).is_some()
            || domain == "homeassistant"
            || crate::core::services::entity_service_desc(domain, service).is_some()
            || hub.states.has_domain(domain)
    };
    if declared.needs_admin() || routable() {
        declared
    } else {
        Access::Admin
    }
}

/// The service is admin-only ([`service_access`]).
pub fn service_admin_only(hub: &Hub, domain: &str, service: &str) -> bool {
    service_access(hub, domain, service).needs_admin()
}

/// The assistant / agents need `ai.allow_sensitive` for it ([`service_access`]).
pub fn service_sensitive(hub: &Hub, domain: &str, service: &str) -> bool {
    service_access(hub, domain, service) == Access::Sensitive
}

/// Entity domains only admins may operate: firmware updates (`update.install`
/// flashes a device; a bad image bricks it).
pub const ADMIN_ENTITY_DOMAINS: &[&str] = &["update"];

/// Only admins may operate this entity: [`ADMIN_ENTITY_DOMAINS`] or an owner that
/// declares its entities admin-only ([`crate::core::EntityOwner::admin_only`]).
pub fn admin_entity(hub: &Hub, entity_id: &str) -> bool {
    ADMIN_ENTITY_DOMAINS.contains(&domain_of(entity_id)) || hub.services.owner(entity_id).is_some_and(|o| o.admin_only())
}

// ------------------------------------------------------------------ targets

fn domain_of(entity_id: &str) -> &str {
    split_entity_id(entity_id).map(|d| d.0).unwrap_or("")
}

/// Services that act on entities of any domain they are given: the generic
/// `homeassistant.*` services, scenes and scripts, and explicitly registered
/// handlers (which receive every resolved id).
pub fn cross_domain(hub: &Hub, domain: &str, service: &str) -> bool {
    matches!(domain, "homeassistant" | "scene" | "script") || hub.services.handler(domain, service).is_some()
}

/// The entities a call acts on: explicit ids count as listed; ids expanded from
/// area / device targets (or `all`) count only when the service acts on their
/// domain (`light.turn_on` on a room with a lock acts on the lights), except for
/// cross-domain services ([`cross_domain`]), which keep every expanded entity.
pub fn acted_on(hub: &Hub, domain: &str, service: &str, explicit: &[String], expanded: &[String]) -> Vec<String> {
    let cross = cross_domain(hub, domain, service);
    let mut seen = HashSet::new();
    explicit.iter().chain(expanded.iter().filter(|e| cross || domain_of(e) == domain)).filter(|e| seen.insert(e.as_str())).cloned().collect()
}

/// [`acted_on`] for a service-call target (`entity_id: all` expands like an area).
pub fn call_targets(hub: &Hub, domain: &str, service: &str, target: &Target) -> Vec<String> {
    let explicit: Vec<String> = target.entity_id.iter().filter(|e| e.as_str() != "all").cloned().collect();
    let mut expanded = hub.resolve_target(&Target { entity_id: vec![], ..target.clone() });
    if target.entity_id.iter().any(|e| e == "all") {
        expanded.extend(hub.states.entity_ids());
    }
    acted_on(hub, domain, service, &explicit, &expanded)
}

// ------------------------------------------------------------------ compiled permissions

/// Exact ids + `domain.*` (and optionally bare domains), as two hash sets.
#[derive(Debug, Default, Clone)]
struct Patterns {
    ids: HashSet<String>,
    domains: HashSet<String>,
}

impl Patterns {
    fn new(list: &[String], bare_domains: bool) -> Self {
        let mut p = Patterns::default();
        for x in list {
            if let Some(d) = x.strip_suffix(".*") {
                p.domains.insert(d.to_owned());
            } else if bare_domains && !x.contains('.') {
                p.domains.insert(x.clone());
            } else {
                p.ids.insert(x.clone());
            }
        }
        p
    }
    fn matches(&self, id: &str) -> bool {
        self.ids.contains(id) || (!self.domains.is_empty() && self.domains.contains(domain_of(id)))
    }
    fn is_empty(&self) -> bool {
        self.ids.is_empty() && self.domains.is_empty()
    }
}

/// A user's scope compiled against the registry.
#[derive(Debug, Default)]
pub struct Permissions {
    role: Role,
    scope: Scope,
    generation: u64,
    all: bool,
    allow: Patterns,
    area_entities: HashSet<String>,
    deny: Patterns,
    view_only: Patterns,
    sensitive: Patterns,
    /// Earliest end of an active temporary grant: rebuilt after it.
    valid_until: Option<chrono::DateTime<chrono::Utc>>,
}

impl Permissions {
    /// Compile `scope` for `role` (owner / admin: nothing to compile).
    pub fn compile(role: Role, scope: &Scope, hub: Option<&Hub>) -> Self {
        let generation = hub.map_or(0, |h| h.registry.generation());
        if role.is_admin() {
            return Permissions { role, scope: scope.clone(), generation, all: true, ..Default::default() };
        }
        let original = scope.clone();
        let mut scope = original.clone().normalized(role);
        // Active temporary grants widen the scope until they end.
        let now = chrono::Utc::now();
        let mut temp_sensitive = vec![];
        let mut valid_until: Option<chrono::DateTime<chrono::Utc>> = None;
        for g in scope.active_temporary(now).cloned().collect::<Vec<_>>() {
            valid_until = Some(valid_until.map_or(g.expires_at, |v| v.min(g.expires_at)));
            match g.kind {
                TempKind::Area => scope.areas.push(g.value),
                TempKind::Entity => scope.entities.push(g.value),
                TempKind::Sensitive if temp_sensitive_ok(role, &g.value) => {
                    // Seeing and controlling it come with the grant (a bare domain or
                    // `domain.*` for members: every entity of the domain).
                    scope.entities.push(if g.value.contains('.') { g.value.clone() } else { format!("{}.*", g.value) });
                    temp_sensitive.push(g.value);
                }
                TempKind::Sensitive => {}
            }
        }
        let mut area_entities = HashSet::new();
        if let Some(hub) = hub.filter(|_| !scope.areas.is_empty() || !scope.floors.is_empty()) {
            let mut areas: HashSet<String> = scope.areas.iter().cloned().collect();
            if !scope.floors.is_empty() {
                areas.extend(hub.registry.areas().into_iter().filter(|a| a.floor.as_ref().is_some_and(|f| scope.floors.contains(f))).map(|a| a.id));
            }
            // Area names work too (what people type).
            for a in hub.registry.areas() {
                if scope.areas.contains(&a.name) {
                    areas.insert(a.id);
                }
            }
            for e in hub.registry.entities() {
                if hub.registry.entity_area(&e.entity_id).is_some_and(|a| areas.contains(&a)) {
                    area_entities.insert(e.entity_id);
                }
            }
        }
        Permissions {
            role,
            generation,
            all: scope.all,
            allow: Patterns::new(&scope.entities, false),
            area_entities,
            deny: Patterns::new(&scope.deny, false),
            view_only: Patterns::new(&scope.view_only, false),
            sensitive: {
                let mut list = if role == Role::Member { scope.sensitive.clone() } else { vec![] };
                list.extend(temp_sensitive);
                Patterns::new(&list, true)
            },
            scope: original,
            valid_until,
        }
    }

    /// Still valid for this role / scope / registry generation, and no temporary
    /// grant has ended since it was compiled.
    pub fn fresh(&self, role: Role, scope: &Scope, generation: u64) -> bool {
        self.role == role
            && self.generation == generation
            && (role.is_admin() || &self.scope == scope)
            && self.valid_until.is_none_or(|v| chrono::Utc::now() < v)
    }

    fn admin(&self) -> bool {
        self.role.is_admin()
    }

    fn in_scope(&self, id: &str) -> bool {
        !self.deny.matches(id) && (self.all || self.allow.matches(id) || self.area_entities.contains(id))
    }

    /// May see the entity (state, history, logbook, events, templates).
    pub fn view(&self, id: &str) -> bool {
        if self.admin() {
            return true;
        }
        if !self.in_scope(id) {
            return false;
        }
        // Cameras and presence: only when listed explicitly or granted (members).
        !VIEW_SENSITIVE_DOMAINS.contains(&domain_of(id)) || self.allow.matches(id) || self.sensitive.matches(id)
    }

    /// May call `service` on the entity.
    pub fn control(&self, id: &str, service: &str, state: Option<&State>) -> bool {
        if self.admin() {
            return true;
        }
        self.view(id) && !self.view_only.matches(id) && (!sensitive(id, service, state) || self.sensitive.matches(id))
    }

    /// Holds any sensitive grant.
    pub fn any_sensitive(&self) -> bool {
        self.admin() || !self.sensitive.is_empty()
    }
}

// ------------------------------------------------------------------ principal

/// Why a request was refused (HTTP 403 / WS `unauthorized`).
#[derive(Debug, Clone)]
pub struct Deny(pub String);

impl std::fmt::Display for Deny {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Deny {}

/// Who is acting: a user (with compiled permissions) or a system principal
/// (automations, satellites, plugins). Built once per request / connection.
#[derive(Debug, Clone)]
pub struct Principal {
    pub user_id: Option<String>,
    pub name: String,
    pub role: Role,
    perms: Arc<Permissions>,
    /// The request came through the remote-access relay (from away): sensitive
    /// actions need a fresh second factor (step-up).
    pub remote: bool,
}

impl Principal {
    /// Full rights (automations, scripts' steps, hub internals).
    pub fn system(name: &str) -> Self {
        Principal {
            user_id: None,
            name: format!("system:{name}"),
            role: Role::Owner,
            perms: Arc::new(Permissions::compile(Role::Owner, &Scope::default(), None)),
            remote: false,
        }
    }

    pub fn new(user_id: Option<String>, name: String, role: Role, perms: Arc<Permissions>) -> Self {
        Principal { user_id, name, role, perms, remote: false }
    }

    /// Mark the principal as acting from away (relay).
    pub fn with_remote(mut self, remote: bool) -> Self {
        self.remote = remote;
        self
    }

    /// A voice satellite: `restricted`, scoped to its own area (design Q4, provisional).
    pub fn satellite(hub: &Hub, device: &str, area: Option<String>) -> Self {
        let scope = Scope { areas: area.into_iter().collect(), ..Default::default() };
        Principal {
            user_id: None,
            name: format!("system:satellite:{device}"),
            role: Role::Restricted,
            perms: Arc::new(Permissions::compile(Role::Restricted, &scope, Some(hub))),
            remote: false,
        }
    }

    pub fn is_admin(&self) -> bool {
        self.role.is_admin()
    }
    pub fn is_owner(&self) -> bool {
        self.role == Role::Owner
    }
    /// Scope `all` (may call untargeted services). Reads are still filtered for
    /// non-admins (deny lists, cameras / presence).
    pub fn all_scope(&self) -> bool {
        self.perms.all
    }

    /// Global capability (entity capabilities: "somewhere in scope").
    pub fn has(&self, cap: Cap) -> bool {
        match cap {
            Cap::View | Cap::Control => true,
            Cap::Sensitive => self.perms.any_sensitive(),
            Cap::Configure | Cap::Admin | Cap::Approve => self.is_admin(),
            Cap::Owner => self.is_owner(),
        }
    }

    /// Entity capability. `Control` / `Sensitive` without a service assume the
    /// riskiest one (opening).
    pub fn can(&self, hub: &Hub, cap: Cap, entity_id: &str) -> bool {
        match cap {
            Cap::View => self.can_view(entity_id),
            Cap::Control | Cap::Sensitive => self.can_control(hub, entity_id, "turn_on"),
            other => self.has(other),
        }
    }

    pub fn can_view(&self, entity_id: &str) -> bool {
        self.perms.view(entity_id)
    }

    pub fn can_control(&self, hub: &Hub, entity_id: &str, service: &str) -> bool {
        if self.is_admin() {
            return true;
        }
        if admin_entity(hub, entity_id) {
            return false;
        }
        self.perms.control(entity_id, service, hub.states.get(entity_id).as_ref())
    }

    /// Keep the states this principal may see.
    pub fn filter_states(&self, mut states: Vec<State>) -> Vec<State> {
        if !self.is_admin() {
            states.retain(|s| self.can_view(&s.entity_id));
        }
        states
    }

    /// The single service-call gate: service-level rules, then every entity the call
    /// acts on (targets expanded, see [`call_targets`]) must be controllable. A partly
    /// denied target rejects the whole call.
    pub fn check_call(&self, hub: &Hub, domain: &str, service: &str, target: &Target, data: &Map<String, Value>) -> Result<(), Deny> {
        if self.is_admin() {
            return Ok(());
        }
        if service_admin_only(hub, domain, service) {
            return Err(Deny(format!("{domain}.{service} requires an admin")));
        }
        // Home-wide services read their real target from data (a zone, a person) or act
        // on the whole home: a target the caller controls says nothing about that. (They
        // check any entities they are given themselves, as the caller.)
        let access = service_access(hub, domain, service);
        if access == Access::Home && !self.perms.all {
            return Err(Deny(format!("{domain}.{service} acts on the whole home")));
        }
        // Media sources (the hub's files, library servers) belong to the whole home.
        if (domain, service) == ("media_player", "browse_media") && !self.perms.all {
            let id = data.get("media_content_id").and_then(Value::as_str).unwrap_or("").trim();
            if id.starts_with(crate::integrations::media_source::PREFIX) {
                return Err(Deny("media sources need access to the whole home".into()));
            }
        }
        // Phone pushes: no critical alerts, only one's own phones (#53).
        crate::mobile::sender_check(hub, self.user_id.as_deref(), domain, service, data).map_err(|m| Deny(m.en()))?;
        if !self.perms.all && target.entity_id.iter().any(|e| e == "all") {
            return Err(Deny("targeting all entities is not allowed for this user".into()));
        }
        let mut ids = call_targets(hub, domain, service, target);
        // Fields may name entities the call acts on (a script's fields, a speaker for
        // tts.speak, a zone switch): they count as targets.
        if domain == "script" || (access == Access::Control && hub.services.handler(domain, service).is_some()) {
            entity_values(hub, &Value::Object(data.clone()), &mut ids);
        }
        if ids.is_empty() {
            if !self.perms.all {
                return Err(Deny(format!("{domain}.{service}: choose the devices to act on")));
            }
            return Ok(());
        }
        let denied: Vec<&String> = ids.iter().filter(|id| !self.can_control(hub, id, service)).collect();
        if denied.is_empty() {
            return Ok(());
        }
        // Name only what the caller can see.
        let shown: Vec<&str> = denied.iter().filter(|d| self.can_view(d)).take(5).map(|d| d.as_str()).collect();
        let hidden = denied.len() - shown.len();
        let mut msg = format!("not allowed to run {domain}.{service} on ");
        if !shown.is_empty() {
            msg.push_str(&shown.join(", "));
        }
        if hidden > 0 {
            msg.push_str(&format!("{}{hidden} entit{}", if shown.is_empty() { "" } else { " and " }, if hidden == 1 { "y" } else { "ies" }));
        }
        Err(Deny(msg))
    }
}

/// The entities of a call that need step-up from away ([`step_up_action`]).
pub fn step_up_targets(hub: &Hub, domain: &str, service: &str, target: &Target, data: &Map<String, Value>) -> Vec<String> {
    let mut out: Vec<String> = call_targets(hub, domain, service, target)
        .into_iter()
        .filter(|e| step_up_action(e, acting_service(domain, service, e), hub.states.get(e).as_ref()))
        .collect();
    out.extend(replaced_entries(hub, domain, service, data));
    out
}

/// `device.replace` with a lock, alarm panel or entry on either side: what already operates
/// the one device will operate the other. The entities concerned.
pub fn replaced_entries(hub: &Hub, domain: &str, service: &str, data: &Map<String, Value>) -> Vec<String> {
    if (domain, service) != ("device", "replace") || data.get("dry_run").and_then(Value::as_bool) == Some(true) {
        return vec![];
    }
    let ids = ["old_device_id", "new_device_id"].iter().filter_map(|k| data.get(*k)?.as_str().map(str::to_owned)).collect();
    hub.resolve_target(&Target { device_id: ids, ..Default::default() }).into_iter().filter(|e| opener(hub, e)).collect()
}

/// `ids` and the members of the groups among them (at any depth): a group's services fan
/// out to its members, whatever the group itself looks like.
pub fn with_members(hub: &Hub, ids: &[String]) -> Vec<String> {
    let mut all = ids.to_vec();
    let mut i = 0;
    while let Some(e) = all.get(i).cloned() {
        let members = hub.states.get(&e).and_then(|s| s.attributes.get("entity_id").map(crate::core::value_to_list)).unwrap_or_default();
        for m in members.into_iter().filter(|m| domain_of(m) == domain_of(&e) || domain_of(&e) == "group") {
            if !all.contains(&m) {
                all.push(m);
            }
        }
        i += 1;
    }
    all
}

/// Can some service of this entity (or of a group's member) unlock, disarm or open a way in
/// (or a valve)?
pub fn opener(hub: &Hub, entity_id: &str) -> bool {
    with_members(hub, &[entity_id.to_owned()]).iter().any(|e| {
        let st = hub.states.get(e);
        ["unlock", "disarm", "open_cover", "open_valve"].iter().any(|s| step_up_action(e, s, st.as_ref()))
    })
}

/// `entity_id` can open something and would be new in a room when its own area becomes
/// `area` (none: its device's): automations that act on the whole room would operate it.
pub fn opener_into_area(hub: &Hub, entity_id: &str, area: Option<&str>) -> Option<String> {
    let e = hub.registry.entity(entity_id);
    let device = || e.as_ref().and_then(|e| hub.registry.device(e.device_id.as_deref()?)?.area_id);
    let new = area.filter(|a| !a.is_empty()).map(str::to_owned).or_else(device)?;
    (hub.registry.entity_area(entity_id) != Some(new) && opener(hub, entity_id)).then(|| format!("{entity_id} in another room"))
}

/// The same for a device and its entities that have no area of their own.
pub fn opener_device_into_area(hub: &Hub, device_id: &str, area: Option<&str>) -> Option<String> {
    let area = area.filter(|a| !a.is_empty())?;
    let follows = |e: &String| hub.registry.entity(e).is_none_or(|e| e.area_id.is_none());
    hub.registry.entities_of_device(device_id).iter().filter(|e| follows(e)).find_map(|e| opener_into_area(hub, e, Some(area)))
}

/// The first entity named in the options of a group that can open something and is not in
/// `before`: whatever operates the group operates it too.
pub fn opener_into_group(hub: &Hub, before: &Map<String, Value>, after: &Value) -> Option<String> {
    let (mut old, mut new) = (vec![], vec![]);
    before.values().for_each(|v| entity_values(hub, v, &mut old));
    entity_values(hub, after, &mut new);
    new.into_iter().find(|e| !old.contains(e) && opener(hub, e)).map(|e| format!("{e} in a group"))
}

/// What `homeassistant.turn_on` / `turn_off` amounts to for this entity (`lock.lock`,
/// `cover.close_cover`, …); other services as they are.
pub fn acting_service<'a>(domain: &str, service: &'a str, entity_id: &str) -> &'a str {
    match (domain, service, crate::core::services::on_off_services(domain_of(entity_id))) {
        ("homeassistant", "turn_on", Some((on, _))) => on,
        ("homeassistant", "turn_off", Some((_, off))) => off,
        _ => service,
    }
}

/// The entities of a call recorded in the access log ([`audited_action`]).
pub fn audited_targets(hub: &Hub, domain: &str, service: &str, target: &Target) -> Vec<String> {
    call_targets(hub, domain, service, target).into_iter().filter(|e| audited_action(e, service, hub.states.get(e).as_ref())).collect()
}

// ------------------------------------------------------------------ view as

/// One entity as a principal sees it ([`visibility`]).
#[derive(Debug, Clone, Serialize)]
pub struct SeenEntity {
    pub entity_id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area_id: Option<String>,
    /// May operate it (ordinary actions: on / off, close…).
    pub control: bool,
    /// The entity has sensitive actions (unlock, disarm, open the garage…).
    pub sensitive: bool,
    /// May perform those sensitive actions.
    pub sensitive_control: bool,
}

/// What `p` may see and do, evaluated with the live permission check (no token, no
/// session: read-only, for an admin's "view as"). Visible entities only, plus counts.
pub fn visibility(hub: &Hub, p: &Principal) -> Value {
    let mut states = hub.states.all();
    states.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
    let total = states.len();
    let mut seen = vec![];
    for st in &states {
        let id = st.entity_id.as_str();
        if !p.can_view(id) {
            continue;
        }
        let sens = sensitive(id, "turn_on", Some(st));
        let name = st.attributes.get("friendly_name").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| id.to_owned());
        // "turn_off" never opens: ordinary control; "turn_on" is the riskiest (opening).
        let control = p.can_control(hub, id, "turn_off") || (!sens && p.can_control(hub, id, "turn_on"));
        seen.push(SeenEntity {
            entity_id: id.to_owned(),
            name,
            area_id: hub.registry.entity_area(id),
            control,
            sensitive: sens,
            sensitive_control: sens && p.can_control(hub, id, "turn_on"),
        });
    }
    let mut areas: Vec<Value> = hub
        .registry
        .areas()
        .into_iter()
        .filter_map(|a| {
            let n = seen.iter().filter(|e| e.area_id.as_deref() == Some(a.id.as_str())).count();
            (n > 0).then(|| serde_json::json!({ "id": a.id, "name": a.name, "visible": n }))
        })
        .collect();
    areas.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let controllable = seen.iter().filter(|e| e.control).count();
    let sensitive_ok: Vec<&str> = seen.iter().filter(|e| e.sensitive_control).map(|e| e.entity_id.as_str()).collect();
    serde_json::json!({
        "role": p.role,
        "all": p.all_scope(),
        "counts": { "total": total, "visible": seen.len(), "controllable": controllable, "sensitive": sensitive_ok.len(), "hidden": total - seen.len() },
        "areas": areas,
        "sensitive": sensitive_ok,
        "entities": seen,
    })
}

/// Strings anywhere in `v` that are known entity ids (script fields naming targets).
pub fn entity_values(hub: &Hub, v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => {
            for part in s.split(',').map(str::trim) {
                if split_entity_id(part).is_some() && hub.states.get(part).is_some() && !out.iter().any(|o| o == part) {
                    out.push(part.to_owned());
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| entity_values(hub, x, out)),
        Value::Object(o) => o.values().for_each(|x| entity_values(hub, x, out)),
        _ => {}
    }
}

#[cfg(test)]
mod access_snapshot;
#[cfg(test)]
mod tests;
