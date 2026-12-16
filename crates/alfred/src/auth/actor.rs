//! Who started a run: the caller of a script, a scene or a manual automation run (#44).
//!
//! An [`Actor`] is built once per request (REST / WS / assistant / MCP) and passed down
//! explicitly — `Hub::call_service_by` → `ServiceCall::actor` → the script engine's
//! `Runner` → nested scripts and scenes — so every step of the run is authorized as that
//! caller: service access level and entity scope ([`Principal::check_call`]), the token
//! allowlist, and step-up from away for unlocking / disarming / opening an entry.
//! Runs with no caller (triggers, schedules, the hub itself) carry no actor and keep the
//! hub's rights.

use super::perm::{self, Deny, Principal};
use crate::core::{Hub, Target};
use crate::i18n::{Msg, MsgError};
use serde_json::{Map, Value};

/// A token's entity / area allowlist (MCP tokens): exact ids or `domain.*`.
#[derive(Debug, Clone, Default)]
pub struct Allowlist {
    pub entities: Vec<String>,
    pub areas: Vec<String>,
}

impl Allowlist {
    pub fn allows(&self, hub: &Hub, entity_id: &str) -> bool {
        let dom = crate::core::split_entity_id(entity_id).map(|d| d.0).unwrap_or("");
        self.entities.iter().any(|p| p == entity_id || p.strip_suffix(".*").is_some_and(|d| d == dom))
            || hub.registry.entity_area(entity_id).is_some_and(|a| self.areas.contains(&a))
    }
}

/// The caller acts from away without a fresh step-up: what the challenge offers.
#[derive(Debug, Clone)]
pub struct StepUpNeed {
    pub minutes: u32,
    pub methods: Vec<&'static str>,
}

/// A step needs a fresh step-up the caller has not done (HTTP 401 `step_up_required`).
#[derive(Debug, Clone)]
pub struct StepUpRequired {
    /// `domain.service` of the step.
    pub action: String,
    pub minutes: u32,
    pub methods: Vec<&'static str>,
}

impl std::fmt::Display for StepUpRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} from away needs your password or a code from your authenticator app", self.action)
    }
}

impl std::error::Error for StepUpRequired {}

/// The caller of a run (see the module docs).
#[derive(Debug, Clone)]
pub struct Actor {
    pub who: Principal,
    /// Token allowlist (`None`: the user's own scope only).
    pub allow: Option<Allowlist>,
    /// `Some`: from away without a fresh step-up — step-up actions are refused.
    pub step_up: Option<StepUpNeed>,
}

impl Actor {
    pub fn new(who: Principal) -> Self {
        Actor { who, allow: None, step_up: None }
    }

    pub fn with_allowlist(mut self, allow: Option<Allowlist>) -> Self {
        self.allow = allow.filter(|a| !a.entities.is_empty() || !a.areas.is_empty());
        self
    }

    pub fn with_step_up(mut self, need: Option<StepUpNeed>) -> Self {
        self.step_up = need;
        self
    }

    /// May this caller run `domain.service` on `target` as a step of a run? Errors:
    /// [`Deny`] (wrapped in the translatable `script.step_not_allowed`) or
    /// [`StepUpRequired`]. `target` must already hold data's entity ids (`take_target`).
    pub fn authorize(&self, hub: &Hub, domain: &str, service: &str, target: &Target, data: &Map<String, Value>) -> anyhow::Result<()> {
        // `script.<id>` acts on `script.<id>` (restricted users may hold it in scope).
        let named;
        let (service_for_check, target) = if domain == "script" && !matches!(service, "turn_on" | "turn_off" | "toggle" | "reload") && target.is_empty() {
            named = Target::entities([format!("script.{service}")]);
            ("turn_on", &named)
        } else {
            (service, target)
        };
        self.who.check_call(hub, domain, service_for_check, target, data).map_err(|d| denied(domain, service, d))?;
        if let Some(a) = &self.allow {
            let mut ids = perm::call_targets(hub, domain, service_for_check, target);
            if domain == "script" {
                perm::entity_values(hub, &Value::Object(data.clone()), &mut ids);
            }
            if ids.is_empty() {
                return Err(denied(domain, service, Deny("tokens with an allowlist must target entities explicitly".into())));
            }
            if let Some(e) = ids.iter().find(|e| !a.allows(hub, e)) {
                return Err(denied(domain, service, Deny(format!("{e} is outside this token's allowlist"))));
            }
        }
        if let Some(n) = &self.step_up {
            if !perm::step_up_targets(hub, domain, service, target).is_empty() {
                return Err(self.step_up_error(n, format!("{domain}.{service}")));
            }
        }
        Ok(())
    }

    /// `Err(StepUpRequired)` for `action` when this caller lacks a needed step-up.
    pub fn require_step_up(&self, action: &str) -> anyhow::Result<()> {
        match &self.step_up {
            Some(n) => Err(self.step_up_error(n, action.to_owned())),
            None => Ok(()),
        }
    }

    fn step_up_error(&self, n: &StepUpNeed, action: String) -> anyhow::Error {
        anyhow::Error::new(StepUpRequired { action, minutes: n.minutes, methods: n.methods.clone() })
    }

    /// Firing events from a run: admins only (as `POST /api/events`), members may
    /// report a scanned tag.
    pub fn may_fire(&self, event_type: &str) -> anyhow::Result<()> {
        if self.who.is_admin() || event_type == crate::automation::engine::EVENT_TAG_SCANNED {
            return Ok(());
        }
        Err(anyhow::Error::new(Deny(format!("firing {event_type} requires an admin")))
            .context(MsgError(Msg::new("script.event_not_allowed").p("event", event_type))))
    }
}

/// A refused step: the English reason, with the translatable message on top.
fn denied(domain: &str, service: &str, d: Deny) -> anyhow::Error {
    anyhow::Error::new(d).context(MsgError(Msg::new("script.step_not_allowed").p("service", format!("{domain}.{service}"))))
}

/// The step-up challenge an error asks for, when it (or its cause) is [`StepUpRequired`].
pub fn step_up_of(e: &anyhow::Error) -> Option<&StepUpRequired> {
    e.chain().find_map(|c| c.downcast_ref::<StepUpRequired>())
}

/// The refusal in an error chain, when a run stopped at a step the caller may not do.
pub fn deny_of(e: &anyhow::Error) -> Option<&Deny> {
    e.chain().find_map(|c| c.downcast_ref::<Deny>())
}
