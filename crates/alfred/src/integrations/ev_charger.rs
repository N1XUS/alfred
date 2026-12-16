//! Shared core of the EV charger integrations (`go_e`, `easee`): every
//! charger gets the same entities, so the Energy page, price automations and
//! the UI treat them alike:
//!
//! - `sensor.<name>_status` (enum; the vendor's list of states),
//!   `sensor.<name>_power` (W), `sensor.<name>_session_energy` and
//!   `sensor.<name>_total_energy` (kWh, `total_increasing`; the lifetime
//!   total is an Energy page consumer);
//! - `switch.<name>_charging` (off = stop / pause, on = charge),
//!   `number.<name>_charging_current` (A) and, for chargers with phase
//!   switching, `select.<name>_phase_mode`.
//!
//! Vendors keep their API code: they turn a raw reading into a [`Reading`]
//! and carry out a parsed [`Command`] ([`Vendor`]); [`Owner`] maps service
//! calls on the entities to commands.

use super::SetupCtx;
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Map, Value};
use std::sync::{Arc, OnceLock};

/// Options of the phase mode select.
pub const PHASE_MODES: [&str; 3] = ["auto", "1_phase", "3_phase"];

/// One reading in common units; vendors round as their API needs.
#[derive(Debug, Clone, Default)]
pub struct Reading {
    pub status: &'static str,
    /// Vendor details on the status sensor (error code, raw mode …).
    pub status_attrs: Map<String, Value>,
    pub power_w: Option<f64>,
    pub session_kwh: Option<f64>,
    pub total_kwh: Option<f64>,
    pub charging: Option<bool>,
    pub charging_attrs: Map<String, Value>,
    pub current_a: Option<f64>,
    /// Slider range of the charging current.
    pub current_min: u32,
    pub current_max: f64,
    pub current_attrs: Map<String, Value>,
    /// Index into [`PHASE_MODES`] (chargers with phase switching).
    pub phase_mode: Option<usize>,
}

/// What the charging switch should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    On,
    Off,
    /// Resolved by the vendor from its last raw reading.
    Toggle,
}

/// A service call on one charger entity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Charging(Switch),
    /// Requested charging current (A), not yet range-checked.
    Current(f64),
    /// Index into [`PHASE_MODES`].
    PhaseMode(usize),
}

struct Ids {
    name: String,
    status: String,
    power: String,
    session: String,
    total: String,
    charging: String,
    current: String,
    phases: Option<String>,
}

/// The entities of one charger.
pub struct Entities {
    hub: Arc<Hub>,
    statuses: &'static [&'static str],
    ids: OnceLock<Ids>,
}

impl Entities {
    /// `statuses`: the options of the status sensor.
    pub fn new(hub: Arc<Hub>, statuses: &'static [&'static str]) -> Self {
        Self { hub, statuses, ids: OnceLock::new() }
    }

    /// Create the entities (`uid("status")` … as unique ids, `<name> Status` …).
    pub fn add(
        &self,
        ctx: &mut SetupCtx,
        uid: impl Fn(&str) -> String,
        name: String,
        device: crate::core::registry::Device,
        phases: bool,
        owner: Arc<dyn EntityOwner>,
    ) {
        let mut add = |k: &str, domain: &str, label: &str, owner: Option<Arc<dyn EntityOwner>>| {
            ctx.add_entity(&uid(k), domain, &format!("{name} {label}"), Some(device.clone()), None, owner)
        };
        let ids = Ids {
            status: add("status", "sensor", "Status", None),
            power: add("power", "sensor", "Power", None),
            session: add("session_energy", "sensor", "Session energy", None),
            total: add("total_energy", "sensor", "Total energy", None),
            charging: add("charging", "switch", "Charging", Some(owner.clone())),
            current: add("current", "number", "Charging current", Some(owner.clone())),
            phases: phases.then(|| add("phase_mode", "select", "Phase mode", Some(owner))),
            name,
        };
        let _ = self.ids.set(ids);
    }

    /// Publish a reading; `available: false` marks every entity unavailable.
    pub fn publish(&self, r: &Reading, available: bool) {
        let Some(ids) = self.ids.get() else { return };
        let put = |id: &str, st: Option<f64>, label: &str, attrs: Value, extra: &Map<String, Value>| {
            self.put(id, st.map(crate::integrations::demo::fmt_num), available, &format!("{} {label}", ids.name), attrs, extra);
        };
        let none = Map::new();
        self.put(
            &ids.status,
            Some(r.status.to_owned()),
            available,
            &format!("{} Status", ids.name),
            json!({"device_class": "enum", "options": self.statuses, "icon": "mdi:ev-station"}),
            &r.status_attrs,
        );
        put(&ids.power, r.power_w, "Power", json!({"unit_of_measurement": "W", "device_class": "power", "state_class": "measurement"}), &none);
        let energy = json!({"unit_of_measurement": "kWh", "device_class": "energy", "state_class": "total_increasing"});
        put(&ids.session, r.session_kwh, "Session energy", energy.clone(), &none);
        put(&ids.total, r.total_kwh, "Total energy", energy, &none);
        let on = r.charging.map(|on| if on { "on" } else { "off" }.to_owned());
        self.put(&ids.charging, on, available, &format!("{} Charging", ids.name), json!({"icon": "mdi:ev-plug-type2"}), &r.charging_attrs);
        put(
            &ids.current,
            r.current_a,
            "Charging current",
            json!({"min": r.current_min, "max": r.current_max, "step": 1, "mode": "slider", "unit_of_measurement": "A", "icon": "mdi:current-ac"}),
            &r.current_attrs,
        );
        if let Some(p) = &ids.phases {
            let mode = r.phase_mode.and_then(|m| PHASE_MODES.get(m)).map(|m| m.to_string());
            self.put(p, mode, available, &format!("{} Phase mode", ids.name), json!({"options": PHASE_MODES, "icon": "mdi:sine-wave"}), &none);
        }
    }

    fn put(&self, id: &str, st: Option<String>, available: bool, friendly: &str, attrs: Value, extra: &Map<String, Value>) {
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(friendly));
        if let Value::Object(m) = attrs {
            a.extend(m);
        }
        a.extend(extra.clone());
        self.hub.set_state(id, &st.filter(|_| available).unwrap_or_else(|| crate::core::STATE_UNAVAILABLE.into()), a, Context::new());
    }

    /// Map one service call on one entity to a command (`label` names the vendor in errors).
    pub fn parse(&self, label: &str, entity_id: &str, service: &str, data: &Map<String, Value>) -> Result<Command> {
        let ids = self.ids.get().ok_or_else(|| anyhow!("charger not ready"))?;
        if entity_id == ids.charging {
            return Ok(Command::Charging(match service {
                "turn_on" => Switch::On,
                "turn_off" => Switch::Off,
                "toggle" => Switch::Toggle,
                s => bail!("switch.{s} is not supported by {label}"),
            }));
        }
        if entity_id == ids.current {
            if service != "set_value" {
                bail!("number.{service} is not supported by {label}");
            }
            let v = data.get("value").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).ok_or_else(|| anyhow!("value required"))?;
            return Ok(Command::Current(v));
        }
        if ids.phases.as_deref() == Some(entity_id) {
            if service != "select_option" {
                bail!("select.{service} is not supported by {label}");
            }
            let opt = data.get("option").and_then(Value::as_str).ok_or_else(|| anyhow!("option required"))?;
            let i = PHASE_MODES.iter().position(|m| *m == opt).ok_or_else(|| anyhow!("unknown phase mode '{opt}' (auto, 1_phase, 3_phase)"))?;
            return Ok(Command::PhaseMode(i));
        }
        bail!("{entity_id} is read-only")
    }
}

/// A vendor's charger: its entities and how it carries out commands.
#[async_trait]
pub trait Vendor: Send + Sync + 'static {
    /// Vendor name in error messages ("go-e").
    const LABEL: &'static str;
    fn entities(&self) -> &Entities;
    fn owner_name(&self) -> String;
    /// Carry out one command (range checks included).
    async fn execute(&self, cmd: Command) -> Result<()>;
    /// After all commands of a call (e.g. re-read the charger).
    async fn after_commands(&self) -> Result<()> {
        Ok(())
    }
}

/// Owner of a charger's controllable entities.
pub struct Owner<V>(pub Arc<V>);

#[async_trait]
impl<V: Vendor> EntityOwner for Owner<V> {
    fn owner_name(&self) -> String {
        self.0.owner_name()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        for id in &call.entity_ids {
            let cmd = self.0.entities().parse(V::LABEL, id, &call.service, &call.data)?;
            self.0.execute(cmd).await?;
        }
        self.0.after_commands().await?;
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;
    use parking_lot::Mutex;

    struct Fake {
        ev: Entities,
        done: Mutex<Vec<Command>>,
    }

    #[async_trait]
    impl Vendor for Fake {
        const LABEL: &'static str = "Fake";
        fn entities(&self) -> &Entities {
            &self.ev
        }
        fn owner_name(&self) -> String {
            "fake:1".into()
        }
        async fn execute(&self, cmd: Command) -> Result<()> {
            self.done.lock().push(cmd);
            Ok(())
        }
    }

    #[tokio::test]
    async fn shared_entities_commands_and_unavailable() {
        let (h, _d) = hub();
        let mut ctx = SetupCtx::new(h.clone(), entry("fake", "f1", json!({})));
        let fake = Arc::new(Fake { ev: Entities::new(h.clone(), &["idle", "charging"]), done: Mutex::new(vec![]) });
        let device = crate::integrations::webostv::device_for("fake", "Car", "Fake", None, "fake_1");
        fake.ev.add(&mut ctx, |k| format!("c_{k}"), "Car".into(), device, true, Arc::new(Owner(fake.clone())));
        let r = Reading {
            status: "charging",
            power_w: Some(7400.0),
            session_kwh: Some(1.25),
            total_kwh: Some(10.0),
            charging: Some(true),
            current_a: Some(16.0),
            current_min: 6,
            current_max: 32.0,
            phase_mode: Some(2),
            ..Default::default()
        };
        fake.ev.publish(&r, true);
        assert_eq!(state(&h, "sensor.car_status"), "charging");
        assert_eq!(attr(&h, "sensor.car_status", "options"), json!(["idle", "charging"]));
        assert_eq!(state(&h, "sensor.car_power"), "7400");
        assert_eq!(state(&h, "sensor.car_session_energy"), "1.25");
        assert_eq!(state(&h, "switch.car_charging"), "on");
        assert_eq!(state(&h, "select.car_phase_mode"), "3_phase");

        for (domain, service, data) in [
            ("switch", "toggle", json!({"entity_id": "switch.car_charging"})),
            ("number", "set_value", json!({"entity_id": "number.car_charging_current", "value": "10"})),
            ("select", "select_option", json!({"entity_id": "select.car_phase_mode", "option": "1_phase"})),
        ] {
            call(&h, domain, service, data).await.unwrap();
        }
        // (The hub resolves switch.toggle of an "on" switch to turn_off.)
        assert_eq!(*fake.done.lock(), [Command::Charging(Switch::Off), Command::Current(10.0), Command::PhaseMode(1)]);
        assert_eq!(fake.ev.parse("Fake", "switch.car_charging", "toggle", &Map::new()).unwrap(), Command::Charging(Switch::Toggle));
        let e = fake.ev.parse("Fake", "select.car_phase_mode", "select_option", json!({"option": "2_phase"}).as_object().unwrap()).unwrap_err();
        assert!(e.to_string().contains("unknown phase mode"));
        assert_eq!(fake.ev.parse("Fake", "switch.car_charging", "lock", &Map::new()).unwrap_err().to_string(), "switch.lock is not supported by Fake");
        assert_eq!(fake.ev.parse("Fake", "sensor.car_power", "turn_on", &Map::new()).unwrap_err().to_string(), "sensor.car_power is read-only");

        // Unavailable: every entity, attributes kept.
        fake.ev.publish(&r, false);
        for id in
            ["sensor.car_status", "sensor.car_power", "sensor.car_total_energy", "switch.car_charging", "number.car_charging_current", "select.car_phase_mode"]
        {
            assert_eq!(state(&h, id), "unavailable", "{id}");
        }
        assert_eq!(attr(&h, "number.car_charging_current", "max"), json!(32.0));
    }
}
