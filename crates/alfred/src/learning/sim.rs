//! Household simulator for tests: 60 days of a two-person household with
//! workday / weekend routines, motion / door / light / TV / humidity / power
//! events, a week away, an automation-driven porch light, noise, and ground
//! truth (where the household is, asleep or not).

use super::journal::*;
use super::topology::Topology;
use chrono::{Datelike, NaiveDate, TimeZone, Utc};
use std::collections::HashMap;

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) | 1)
    }
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn f(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
    /// Roughly normal (sum of 4 uniforms), mean 0, sd ≈ `sd`.
    pub fn normal(&mut self, sd: f32) -> f32 {
        ((0..4).map(|_| self.f()).sum::<f32>() - 2.0) * sd * 1.73
    }
    pub fn p(&mut self, p: f32) -> bool {
        self.f() < p
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Loc {
    Away,
    In(&'static str),
    Asleep,
}

#[derive(Debug, Clone)]
pub struct SimEv {
    pub t: u32,
    pub entity: &'static str,
    pub state: String,
    pub v: f32,
    pub c: Cause,
}

pub struct Sim {
    pub evs: Vec<SimEv>,
    /// Location timeline: (start, location), sorted.
    pub segs: Vec<(u32, Loc)>,
    /// Wake-up moments (for "waking" ground truth).
    pub wakes: Vec<u32>,
    pub start: u32,
    pub days: u32,
    rng: Rng,
    lights: HashMap<&'static str, bool>,
    cloud: f32,
    day_start: u32,
    fan_on: bool,
    shower: Option<u32>,
}

/// (entity, name, area, device_class, unit)
/// (entity_id, name, area, device_class, unit)
pub type EntRow = (&'static str, &'static str, Option<&'static str>, Option<&'static str>, Option<&'static str>);
pub const ENTITIES: &[EntRow] = &[
    ("binary_sensor.hallway_motion", "Hallway Motion", Some("hallway"), Some("motion"), None),
    ("binary_sensor.kitchen_motion", "Kitchen Motion", Some("kitchen"), Some("motion"), None),
    ("binary_sensor.living_motion", "Living Room Motion", Some("living_room"), Some("motion"), None),
    ("binary_sensor.bedroom_motion", "Bedroom Motion", Some("bedroom"), Some("motion"), None),
    ("binary_sensor.bathroom_motion", "Bathroom Motion", Some("bathroom"), Some("motion"), None),
    ("binary_sensor.front_door", "Front Door", Some("hallway"), Some("door"), None),
    ("light.hall_light", "Hall Light", Some("hallway"), None, None),
    ("light.kitchen_light", "Kitchen Light", Some("kitchen"), None, None),
    ("light.living_light", "Living Room Light", Some("living_room"), None, None),
    ("light.bedroom_light", "Bedroom Light", Some("bedroom"), None, None),
    ("light.porch_light", "Porch Light", Some("porch"), None, None),
    ("media_player.tv", "TV", Some("living_room"), None, None),
    ("sensor.living_lux", "Living Room Illuminance", Some("living_room"), Some("illuminance"), Some("lx")),
    ("sensor.bathroom_humidity", "Bathroom Humidity", Some("bathroom"), Some("humidity"), Some("%")),
    ("fan.bathroom_fan", "Bathroom Fan", Some("bathroom"), None, None),
    ("person.alice", "Alice", None, None, None),
    ("person.bob", "Bob", None, None, None),
    ("sensor.fridge_power", "Fridge Power", Some("kitchen"), Some("power"), Some("W")),
    ("sensor.kitchen_temperature", "Kitchen Temperature", Some("kitchen"), Some("temperature"), Some("°C")),
    ("sensor.front_door_battery", "Front Door Battery", Some("hallway"), Some("battery"), Some("%")),
    ("sensor.tv_plug_power", "TV Plug Power", Some("living_room"), Some("power"), Some("W")),
    ("switch.tv_plug", "TV Plug", Some("living_room"), None, None),
    ("binary_sensor.garage_motion", "Garage Motion", Some("garage"), Some("motion"), None),
];

pub const AREAS: [&str; 5] = ["hallway", "kitchen", "living_room", "bedroom", "bathroom"];
pub const VACATION: std::ops::Range<u32> = 30..37;

fn motion_of(area: &str) -> &'static str {
    match area {
        "hallway" => "binary_sensor.hallway_motion",
        "kitchen" => "binary_sensor.kitchen_motion",
        "living_room" => "binary_sensor.living_motion",
        "bedroom" => "binary_sensor.bedroom_motion",
        _ => "binary_sensor.bathroom_motion",
    }
}

fn light_of(area: &str) -> Option<&'static str> {
    match area {
        "hallway" => Some("light.hall_light"),
        "kitchen" => Some("light.kitchen_light"),
        "living_room" => Some("light.living_light"),
        "bedroom" => Some("light.bedroom_light"),
        _ => None,
    }
}

impl Sim {
    pub fn topology() -> Topology {
        let mut t = Topology::default();
        for (id, name, area, dc, unit) in ENTITIES {
            t.add(id, name, *area, *dc, *unit);
        }
        for a in AREAS {
            t.areas.insert(a.into(), a.replace('_', " ").split(' ').map(|w| w[..1].to_uppercase() + &w[1..]).collect::<Vec<_>>().join(" "));
        }
        for p in ["sensor.tv_plug_power", "switch.tv_plug"] {
            if let Some(e) = t.ents.get_mut(p) {
                e.device = Some("dev_tv_plug".into());
            }
        }
        t
    }

    /// Outdoor-ish light level (lx) for the living room sensor.
    pub fn lux(&self, t: u32) -> f32 {
        let h = (t - self.day_start) as f32 / 3600.0;
        let base = if (7.5..18.0).contains(&h) { 400.0 * (std::f32::consts::PI * (h - 7.5) / 10.5).sin() } else { 0.0 };
        (base * self.cloud).max(0.0)
    }

    fn ev(&mut self, t: u32, entity: &'static str, state: &str, v: f32, c: Cause) {
        self.evs.push(SimEv { t, entity, state: state.into(), v, c });
    }

    fn set_light(&mut self, t: u32, l: &'static str, on: bool, c: Cause) {
        if self.lights.get(l).copied().unwrap_or(false) != on {
            self.lights.insert(l, on);
            self.ev(t, l, if on { "on" } else { "off" }, if on { 255.0 } else { f32::NAN }, c);
        }
    }

    fn dark(&self, t: u32) -> bool {
        self.lux(t) < 40.0
    }

    fn motion(&mut self, t: u32, area: &'static str) {
        let m = motion_of(area);
        self.ev(t, m, "on", f32::NAN, Cause::Physical);
        self.ev(t + 30, m, "off", f32::NAN, Cause::Physical);
        // Lights: a person in a dark room switches the light on (95%).
        if let Some(l) = light_of(area) {
            if self.dark(t) && !self.lights.get(l).copied().unwrap_or(false) && self.rng.p(0.95) {
                let d = self.rng.range(8.0, 40.0) as u32;
                self.set_light(t + d, l, true, Cause::Physical);
            }
        }
    }

    /// Be in `area` from `t0` to `t1` with motion every `lo..hi` seconds.
    fn stay(&mut self, t0: u32, t1: u32, area: &'static str, lo: f32, hi: f32) {
        self.segs.push((t0, Loc::In(area)));
        let mut t = t0 + self.rng.range(2.0, 15.0) as u32;
        while t < t1 {
            self.motion(t, area);
            t += self.rng.range(lo, hi) as u32;
        }
        // Leaving: lights off (85%; otherwise left on).
        if let Some(l) = light_of(area) {
            if self.lights.get(l).copied().unwrap_or(false) && self.rng.p(0.85) {
                self.set_light(t1.saturating_sub(5), l, false, Cause::Physical);
            }
        }
    }

    fn door(&mut self, t: u32) {
        self.ev(t, "binary_sensor.front_door", "on", f32::NAN, Cause::Physical);
        self.ev(t + 20, "binary_sensor.front_door", "off", f32::NAN, Cause::Physical);
        // An automation (not the user) switches the porch light on after the door opens in the dark.
        if self.dark(t) {
            self.set_light(t + 60, "light.porch_light", true, Cause::Automation);
            self.set_light(t + 360, "light.porch_light", false, Cause::Automation);
        }
    }

    fn persons(&mut self, t: u32, home: bool) {
        let s = if home { "home" } else { "not_home" };
        self.ev(t, "person.alice", s, f32::NAN, Cause::Physical);
        self.ev(t + 5, "person.bob", s, f32::NAN, Cause::Physical);
    }

    fn leave(&mut self, t: u32) {
        self.stay(t.saturating_sub(300), t, "hallway", 40.0, 90.0);
        self.door(t);
        // Lights left on sometimes stay on while away.
        for l in ["light.hall_light", "light.kitchen_light", "light.living_light", "light.bedroom_light"] {
            if self.lights.get(l).copied().unwrap_or(false) && l == "light.hall_light" {
                self.set_light(t + 2, l, false, Cause::Physical);
            }
        }
        self.persons(t + 60, false);
        self.segs.push((t + 30, Loc::Away));
    }

    fn arrive(&mut self, t: u32) {
        self.persons(t.saturating_sub(90), true);
        self.door(t);
        self.segs.push((t, Loc::In("hallway")));
        // Hall light right after the door when dark (user habit).
        if self.dark(t) && self.rng.p(0.9) {
            let d = self.rng.range(15.0, 50.0) as u32;
            self.set_light(t + d, "light.hall_light", true, Cause::Physical);
        }
        let t1 = t + 240;
        self.stay(t + 5, t1, "hallway", 40.0, 80.0);
        // Turn off anything left on while away.
        for l in ["light.kitchen_light", "light.living_light", "light.bedroom_light"] {
            self.set_light(t + 120, l, false, Cause::Physical);
        }
    }

    fn shower(&mut self, t: u32) {
        self.shower = Some(t);
    }

    fn sleep(&mut self, t: u32) {
        self.segs.push((t, Loc::Asleep));
        // Night toilet trip (30%).
        if self.rng.p(0.3) {
            let tt = self.day_start + 86_400 + (self.rng.range(2.0, 4.5) * 3600.0) as u32;
            if tt > t + 3600 {
                self.segs.push((tt, Loc::In("bathroom")));
                self.ev(tt, "binary_sensor.bedroom_motion", "on", f32::NAN, Cause::Physical);
                self.ev(tt + 30, "binary_sensor.bedroom_motion", "off", f32::NAN, Cause::Physical);
                self.ev(tt + 60, "binary_sensor.bathroom_motion", "on", f32::NAN, Cause::Physical);
                self.ev(tt + 90, "binary_sensor.bathroom_motion", "off", f32::NAN, Cause::Physical);
                self.ev(tt + 240, "binary_sensor.bedroom_motion", "on", f32::NAN, Cause::Physical);
                self.ev(tt + 270, "binary_sensor.bedroom_motion", "off", f32::NAN, Cause::Physical);
                self.segs.push((tt + 300, Loc::Asleep));
            }
        }
    }

    fn evening(&mut self, from: u32, bed: u32) {
        let t_living = from + self.rng.range(0.0, 600.0) as u32;
        self.stay(from, t_living, "kitchen", 60.0, 200.0);
        // Living room with TV; light dims shortly after the TV starts (85%).
        let tv_on = t_living + self.rng.range(60.0, 240.0) as u32;
        let tv_off = bed - 15 * 60;
        self.segs.push((t_living, Loc::In("living_room")));
        let mut t = t_living + 5;
        let mut tv = false;
        while t < tv_off {
            if !tv && t >= tv_on {
                tv = true;
                self.ev(tv_on, "media_player.tv", "playing", f32::NAN, Cause::Physical);
                self.ev(tv_on + 1, "sensor.tv_plug_power", "", 95.0, Cause::Physical);
                if self.lights.get("light.living_light").copied().unwrap_or(false) && self.rng.p(0.85) {
                    let d = self.rng.range(20.0, 70.0) as u32;
                    self.ev(tv_on + d, "light.living_light", "on", 80.0, Cause::Physical);
                }
            }
            self.motion(t, "living_room");
            t += self.rng.range(120.0, 420.0) as u32;
        }
        self.ev(tv_off, "media_player.tv", "off", f32::NAN, Cause::Physical);
        let standby = 15.0 + self.rng.range(-1.0, 1.0);
        self.ev(tv_off + 1, "sensor.tv_plug_power", "", standby, Cause::Physical);
        self.set_light(tv_off + 30, "light.living_light", false, Cause::Physical);
        self.stay(tv_off + 40, tv_off + 120, "hallway", 30.0, 60.0);
        self.stay(tv_off + 120, bed - 240, "bathroom", 60.0, 150.0);
        self.stay(bed - 240, bed, "bedroom", 60.0, 120.0);
        self.set_light(bed, "light.bedroom_light", false, Cause::Physical);
        self.sleep(bed);
    }

    pub fn generate(seed: u64, days: u32) -> Sim {
        // Day 0 is a Monday.
        let mut d0 = NaiveDate::from_ymd_opt(2026, 9, 7).unwrap_or_default();
        while d0.weekday().num_days_from_monday() != 0 {
            d0 = d0.succ_opt().unwrap_or(d0);
        }
        let start = to_t(Utc.from_utc_datetime(&d0.and_hms_opt(0, 0, 0).unwrap_or_default()));
        let mut s = Sim {
            evs: vec![],
            segs: vec![],
            wakes: vec![],
            start,
            days,
            rng: Rng::new(seed),
            lights: HashMap::new(),
            cloud: 1.0,
            day_start: start,
            fan_on: false,
            shower: None,
        };
        s.persons(start, true);
        s.segs.push((start, Loc::Asleep));
        let mut away = false;
        for d in 0..days {
            let ds = start + d * 86_400;
            s.day_start = ds;
            s.cloud = s.rng.range(0.25, 1.0);
            let weekday = d % 7;
            let min = |m: f32| ds + (m * 60.0) as u32;
            if VACATION.contains(&d) {
                if !away {
                    // Leaves for vacation on the morning of day 30 (a weekday routine start).
                    let wake = min(6.0 * 60.0 + 45.0 + s.rng.normal(10.0));
                    s.wakes.push(wake);
                    s.stay(wake, wake + 1800, "bedroom", 60.0, 120.0);
                    s.leave(wake + 3600);
                    away = true;
                }
                if d == 33 {
                    // A burglar-ish motion burst while away.
                    let t = min(14.0 * 60.0);
                    for k in 0..4 {
                        s.ev(t + k * 60, "binary_sensor.hallway_motion", "on", f32::NAN, Cause::Physical);
                        s.ev(t + k * 60 + 30, "binary_sensor.hallway_motion", "off", f32::NAN, Cause::Physical);
                    }
                }
                s.background(ds);
                continue;
            }
            if away {
                // Back from vacation in the evening of day 37.
                let ret = min(18.0 * 60.0 + 30.0 + s.rng.normal(15.0));
                s.arrive(ret);
                let bed = min(23.0 * 60.0 + s.rng.normal(15.0));
                s.evening(ret + 240, bed);
                away = false;
                s.background(ds);
                continue;
            }
            if weekday < 5 {
                let wake = min(6.0 * 60.0 + 45.0 + s.rng.normal(10.0));
                s.wakes.push(wake);
                s.stay(wake, wake + 600, "bedroom", 40.0, 100.0);
                s.set_light(wake + 590, "light.bedroom_light", false, Cause::Physical);
                s.shower(wake + 600 + 180);
                s.stay(wake + 600, wake + 1800, "bathroom", 60.0, 150.0);
                let leave = min(8.0 * 60.0 + 10.0 + s.rng.normal(10.0));
                s.stay(wake + 1800, leave - 300, "kitchen", 60.0, 180.0);
                // Kitchen light sometimes forgotten.
                if s.lights.get("light.kitchen_light").copied().unwrap_or(false) || s.rng.p(0.2) {
                    s.set_light(leave - 310, "light.kitchen_light", true, Cause::Physical);
                }
                s.leave(leave);
                let ret = min(18.0 * 60.0 + 30.0 + s.rng.normal(15.0));
                s.arrive(ret);
                let bed = min(23.0 * 60.0 + s.rng.normal(15.0));
                s.evening(ret + 240, bed);
            } else {
                let wake = min(8.0 * 60.0 + 30.0 + s.rng.normal(20.0));
                s.wakes.push(wake);
                s.stay(wake, wake + 900, "bedroom", 40.0, 100.0);
                s.shower(wake + 900 + 120);
                s.stay(wake + 900, wake + 2100, "bathroom", 60.0, 150.0);
                let mut t = wake + 2100;
                s.stay(t, t + 2700, "kitchen", 60.0, 180.0);
                t += 2700;
                let out = weekday == 5 && s.rng.p(0.6);
                let end = min(18.0 * 60.0);
                while t < end {
                    if out && t >= min(11.0 * 60.0) && t < min(14.0 * 60.0) {
                        s.leave(t);
                        t = min(14.0 * 60.0 + 30.0 + s.rng.normal(20.0));
                        s.arrive(t);
                        t += 240;
                        continue;
                    }
                    let area = ["living_room", "kitchen", "living_room", "bedroom", "living_room"][(s.rng.next() % 5) as usize];
                    let dur = s.rng.range(15.0, 70.0) as u32 * 60;
                    s.stay(t, (t + dur).min(end), area, 90.0, 300.0);
                    t += dur;
                }
                let bed = min(23.0 * 60.0 + 45.0 + s.rng.normal(20.0));
                s.evening(end, bed);
            }
            if d == 57 {
                // Someone moving around the living room and kitchen at 02:30 while the household sleeps.
                let t = min(2.0 * 60.0 + 30.0);
                for k in 0..6u32 {
                    let m = if k % 2 == 0 { "binary_sensor.living_motion" } else { "binary_sensor.kitchen_motion" };
                    s.ev(t + k * 70, m, "on", f32::NAN, Cause::Physical);
                    s.ev(t + k * 70 + 30, m, "off", f32::NAN, Cause::Physical);
                }
            }
            s.background(ds);
            // Noise: one isolated false motion per day somewhere.
            let tn = ds + s.rng.range(0.0, 86_000.0) as u32;
            let area = AREAS[(s.rng.next() % 5) as usize];
            let m = motion_of(area);
            s.ev(tn, m, "on", f32::NAN, Cause::Physical);
            s.ev(tn + 30, m, "off", f32::NAN, Cause::Physical);
        }
        s.evs.sort_by_key(|e| e.t);
        s.segs.sort_by_key(|x| x.0);
        s.dedupe();
        s
    }

    /// Per-day sensor streams: lux, humidity (+ manual fan), fridge, temperature, battery, TV standby.
    fn background(&mut self, ds: u32) {
        let d = (ds - self.start) / 86_400;
        // Lux every 5 min.
        for k in 0..288 {
            let t = ds + k * 300;
            let v = (self.lux(t) + self.rng.normal(3.0)).max(0.0).round();
            self.ev(t, "sensor.living_lux", "", v, Cause::Physical);
        }
        // Bathroom humidity every 5 min; the user turns the fan on when it gets humid.
        let mut h = 50.0f32;
        let mut fan_since = 0;
        for k in 0..288 {
            let t = ds + k * 300;
            let showering = self.shower.is_some_and(|s| t >= s && t < s + 900) && !VACATION.contains(&d);
            if showering {
                h = (h + 9.0).min(85.0);
            } else {
                h = 50.0 + (h - 50.0) * if self.fan_on { 0.55 } else { 0.8 };
            }
            let v = h + self.rng.normal(1.5);
            self.ev(t, "sensor.bathroom_humidity", "", v, Cause::Physical);
            if !self.fan_on && v >= 65.0 && self.rng.p(0.9) {
                self.fan_on = true;
                fan_since = t;
                self.ev(t + 40, "fan.bathroom_fan", "on", f32::NAN, Cause::Physical);
            } else if self.fan_on && t - fan_since >= 1200 && v < 60.0 {
                self.fan_on = false;
                self.ev(t + 20, "fan.bathroom_fan", "off", f32::NAN, Cause::Physical);
            }
        }
        self.shower = None;
        // Fridge: 20 min on / 40 min off; the last day runs 40 on / 20 off (door seal failing).
        let last_day = d + 1 == self.days;
        let (on, off) = if last_day { (2400, 1200) } else { (1200, 2400) };
        let mut t = ds + (d * 7 % 60) * 60;
        while t < ds + 86_400 {
            let (a, b) = (85.0 + self.rng.normal(1.0), 84.0 + self.rng.normal(1.0));
            self.ev(t, "sensor.fridge_power", "", a, Cause::Physical);
            self.ev(t + on / 2, "sensor.fridge_power", "", b, Cause::Physical);
            self.ev(t + on, "sensor.fridge_power", "", 2.0, Cause::Physical);
            self.ev(t + on + off / 2, "sensor.fridge_power", "", 2.5, Cause::Physical);
            t += on + off;
        }
        // Kitchen temperature every 10 min — stuck (no reports) for the last 2 days.
        if d + 2 < self.days {
            for k in 0..144 {
                let t = ds + k * 600;
                let v = 20.0 + 1.5 * ((k as f32) / 144.0 * std::f32::consts::TAU).sin() + self.rng.normal(0.3);
                self.ev(t, "sensor.kitchen_temperature", "", (v * 10.0).round() / 10.0, Cause::Physical);
            }
        }
        // Door battery: 0.15 %/day, 2 %/day over the last week.
        let level = 95.0 - 0.15 * d.min(self.days - 7) as f32 - 2.0 * (d as i32 - (self.days as i32 - 7)).max(0) as f32;
        self.ev(ds + 43_200, "sensor.front_door_battery", "", (level * 10.0).round() / 10.0, Cause::Physical);
        // Garage motion: a few short events a day; stuck "on" from day 58 08:00.
        if d + 2 == self.days {
            self.ev(ds + 8 * 3600, "binary_sensor.garage_motion", "on", f32::NAN, Cause::Physical);
        } else if d + 2 < self.days {
            for h in [8.1f32, 12.0 + self.rng.range(0.0, 4.0), 18.4] {
                let t = ds + (h * 3600.0) as u32;
                self.ev(t, "binary_sensor.garage_motion", "on", f32::NAN, Cause::Physical);
                self.ev(t + 45, "binary_sensor.garage_motion", "off", f32::NAN, Cause::Physical);
            }
        }
        // TV plug standby reading at night.
        let standby = 15.0 + self.rng.range(-1.0, 1.0);
        self.ev(ds + 3 * 3600, "sensor.tv_plug_power", "", standby, Cause::Physical);
    }

    fn dedupe(&mut self) {
        // Lights: drop repeated identical states (as the state machine would).
        let mut last: HashMap<&str, (String, f32)> = HashMap::new();
        self.evs.retain(|e| {
            if e.state.is_empty() {
                return true;
            }
            let k = (e.state.clone(), e.v);
            let same = last.get(e.entity).is_some_and(|p| p.0 == k.0 && (p.1 == k.1 || (p.1.is_nan() && k.1.is_nan())));
            last.insert(e.entity, k);
            !same
        });
    }

    /// Truth at time t.
    pub fn loc(&self, t: u32) -> Loc {
        let i = self.segs.partition_point(|s| s.0 <= t);
        if i == 0 {
            Loc::Asleep
        } else {
            self.segs[i - 1].1
        }
    }

    /// Ground-truth house state at t (same definitions the engine documents).
    pub fn house(&self, t: u32) -> &'static str {
        let m = (t - self.start) % 86_400 / 60;
        match self.loc(t) {
            Loc::Away => "away",
            Loc::Asleep => "sleeping",
            Loc::In("bathroom") if (60..330).contains(&m) => "sleeping",
            _ => {
                let i = self.wakes.partition_point(|w| *w <= t);
                if i > 0 && t - self.wakes[i - 1] < 45 * 60 {
                    "waking"
                } else if !(180..18 * 60).contains(&m) {
                    "evening"
                } else {
                    "home"
                }
            }
        }
    }

    /// Feed into a journal (applying the same numeric rate limit as the hub).
    pub fn journal(&self, topo: &Topology) -> Journal {
        let mut j = Journal::new(MAX_EVENTS);
        let mut last: HashMap<&str, (u32, u16, f32)> = HashMap::new();
        for e in &self.evs {
            let role = topo.info(e.entity).map(|i| i.role).unwrap_or(super::topology::Role::Other);
            if role.is_numeric() && !super::keep_numeric(last.get(e.entity), e.t, e.v, role) {
                continue;
            }
            let Some(id) = j.dicts.entities.intern(e.entity) else { continue };
            let s = if e.state.is_empty() { S_NUM } else { j.dicts.state_code(&e.state) };
            last.insert(e.entity, (e.t, s, e.v));
            j.push(Ev { t: e.t, e: id, s, v: e.v, c: e.c });
        }
        j
    }
}
