//! Tuya Wi-Fi IR blasters (category `wnykq`).
//!
//! DP layouts follow tinytuya's `Contrib/IRRemoteControlDevice.py`:
//!
//! * Legacy ("control_type 1"): dp 201 (`ir_send`) takes a JSON string —
//!   send `{"control":"send_ir","head":"","key1":"1"+<base64>,"type":0}`,
//!   learn `{"control":"study"}` / `{"control":"study_exit"}`; the learned code
//!   is reported on dp 202 (`ir_study_code`).
//! * New ("control_type 2"): dp 1 mode enum (`send_ir`/`study`/`study_exit`/
//!   `study_key`), learned code on dp 2, raw base64 sent as
//!   `{"1":"study_key","7":<base64>,"13":0}` (dp 7 `key_study`, dp 13 code type).
//!
//! Codes are Tuya base64: little-endian u16 pulse/space durations in µs
//! (optionally prefixed by `1` — stripped when `len % 4 == 1`).

use super::mapping::{Dps, IrLayout};
use anyhow::{anyhow, bail, Result};
use base64::Engine;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const DP_LEGACY_SEND: &str = "201";
pub const DP_LEGACY_LEARNED: &str = "202";
pub const DP_MODE: &str = "1";
pub const DP_LEARNED_REPORT: &str = "2";
pub const DP_KEY_STUDY: &str = "7";
pub const DP_CODE_TYPE: &str = "13";

/// Layout from a DP_QUERY result (tinytuya: dp 201 present → legacy, dp 1 → new).
pub fn detect_layout(dps: &Dps) -> Option<IrLayout> {
    if dps.contains_key(DP_LEGACY_SEND) || dps.contains_key(DP_LEGACY_LEARNED) {
        Some(IrLayout::Legacy)
    } else if dps.contains_key(DP_MODE) {
        Some(IrLayout::New)
    } else {
        None
    }
}

fn legacy(control: &str) -> Dps {
    let mut m = Dps::new();
    m.insert(DP_LEGACY_SEND.into(), json!(format!(r#"{{"control":"{control}"}}"#)));
    m
}

fn mode(v: &str) -> Dps {
    let mut m = Dps::new();
    m.insert(DP_MODE.into(), json!(v));
    m
}

pub fn study_start(layout: IrLayout) -> Dps {
    match layout {
        IrLayout::New => mode("study"),
        _ => legacy("study"),
    }
}

pub fn study_exit(layout: IrLayout) -> Dps {
    match layout {
        IrLayout::New => mode("study_exit"),
        _ => legacy("study_exit"),
    }
}

/// DPs that transmit a Tuya base64 code.
pub fn send_code(layout: IrLayout, code: &str) -> Dps {
    let code = normalize_b64(code);
    let mut m = Dps::new();
    match layout {
        IrLayout::New => {
            m.insert(DP_MODE.into(), json!("study_key"));
            m.insert(DP_KEY_STUDY.into(), json!(code));
            m.insert(DP_CODE_TYPE.into(), json!(0));
        }
        _ => {
            let cmd = json!({"control": "send_ir", "head": "", "key1": format!("1{code}"), "type": 0});
            m.insert(DP_LEGACY_SEND.into(), json!(cmd.to_string()));
        }
    }
    m
}

/// A learned code reported by the device, if this DP update carries one.
pub fn learned_code(dps: &Dps) -> Option<String> {
    [DP_LEGACY_LEARNED, DP_LEARNED_REPORT].iter().find_map(|d| dps.get(*d)?.as_str().filter(|s| s.len() > 4).map(normalize_b64))
}

/// Strip the optional leading `1` (tinytuya `base64_to_pulses`).
pub fn normalize_b64(code: &str) -> String {
    let c = code.trim();
    if c.len() % 4 == 1 && c.starts_with('1') {
        c[1..].to_owned()
    } else {
        c.to_owned()
    }
}

pub fn b64_to_pulses(code: &str) -> Result<Vec<u16>> {
    let raw = base64::engine::general_purpose::STANDARD.decode(normalize_b64(code)).map_err(|e| anyhow!("invalid base64 IR code: {e}"))?;
    if raw.len() % 2 != 0 {
        bail!("IR code has an odd number of bytes");
    }
    Ok(raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect())
}

pub fn pulses_to_b64(pulses: &[u32]) -> String {
    let mut raw = Vec::with_capacity(pulses.len() * 2);
    for p in pulses {
        raw.extend_from_slice(&((*p).min(65535) as u16).to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(raw)
}

/// Pronto hex (raw, type 0000) → pulse durations in µs, like tinytuya's
/// `pronto_to_pulses` (timebase must be 90–139, i.e. ~30–46 kHz).
pub fn pronto_to_pulses(pronto: &str) -> Result<Vec<u32>> {
    let words: Vec<u32> =
        pronto.split_whitespace().map(|w| u32::from_str_radix(w, 16)).collect::<Result<_, _>>().map_err(|_| anyhow!("pronto code must be hex words"))?;
    if words.len() < 4 {
        bail!("pronto code too short");
    }
    if words[0] != 0 {
        bail!("only raw pronto codes (0000 ...) are supported");
    }
    if !(90..=139).contains(&words[1]) {
        bail!("unsupported pronto carrier frequency");
    }
    let tb = words[1] as f64 * 0.241246;
    let n = (words[2] as usize + words[3] as usize) * 2;
    if words.len() < 4 + n {
        bail!("pronto code shorter than its burst pair counts");
    }
    Ok(words[4..4 + n].iter().map(|v| (*v as f64 * tb).round() as u32).collect())
}

/// Resolve a `command` value to a Tuya base64 code. Accepts `b64:<code>`,
/// `pronto:<hex>` (or bare `0000 ...`), `raw:<µs,µs,...>`; anything else is
/// looked up in `learned` (codes of the selected `device`).
pub fn resolve_code(cmd: &str, learned: Option<&BTreeMap<String, String>>) -> Result<String> {
    let c = cmd.trim();
    if let Some(b) = c.strip_prefix("b64:") {
        b64_to_pulses(b)?;
        return Ok(normalize_b64(b));
    }
    if let Some(p) = c.strip_prefix("pronto:").or_else(|| c.starts_with("0000 ").then_some(c)) {
        return Ok(pulses_to_b64(&pronto_to_pulses(p)?));
    }
    if let Some(r) = c.strip_prefix("raw:") {
        let pulses: Vec<u32> = r
            .split(|ch: char| ch == ',' || ch.is_whitespace())
            .filter(|x| !x.is_empty())
            .map(|x| x.parse::<i64>().map(|v| v.unsigned_abs() as u32))
            .collect::<Result<_, _>>()
            .map_err(|_| anyhow!("raw: expects comma-separated microseconds"))?;
        if pulses.is_empty() {
            bail!("raw: code is empty");
        }
        return Ok(pulses_to_b64(&pulses));
    }
    learned.and_then(|m| m.get(c)).cloned().ok_or_else(|| anyhow!("unknown IR command '{c}' (learn it first or pass b64:/pronto:/raw:)"))
}

/// `command` field: string or list of strings.
pub fn commands(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect(),
        _ => vec![],
    }
}

/// Learned codes of one blaster: device name → command name → base64 code.
pub type CodeBook = BTreeMap<String, BTreeMap<String, String>>;

pub fn storage_key(dev_id: &str) -> String {
    format!("tuya/ir_codes/{dev_id}")
}
