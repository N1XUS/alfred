//! Lumped thermal model of the whole house, shared by the planner, the
//! learner, the simulator (tests, `heating.simulate`) and the demo physics.
//!
//! Per zone: head-height air temperature `T_a`. Per emitter: a first-order
//! "charge" state `x ∈ [0, 1]` (slab / radiator water / mat heat) that follows
//! the emitter input `u` with `tau_up` (heating) / `tau_down` (cooling, the
//! residual heat). Air:
//!
//! `dT_a/dt = Σ gain_e·x_e − loss·(T_a − T_out) − door_loss·door·(T_a − T_out) + Σ ua·(T_n − T_a)`
//!
//! Floor surface `T_f = T_a + surf_rise·x` (floor emitters). Operative (felt)
//! temperature `T_op = w·T_a + (1−w)·T_rad + Σ felt_bonus·x`, with the mean
//! radiant temperature `T_rad = T_a + FLOOR_VIEW·(T_f − T_a)` (the floor is
//! about a third of what a person "sees").
//!
//! Energy: an emitter at input `u` draws `u·P` kW of heat from its circuit's
//! source (or directly from the grid). Sources have a power limit and stages;
//! a house-wide electric cap is shared, direct electric loads first.
//!
//! Buffer tank: one mixed temperature `T_b`, stored energy
//! `V·4.186·(T_b − min_useful)/3600` kWh. Charging moves the source's heat into
//! it; circuits on the buffer draw their emitter heat from it instead of the
//! source (nothing below `min_useful`); standing loss `k·(T_b − 18)`.
//! Hot-water cylinders are planned separately (`dhw.rs`); their electric load
//! and boiler priority reach this model as per-step [`Inputs`].

use super::config::{EmitterKind, HouseConfig, SourceKind, BUFFER_DEFAULT_LOSS, TANK_AMBIENT_C};
use super::learn::Learned;
use serde::Serialize;

pub const FLOOR_VIEW: f64 = 0.3;
/// Model sub-step (hours).
pub const DT_H: f64 = 1.0 / 6.0;

#[derive(Debug, Clone, Serialize)]
pub struct EmitterP {
    pub id: String,
    pub name: String,
    pub zone: usize,
    pub kind: EmitterKind,
    pub gain: f64,
    pub tau_up_h: f64,
    pub tau_down_h: f64,
    pub surf_rise: f64,
    pub max_floor: Option<f64>,
    pub felt_bonus: f64,
    pub power_kw: f64,
    pub circuit: Option<usize>,
    pub direct: bool,
    pub thermostatic: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZoneP {
    pub id: String,
    pub name: String,
    pub loss: f64,
    pub door_loss: f64,
    pub w: f64,
    pub coupling: Vec<(usize, f64)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceP {
    pub id: String,
    pub name: String,
    pub power_kw: f64,
    pub stages: u32,
    /// Input energy per heat energy.
    pub input_factor: f64,
    pub electric: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CircuitP {
    pub id: String,
    pub name: String,
    pub source: usize,
    pub underfloor: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BufferP {
    /// kWh per °C of the whole tank.
    pub kwh_per_c: f64,
    pub min_useful: f64,
    pub max_c: f64,
    pub source: usize,
    /// Per circuit: draws from the buffer.
    pub circuits: Vec<bool>,
    pub loss_per_h: f64,
}

impl BufferP {
    pub fn stored_kwh(&self, t: f64) -> f64 {
        (self.kwh_per_c * (t - self.min_useful)).max(0.0)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct House {
    pub zones: Vec<ZoneP>,
    pub emitters: Vec<EmitterP>,
    pub sources: Vec<SourceP>,
    pub circuits: Vec<CircuitP>,
    pub max_power_kw: Option<f64>,
    pub buffer: Option<BufferP>,
}

/// Per-step inputs besides the emitter requests.
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    /// Charge the buffer from its source.
    pub buffer_charge: bool,
    /// Electric power already committed (hot-water elements, kW) against `max_power_kw`.
    pub reserved_kw: f64,
    /// Per source: busy with hot-water priority (serves no circuit and no buffer).
    pub source_busy: Vec<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HState {
    pub air: Vec<f64>,
    pub x: Vec<f64>,
    /// Thermostat hysteresis memory per emitter.
    pub calling: Vec<bool>,
    /// Circuit hysteresis memory (baseline policy).
    pub circuit_calling: Vec<bool>,
    /// Buffer mean temperature (°C; unused without a buffer).
    pub buffer_t: f64,
    /// Buffer thermostat memory (baseline policy).
    pub buffer_calling: bool,
    /// The buffer's source ran in the previous sub-step (counts starts).
    pub buffer_src_on: bool,
}

/// What happened during one `advance`.
#[derive(Debug, Clone, Default)]
pub struct Flow {
    /// Input power per source (kW, electric or gas).
    pub source_kw: Vec<f64>,
    /// Stages running per source.
    pub source_stages: Vec<u32>,
    /// Input power of direct electric emitters (kW).
    pub direct_kw: f64,
    /// Heat power delivered per emitter (kW) — attribution of source energy.
    pub emitter_kw: Vec<f64>,
    /// Heat into the buffer (kW).
    pub buffer_kw: f64,
}

impl House {
    /// Build model parameters: manual config value > learned > type default.
    pub fn from_config(cfg: &HouseConfig, learned: &Learned) -> House {
        let sources: Vec<SourceP> = cfg
            .sources
            .iter()
            .map(|s| SourceP {
                id: s.id.clone(),
                name: if s.name.is_empty() { s.id.replace('_', " ") } else { s.name.clone() },
                power_kw: learned.source_power(&s.id).unwrap_or(s.power_kw),
                stages: s.n_stages(),
                input_factor: s.input_factor(),
                electric: s.kind != SourceKind::GasBoiler,
            })
            .collect();
        let circuits: Vec<CircuitP> = cfg
            .circuits
            .iter()
            .map(|c| CircuitP {
                id: c.id.clone(),
                name: if c.name.is_empty() { c.id.replace('_', " ") } else { c.name.clone() },
                source: cfg.sources.iter().position(|s| s.id == c.source).unwrap_or(0),
                underfloor: c.kind == super::config::CircuitKind::Underfloor,
            })
            .collect();
        let mut zones = vec![];
        let mut emitters = vec![];
        for (zi, z) in cfg.zones.iter().enumerate() {
            let lz = learned.zone(&z.id);
            let mut coupling: Vec<(usize, f64)> = z
                .coupling
                .iter()
                .filter_map(|c| {
                    cfg.zones
                        .iter()
                        .position(|o| o.id == c.zone)
                        .map(|i| (i, c.ua.or_else(|| lz.and_then(|l| l.coupling.get(&c.zone).copied())).unwrap_or(0.0)))
                })
                .collect();
            // Sub-zones exchange heat with their parent (and vice versa).
            if let Some(p) = &z.parent {
                if let Some(pi) = cfg.zones.iter().position(|o| &o.id == p) {
                    if !coupling.iter().any(|c| c.0 == pi) {
                        coupling.push((pi, 0.4));
                    }
                }
            }
            for (ci, child) in cfg.zones.iter().enumerate() {
                if child.parent.as_deref() == Some(z.id.as_str()) && !coupling.iter().any(|c| c.0 == ci) {
                    coupling.push((ci, 0.1));
                }
            }
            zones.push(ZoneP {
                id: z.id.clone(),
                name: z.name.clone(),
                loss: z.loss.or_else(|| lz.and_then(|l| l.loss_if_confident())).unwrap_or_else(|| z.default_loss()),
                door_loss: z.door_loss.or_else(|| lz.and_then(|l| l.door_loss_if_confident())).unwrap_or(2.0),
                w: z.operative_weight,
                coupling,
            });
            for e in &z.emitters {
                let t = e.defaults();
                let le = learned.emitter(&z.id, &e.id);
                let circuit = cfg.emitter_circuit(z, e).and_then(|c| cfg.circuits.iter().position(|x| x.id == c));
                emitters.push(EmitterP {
                    id: e.id.clone(),
                    name: e.name.clone(),
                    zone: zi,
                    kind: e.kind,
                    gain: e.gain.or_else(|| le.and_then(|l| l.gain_if_confident())).unwrap_or(t.gain),
                    tau_up_h: e.tau_up_min.or_else(|| le.and_then(|l| l.tau_up_if_confident())).unwrap_or(t.tau_up_min) / 60.0,
                    tau_down_h: e.tau_down_min.or_else(|| le.and_then(|l| l.tau_down_if_confident())).unwrap_or(t.tau_down_min) / 60.0,
                    surf_rise: t.surf_rise,
                    max_floor: e.max_floor_temp.or(t.max_floor_temp),
                    felt_bonus: e.felt_bonus.unwrap_or(t.felt_bonus),
                    power_kw: e.power_kw.or_else(|| le.and_then(|l| l.power_kw)).unwrap_or_else(|| e.nominal_power()),
                    circuit,
                    direct: t.direct,
                    thermostatic: t.thermostatic,
                });
            }
        }
        let buffer = cfg.buffer.as_ref().and_then(|b| {
            Some(BufferP {
                kwh_per_c: b.kwh_per_c(),
                min_useful: b.min_useful_c,
                max_c: b.max_c,
                source: cfg.sources.iter().position(|s| s.id == b.source)?,
                circuits: cfg.circuits.iter().map(|c| b.draws(c)).collect(),
                loss_per_h: b.loss_per_h.or(learned.buffer_loss).unwrap_or(BUFFER_DEFAULT_LOSS),
            })
        });
        House { zones, emitters, sources, circuits, max_power_kw: cfg.max_power_kw, buffer }
    }

    pub fn initial_state(&self, air: f64) -> HState {
        HState {
            air: vec![air; self.zones.len()],
            x: vec![0.0; self.emitters.len()],
            calling: vec![false; self.emitters.len()],
            circuit_calling: vec![false; self.circuits.len()],
            buffer_t: self.buffer.as_ref().map_or(0.0, |b| b.min_useful + 0.5 * (b.max_c - b.min_useful)),
            buffer_calling: false,
            buffer_src_on: false,
        }
    }

    /// Emitter `i` takes its heat from the buffer.
    pub fn on_buffer(&self, i: usize) -> bool {
        match (&self.buffer, self.emitters[i].circuit) {
            (Some(b), Some(c)) => b.circuits.get(c).copied().unwrap_or(false),
            _ => false,
        }
    }

    pub fn floor_surface(&self, st: &HState, z: usize) -> Option<f64> {
        self.emitters
            .iter()
            .enumerate()
            .filter(|(_, e)| e.zone == z && e.surf_rise > 0.0)
            .map(|(i, e)| st.air[z] + e.surf_rise * st.x[i])
            .fold(None, |a: Option<f64>, v| Some(a.map_or(v, |a| a.max(v))))
    }

    pub fn radiant(&self, st: &HState, z: usize) -> f64 {
        let a = st.air[z];
        self.floor_surface(st, z).map_or(a, |f| a + FLOOR_VIEW * (f - a))
    }

    pub fn operative(&self, st: &HState, z: usize) -> f64 {
        let w = self.zones[z].w;
        let bonus: f64 = self.emitters.iter().enumerate().filter(|(_, e)| e.zone == z).map(|(i, e)| e.felt_bonus * st.x[i]).sum();
        w * st.air[z] + (1.0 - w) * self.radiant(st, z) + bonus
    }

    /// Advance `dt` hours with requested emitter inputs `u` (0..1).
    pub fn advance(&self, st: &mut HState, u_req: &[f64], outdoor: f64, door: &[f64], dt: f64) -> Flow {
        self.advance_with(st, u_req, &Inputs::default(), outdoor, door, dt)
    }

    /// [`House::advance`] with buffer charging, reserved electric power and source priority.
    pub fn advance_with(&self, st: &mut HState, u_req: &[f64], inp: &Inputs, outdoor: f64, door: &[f64], dt: f64) -> Flow {
        let n = self.emitters.len();
        let mut u: Vec<f64> = u_req.iter().map(|v| v.clamp(0.0, 1.0)).collect();
        u.resize(n, 0.0);
        for (i, e) in self.emitters.iter().enumerate() {
            if let Some(m) = e.max_floor {
                if st.air[e.zone] + e.surf_rise * st.x[i] >= m {
                    u[i] = 0.0;
                }
            }
        }
        let busy = |si: usize| inp.source_busy.get(si).copied().unwrap_or(false);
        // Buffer circuits draw stored heat: nothing below the useful minimum, at most what is stored.
        let mut buffer_draw = 0.0;
        if let Some(b) = &self.buffer {
            let demand: f64 = (0..n).filter(|i| self.on_buffer(*i)).map(|i| u[i] * self.emitters[i].power_kw).sum();
            let avail = b.stored_kwh(st.buffer_t) / dt.max(1e-6);
            let scale = if demand > avail { avail / demand } else { 1.0 };
            for i in (0..n).filter(|i| self.on_buffer(*i)) {
                u[i] *= scale;
            }
            buffer_draw = demand * scale;
        }
        let mut remaining = self.max_power_kw.unwrap_or(f64::INFINITY) - inp.reserved_kw.max(0.0);
        // Direct electric first (mats are small and time critical).
        let direct: f64 = self.emitters.iter().enumerate().filter(|(_, e)| e.direct).map(|(i, e)| u[i] * e.power_kw).sum();
        let ds = if direct > remaining { remaining / direct } else { 1.0 };
        for (i, e) in self.emitters.iter().enumerate() {
            if e.direct {
                u[i] *= ds;
            }
        }
        let direct_kw = direct * ds;
        remaining -= direct_kw;
        let mut flow =
            Flow { source_kw: vec![0.0; self.sources.len()], source_stages: vec![0; self.sources.len()], direct_kw, emitter_kw: vec![0.0; n], buffer_kw: 0.0 };
        let fed = |i: usize, si: usize| self.emitters[i].circuit.is_some_and(|c| self.circuits[c].source == si) && !self.on_buffer(i);
        for (si, s) in self.sources.iter().enumerate() {
            if busy(si) {
                // Hot-water priority: the boiler serves only the cylinder.
                for (i, v) in u.iter_mut().enumerate() {
                    if fed(i, si) {
                        *v = 0.0;
                    }
                }
                continue;
            }
            let demand: f64 = (0..n).filter(|i| fed(*i, si)).map(|i| u[i] * self.emitters[i].power_kw).sum();
            let charge_req = match &self.buffer {
                Some(b) if inp.buffer_charge && b.source == si => (s.power_kw).min(((b.max_c - st.buffer_t) * b.kwh_per_c / dt.max(1e-6)).max(0.0)),
                _ => 0.0,
            };
            let demand_all = demand + charge_req;
            if demand_all <= 1e-9 {
                continue;
            }
            let stage_kw = s.power_kw / s.stages as f64;
            let mut cap = s.power_kw;
            if s.electric && remaining.is_finite() {
                cap = cap.min((remaining / s.input_factor).max(0.0));
            }
            let stages_cap = ((cap / stage_kw) + 1e-9).floor() as u32;
            let stages = ((demand_all / stage_kw) - 1e-9).ceil().max(1.0) as u32;
            let stages = stages.min(stages_cap);
            let supply = demand_all.min(stages as f64 * stage_kw);
            // Circuits first, the buffer takes the rest.
            let scale = if demand > 0.0 { (supply / demand).min(1.0) } else { 0.0 };
            for (i, v) in u.iter_mut().enumerate() {
                if fed(i, si) {
                    *v *= scale;
                }
            }
            flow.buffer_kw += (supply - demand * scale).max(0.0);
            flow.source_stages[si] = stages;
            flow.source_kw[si] = supply * s.input_factor;
            if s.electric {
                remaining -= supply * s.input_factor;
            }
        }
        for (i, e) in self.emitters.iter().enumerate() {
            flow.emitter_kw[i] = u[i] * e.power_kw;
        }
        if let Some(b) = &self.buffer {
            let loss = b.loss_per_h * (st.buffer_t - TANK_AMBIENT_C).max(0.0) * b.kwh_per_c;
            st.buffer_t += (flow.buffer_kw - buffer_draw - loss) * dt / b.kwh_per_c.max(1e-6);
        }
        // Emitter charge states (exact first-order step), heat at the midpoint.
        let mut heat = vec![0.0; self.zones.len()];
        for (i, e) in self.emitters.iter().enumerate() {
            let x0 = st.x[i];
            let tau = if u[i] > x0 { e.tau_up_h } else { e.tau_down_h }.max(0.02);
            let x1 = x0 + (u[i] - x0) * (1.0 - (-dt / tau).exp());
            st.x[i] = x1;
            heat[e.zone] += e.gain * 0.5 * (x0 + x1);
        }
        let air0 = st.air.clone();
        for (z, zp) in self.zones.iter().enumerate() {
            let ta = air0[z];
            let d = door.get(z).copied().unwrap_or(0.0);
            let mut dta = heat[z] - zp.loss * (ta - outdoor) - zp.door_loss * d * (ta - outdoor);
            for (n, ua) in &zp.coupling {
                dta += ua * (air0[*n] - ta);
            }
            st.air[z] = ta + dta * dt;
        }
        flow
    }
}
