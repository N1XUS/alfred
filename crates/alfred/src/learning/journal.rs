//! Compact, bounded event journal the learning engine trains on.
//!
//! The recorder's history keeps full JSON points for ~10 days and has no
//! notion of *who* caused a change. Learning needs 30–60 days and must tell
//! manual actions from automation-caused ones, so it keeps its own journal:
//! 16 bytes per event in memory, 13 bytes on disk (hourly chunks in kv).

use base64::Engine as _;
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

/// Journal time origin (2020-01-01T00:00:00Z); `u32` seconds last until 2156.
pub const EPOCH: i64 = 1_577_836_800;
/// Hard cap on journal size (≈ 4.8 MB in memory).
pub const MAX_EVENTS: usize = 300_000;
/// Hard cap on distinct entities / state strings.
const MAX_DICT: usize = 8_192;
/// `Ev::s` for "no categorical state" (numeric sensors).
pub const S_NUM: u16 = u16::MAX;

/// Who caused a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum Cause {
    /// A user through the app, API or assistant (context.user_id, not from an automation).
    Manual = 0,
    /// Changed at the device itself (wall switch, remote, sensor) — no context.
    Physical = 1,
    /// Caused by an automation, script or scene run.
    Automation = 2,
    /// Imported from recorder history; origin inferred (treated as manual unless
    /// an automation ran right before).
    Unknown = 3,
    /// Synthetic events derived by the learning engine (e.g. "house empty").
    System = 4,
}

impl Cause {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Cause::Manual,
            1 => Cause::Physical,
            2 => Cause::Automation,
            4 => Cause::System,
            _ => Cause::Unknown,
        }
    }
    /// Counts as a human action for suggestion mining.
    pub fn is_human(self) -> bool {
        matches!(self, Cause::Manual | Cause::Physical | Cause::Unknown)
    }
}

/// One state change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ev {
    /// Seconds since [`EPOCH`].
    pub t: u32,
    /// Entity index in the journal dictionary.
    pub e: u16,
    /// State code (see [`StateCodes`]) or [`S_NUM`].
    pub s: u16,
    /// Numeric value: the sensor value, or light brightness (0-255); NaN if none.
    pub v: f32,
    pub c: Cause,
}

pub fn to_t(t: DateTime<Utc>) -> u32 {
    (t.timestamp() - EPOCH).clamp(0, u32::MAX as i64) as u32
}

pub fn from_t(t: u32) -> DateTime<Utc> {
    Utc.timestamp_opt(t as i64 + EPOCH, 0).single().unwrap_or_else(Utc::now)
}

/// Fixed state codes; other strings are interned from 64 upwards.
pub const KNOWN_STATES: &[&str] = &[
    "off",
    "on",
    "unavailable",
    "unknown",
    "home",
    "not_home",
    "open",
    "closed",
    "playing",
    "paused",
    "idle",
    "standby",
    "locked",
    "unlocked",
    "heat",
    "cool",
    "auto",
    "armed_away",
    "armed_home",
    "disarmed",
    "triggered",
    "opening",
    "closing",
    "buffering",
    "armed_night",
    "heat_cool",
    "dry",
    "fan_only",
];
pub const ST_OFF: u16 = 0;
pub const ST_ON: u16 = 1;
pub const ST_UNAVAILABLE: u16 = 2;
pub const ST_UNKNOWN: u16 = 3;
pub const ST_HOME: u16 = 4;
pub const ST_NOT_HOME: u16 = 5;
pub const ST_OPEN: u16 = 6;
pub const ST_CLOSED: u16 = 7;
pub const ST_PLAYING: u16 = 8;
const DYN_BASE: u16 = 64;

/// String ↔ u16 dictionary.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Dict {
    names: Vec<String>,
    #[serde(skip)]
    index: HashMap<String, u16>,
}

impl Dict {
    pub fn rebuild(&mut self) {
        self.index = self.names.iter().enumerate().map(|(i, n)| (n.clone(), i as u16)).collect();
    }
    pub fn get(&self, name: &str) -> Option<u16> {
        self.index.get(name).copied()
    }
    pub fn intern(&mut self, name: &str) -> Option<u16> {
        if let Some(i) = self.index.get(name) {
            return Some(*i);
        }
        if self.names.len() >= MAX_DICT {
            return None;
        }
        let i = self.names.len() as u16;
        self.names.push(name.to_owned());
        self.index.insert(name.to_owned(), i);
        Some(i)
    }
    pub fn name(&self, i: u16) -> &str {
        self.names.get(i as usize).map(String::as_str).unwrap_or("")
    }
    pub fn len(&self) -> usize {
        self.names.len()
    }
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
    pub fn bytes(&self) -> usize {
        self.names.iter().map(|n| n.len() + 40).sum()
    }
}

/// Entity + state dictionaries (persisted together).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Dicts {
    pub entities: Dict,
    pub states: Dict,
}

impl Dicts {
    pub fn rebuild(&mut self) {
        self.entities.rebuild();
        self.states.rebuild();
    }
    pub fn state_code(&mut self, s: &str) -> u16 {
        if let Some(i) = KNOWN_STATES.iter().position(|k| *k == s) {
            return i as u16;
        }
        self.states.intern(s).map(|i| i + DYN_BASE).unwrap_or(ST_UNKNOWN)
    }
    pub fn state_name(&self, code: u16) -> &str {
        if code == S_NUM {
            return "";
        }
        if (code as usize) < KNOWN_STATES.len() {
            return KNOWN_STATES[code as usize];
        }
        self.states.name(code.saturating_sub(DYN_BASE))
    }
}

/// The in-memory journal: time-ordered, bounded ring.
#[derive(Debug, Default)]
pub struct Journal {
    pub evs: VecDeque<Ev>,
    /// Number of events ever dropped from the front (absolute sequence of `evs[0]`).
    pub base: u64,
    pub dicts: Dicts,
    pub cap: usize,
    pub dict_dirty: bool,
    /// Hour buckets (t / 3600) touched since the last flush.
    pub dirty_hours: std::collections::BTreeSet<u32>,
}

impl Journal {
    pub fn new(cap: usize) -> Self {
        Self { cap: cap.max(1000), ..Default::default() }
    }

    /// Append (time is clamped to be monotonic).
    /// Append an event. Its time is clamped to stay monotonic (the clock can
    /// step back, e.g. a Pi without an RTC syncing NTP); the stored, adjusted
    /// event is returned so callers use the same `t`.
    pub fn push(&mut self, mut ev: Ev) -> Ev {
        if let Some(last) = self.evs.back() {
            ev.t = ev.t.max(last.t);
        }
        if self.evs.len() >= self.cap {
            self.evs.pop_front();
            self.base += 1;
        }
        self.dirty_hours.insert(ev.t / 3600);
        self.evs.push_back(ev);
        ev
    }

    pub fn end_seq(&self) -> u64 {
        self.base + self.evs.len() as u64
    }

    /// Copy up to `n` events starting at absolute sequence `seq` (skips dropped ones).
    pub fn copy_from(&self, seq: u64, n: usize, out: &mut Vec<Ev>) -> u64 {
        out.clear();
        let start = seq.max(self.base);
        let i = (start - self.base) as usize;
        out.extend(self.evs.iter().skip(i).take(n).copied());
        start + out.len() as u64
    }

    /// Drop events older than `t`.
    pub fn prune_before(&mut self, t: u32) {
        while self.evs.front().is_some_and(|e| e.t < t) {
            self.evs.pop_front();
            self.base += 1;
        }
    }

    /// Events of one hour bucket.
    pub fn hour_events(&self, hour: u32) -> Vec<Ev> {
        let (lo, hi) = (hour * 3600, (hour + 1) * 3600);
        let start = self.evs.partition_point(|e| e.t < lo);
        self.evs.range(start..).take_while(|e| e.t < hi).copied().collect()
    }

    pub fn memory_bytes(&self) -> usize {
        self.evs.capacity() * std::mem::size_of::<Ev>() + self.dicts.entities.bytes() + self.dicts.states.bytes()
    }
}

/// Pack events into a base64 string (13 bytes each).
pub fn encode(evs: &[Ev]) -> String {
    let mut b = Vec::with_capacity(evs.len() * 13);
    for e in evs {
        b.extend_from_slice(&e.t.to_le_bytes());
        b.extend_from_slice(&e.e.to_le_bytes());
        b.extend_from_slice(&e.s.to_le_bytes());
        b.extend_from_slice(&e.v.to_le_bytes());
        b.push(e.c as u8);
    }
    base64::engine::general_purpose::STANDARD_NO_PAD.encode(b)
}

pub fn decode(s: &str) -> Vec<Ev> {
    let Ok(b) = base64::engine::general_purpose::STANDARD_NO_PAD.decode(s.trim_end_matches('=')) else { return vec![] };
    b.chunks_exact(13)
        .map(|c| Ev {
            t: u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
            e: u16::from_le_bytes([c[4], c[5]]),
            s: u16::from_le_bytes([c[6], c[7]]),
            v: f32::from_le_bytes([c[8], c[9], c[10], c[11]]),
            c: Cause::from_u8(c[12]),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_returns_monotonic_event() {
        let mut j = Journal::new(10);
        let a = j.push(Ev { t: 1000, e: 0, s: 0, v: 0.0, c: Cause::Physical });
        assert_eq!(a.t, 1000);
        // clock stepped back (no RTC, NTP sync): the stored copy is clamped
        let b = j.push(Ev { t: 400, e: 1, s: 0, v: 0.0, c: Cause::Physical });
        assert_eq!(b.t, 1000);
        assert_eq!(j.evs.back().map(|e| e.t), Some(1000));
    }

    #[test]
    fn roundtrip_and_ring() {
        let evs = vec![Ev { t: 5, e: 1, s: ST_ON, v: f32::NAN, c: Cause::Physical }, Ev { t: 9, e: 2, s: S_NUM, v: 21.5, c: Cause::Automation }];
        let d = decode(&encode(&evs));
        assert_eq!(d.len(), 2);
        assert_eq!(d[1].v, 21.5);
        assert_eq!(d[1].c, Cause::Automation);
        assert!(d[0].v.is_nan());
        let mut j = Journal::new(1000);
        for i in 0..1500u32 {
            j.push(Ev { t: i, e: 0, s: 0, v: 0.0, c: Cause::Physical });
        }
        assert_eq!(j.evs.len(), 1000);
        assert_eq!(j.base, 500);
        let mut out = vec![];
        let next = j.copy_from(0, 10, &mut out);
        assert_eq!(out[0].t, 500);
        assert_eq!(next, 510);
        let mut ds = Dicts::default();
        assert_eq!(ds.state_code("on"), ST_ON);
        let c = ds.state_code("weird");
        assert_eq!(ds.state_name(c), "weird");
    }
}
