//! Setup journey ("Next step", docs/journey.md): an ordered list of setup steps whose "done" is derived from the
//! hub's state, never from clicks — finishing a step anywhere (Settings, the assistant, the API) counts. Per user
//! the hub keeps only "Not now" (snoozed for [`SNOOZE_DAYS`]), "Don't suggest this" (dismissed) and which step was
//! last surfaced: at most one *new* suggestion a day, the same step may keep showing.
//!
//! Who sees what: owner / admins every step; members only the steps about themselves (`phone`); restricted users
//! and guests none. Texts are UI i18n keys (`journey.step.<id>.*`); the hub returns ids only.

use crate::auth::Role;
use crate::core::Hub;
use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Steps in the order they are suggested.
pub const STEPS: [Step; 6] = [Step::House, Step::HomeLocation, Step::Zones, Step::Ai, Step::SecureConnection, Step::Phone];

/// "Not now" hides a step for this long.
pub const SNOOZE_DAYS: i64 = 3;

const K_USER: &str = "journey/users/";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// A house plan exists (onboarding interview, import or editor).
    House,
    /// The home location is set (not the placeholder, not 0,0).
    HomeLocation,
    /// At least one zone besides home.
    Zones,
    /// An AI provider is configured and its last test did not fail.
    Ai,
    /// This client already reaches the hub over a secure page, or there is nothing to switch to (the hub serves no
    /// HTTPS: turning it on is a config-file change, not a step to suggest).
    SecureConnection,
    /// The user has paired at least one phone.
    Phone,
}

impl Step {
    pub fn id(self) -> &'static str {
        match self {
            Step::House => "house",
            Step::HomeLocation => "home_location",
            Step::Zones => "zones",
            Step::Ai => "ai",
            Step::SecureConnection => "secure_connection",
            Step::Phone => "phone",
        }
    }

    pub fn parse(id: &str) -> Option<Step> {
        STEPS.into_iter().find(|s| s.id() == id)
    }

    /// Whether `role` is offered this step: admins all, members only their own phone, others none.
    pub fn for_role(self, role: Role) -> bool {
        match role {
            Role::Owner | Role::Admin => true,
            Role::Member => self == Step::Phone,
            Role::Restricted | Role::Guest => false,
        }
    }

    /// One plain sentence for the assistant's context (English, like the rest of the system prompt).
    pub fn assistant_line(self) -> &'static str {
        match self {
            Step::House => "describe their home (rooms and floors) so Alfred can show the house",
            Step::HomeLocation => "set the home location (Settings › General), so sunrise, weather and presence are right",
            Step::Zones => "add a place they often go, like work or school (Settings › Zones), for arrival and leaving automations",
            Step::Ai => "connect an AI provider (Settings › Assistant) so Alfred understands any request",
            Step::SecureConnection => "switch this device to the secure connection (trust the hub's certificate once, then use its HTTPS address; Home › Next step walks through it) so passwords and camera views stay private",
            Step::Phone => "connect the Alfred app on their phone (Settings › Phones) for notifications and presence",
        }
    }
}

/// What the hub knows about the setup, for one user (from state; see [`Facts::gather`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Facts {
    pub house: bool,
    pub home_location: bool,
    pub zones: bool,
    pub ai: bool,
    pub secure: bool,
    pub phone: bool,
}

impl Facts {
    pub fn done(&self, s: Step) -> bool {
        match s {
            Step::House => self.house,
            Step::HomeLocation => self.home_location,
            Step::Zones => self.zones,
            Step::Ai => self.ai,
            Step::SecureConnection => self.secure,
            Step::Phone => self.phone,
        }
    }

    /// Reads the hub's state. `ai_ok`: [`crate::ai::Assistant::setup_ok`]; `secure_client`: the asking client is on
    /// a secure page already (the UI passes `window.isSecureContext`).
    pub fn gather(hub: &Arc<Hub>, user_id: &str, ai_ok: bool, secure_client: bool) -> Facts {
        Self::gather_with(hub, user_id, ai_ok, secure_client, crate::tls::current().is_some())
    }

    /// [`Facts::gather`] with whether the hub serves HTTPS given (tests cannot start the real listener).
    pub fn gather_with(hub: &Arc<Hub>, user_id: &str, ai_ok: bool, secure_client: bool, https_served: bool) -> Facts {
        let cfg = hub.core_config();
        Facts {
            house: crate::house::load(hub).is_some(),
            home_location: location_set(&cfg),
            zones: crate::integrations::zone::list(hub).map(|z| !z.is_empty()).unwrap_or(false),
            ai: ai_ok,
            secure: secure_client || !https_served,
            phone: crate::mobile::Mobile::of(hub).devices().iter().any(|d| d.user_id == user_id),
        }
    }
}

/// The home location was set: not the onboarding placeholder nobody confirmed, and not 0,0.
pub fn location_set(cfg: &crate::core::CoreConfig) -> bool {
    !cfg.location_unset() && !(cfg.latitude == 0.0 && cfg.longitude == 0.0)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StepState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dismissed: bool,
}

/// One user's journey memory.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UserState {
    #[serde(default)]
    pub steps: BTreeMap<String, StepState>,
    #[serde(default)]
    pub last_shown_step: Option<String>,
    #[serde(default)]
    pub last_shown_at: Option<DateTime<Utc>>,
}

impl UserState {
    fn step(&self, s: Step) -> StepState {
        self.steps.get(s.id()).cloned().unwrap_or_default()
    }

    /// Open for suggesting: not done, not dismissed, not snoozed.
    fn open(&self, s: Step, facts: &Facts, now: DateTime<Utc>) -> bool {
        let st = self.step(s);
        !facts.done(s) && !st.dismissed && st.snoozed_until.is_none_or(|u| u <= now)
    }

    /// The step to surface now (and whether it is a new one, to be recorded). The step shown last keeps showing
    /// while it is open; a different one only on a new local day (`tz`).
    pub fn next(&self, role: Role, facts: &Facts, now: DateTime<Utc>, tz: chrono_tz::Tz) -> (Option<Step>, bool) {
        let open: Vec<Step> = STEPS.into_iter().filter(|s| s.for_role(role) && self.open(*s, facts, now)).collect();
        if let Some(last) = self.last_shown_step.as_deref().and_then(Step::parse) {
            if open.contains(&last) {
                return (Some(last), false);
            }
        }
        let fresh_day = self.last_shown_at.is_none_or(|at| at.with_timezone(&tz).date_naive() != now.with_timezone(&tz).date_naive());
        match open.first() {
            Some(s) if fresh_day => (Some(*s), true),
            _ => (None, false),
        }
    }

    pub fn snooze(&mut self, s: Step, now: DateTime<Utc>) {
        self.steps.entry(s.id().into()).or_default().snoozed_until = Some(now + Duration::days(SNOOZE_DAYS));
    }

    pub fn dismiss(&mut self, s: Step) {
        self.steps.entry(s.id().into()).or_default().dismissed = true;
    }

    /// Undo "Don't suggest this" (and any snooze).
    pub fn restore(&mut self, s: Step) {
        self.steps.remove(s.id());
    }

    /// `GET /api/journey` body: `{next: {id} | null, steps: [{id, done, snoozed_until, dismissed}]}`.
    pub fn view(&self, next: Option<Step>, role: Role, facts: &Facts) -> Value {
        let steps: Vec<Value> = STEPS
            .into_iter()
            .filter(|s| s.for_role(role))
            .map(|s| {
                let st = self.step(s);
                json!({ "id": s.id(), "done": facts.done(s), "snoozed_until": st.snoozed_until, "dismissed": st.dismissed })
            })
            .collect();
        json!({ "next": next.map(|s| json!({ "id": s.id() })), "steps": steps })
    }
}

pub fn load(hub: &Hub, user_id: &str) -> UserState {
    hub.storage.get(&format!("{K_USER}{user_id}")).ok().flatten().unwrap_or_default()
}

pub fn save(hub: &Hub, user_id: &str, st: &UserState) -> Result<()> {
    hub.storage.set(&format!("{K_USER}{user_id}"), st)
}

/// The next step for a user; records it as shown when it is a new one (`record`).
pub fn next_for(hub: &Hub, user_id: &str, role: Role, facts: &Facts, now: DateTime<Utc>, record: bool) -> (UserState, Option<Step>) {
    let mut st = load(hub, user_id);
    let (next, new) = st.next(role, facts, now, hub.core_config().tz());
    if new && record {
        st.last_shown_step = next.map(|s| s.id().to_owned());
        st.last_shown_at = Some(now);
        if let Err(e) = save(hub, user_id, &st) {
            tracing::warn!("journey: saving: {e:#}");
        }
    }
    (st, next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 21, h, 0, 0).unwrap()
    }
    const UTC: chrono_tz::Tz = chrono_tz::UTC;

    #[test]
    fn steps_in_order_and_done_ones_skipped() {
        let st = UserState::default();
        let mut f = Facts::default();
        assert_eq!(st.next(Role::Owner, &f, at(9), UTC), (Some(Step::House), true));
        f.house = true;
        assert_eq!(st.next(Role::Owner, &f, at(9), UTC).0, Some(Step::HomeLocation));
        f.home_location = true;
        assert_eq!(st.next(Role::Owner, &f, at(9), UTC).0, Some(Step::Zones));
        f.zones = true;
        assert_eq!(st.next(Role::Owner, &f, at(9), UTC).0, Some(Step::Ai));
        f.ai = true;
        assert_eq!(st.next(Role::Owner, &f, at(9), UTC).0, Some(Step::SecureConnection));
        f.secure = true;
        assert_eq!(st.next(Role::Owner, &f, at(9), UTC).0, Some(Step::Phone));
        f.phone = true;
        assert_eq!(st.next(Role::Owner, &f, at(9), UTC).0, None);
    }

    #[test]
    fn audience_admins_all_members_phone_guests_none() {
        let st = UserState::default();
        let f = Facts::default();
        assert_eq!(st.next(Role::Admin, &f, at(9), UTC).0, Some(Step::House));
        assert_eq!(st.next(Role::Member, &f, at(9), UTC).0, Some(Step::Phone));
        assert_eq!(st.next(Role::Restricted, &f, at(9), UTC).0, None);
        assert_eq!(st.next(Role::Guest, &f, at(9), UTC).0, None);
        let ids = |r: Role| st.view(None, r, &f)["steps"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(ids(Role::Owner).len(), STEPS.len());
        assert_eq!(ids(Role::Member), vec!["phone"]);
        assert!(ids(Role::Guest).is_empty());
    }

    #[test]
    fn one_new_suggestion_a_day_the_same_may_keep_showing() {
        let mut st = UserState::default();
        let f = Facts::default();
        let (n, new) = st.next(Role::Owner, &f, at(9), UTC);
        assert_eq!((n, new), (Some(Step::House), true));
        st.last_shown_step = Some("house".into());
        st.last_shown_at = Some(at(9));
        // Same step again later that day: still shown, not "new".
        assert_eq!(st.next(Role::Owner, &f, at(18), UTC), (Some(Step::House), false));
        // Done the same day: nothing new until tomorrow.
        let done = Facts { house: true, ..f };
        assert_eq!(st.next(Role::Owner, &done, at(18), UTC), (None, false));
        assert_eq!(st.next(Role::Owner, &done, at(9) + Duration::days(1), UTC), (Some(Step::HomeLocation), true));
    }

    #[test]
    fn snooze_hides_for_three_days_dismiss_until_restored() {
        let mut st = UserState::default();
        let f = Facts::default();
        st.snooze(Step::House, at(9));
        assert_eq!(st.next(Role::Owner, &f, at(10), UTC).0, Some(Step::HomeLocation));
        assert_eq!(st.next(Role::Owner, &f, at(9) + Duration::days(2), UTC).0, Some(Step::HomeLocation));
        assert_eq!(st.next(Role::Owner, &f, at(9) + Duration::days(3), UTC).0, Some(Step::House));
        st.dismiss(Step::House);
        assert_eq!(st.next(Role::Owner, &f, at(9) + Duration::days(30), UTC).0, Some(Step::HomeLocation));
        let v = st.view(None, Role::Owner, &f);
        assert_eq!(v["steps"][0]["dismissed"], true);
        st.restore(Step::House);
        assert_eq!(st.next(Role::Owner, &f, at(9) + Duration::days(30), UTC).0, Some(Step::House));
    }

    #[test]
    fn snoozing_the_shown_step_waits_for_the_next_day() {
        let mut st = UserState { last_shown_step: Some("house".into()), last_shown_at: Some(at(9)), ..Default::default() };
        st.snooze(Step::House, at(9));
        let f = Facts::default();
        assert_eq!(st.next(Role::Owner, &f, at(12), UTC).0, None);
        assert_eq!(st.next(Role::Owner, &f, at(9) + Duration::days(1), UTC).0, Some(Step::HomeLocation));
    }

    #[test]
    fn location_rule() {
        let mut c = crate::core::CoreConfig::default();
        assert!(!location_set(&c), "placeholder");
        c.latitude = 50.45;
        c.longitude = 30.52;
        assert!(location_set(&c));
        c.latitude = 0.0;
        c.longitude = 0.0;
        c.location_confirmed = true;
        assert!(!location_set(&c), "0,0");
        let d = crate::core::CoreConfig { location_confirmed: true, ..Default::default() };
        assert!(location_set(&d), "confirmed placeholder coordinates count");
    }

    #[test]
    fn ids_round_trip() {
        for s in STEPS {
            assert_eq!(Step::parse(s.id()), Some(s));
        }
        assert_eq!(Step::parse("nope"), None);
    }
}
