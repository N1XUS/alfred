//! Advertisement model + AD structure parsing (Core Spec Vol 3, Part C, 11).

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// Bluetooth base UUID suffix (`0000xxxx-0000-1000-8000-00805f9b34fb`).
const BASE_SUFFIX: &str = "-0000-1000-8000-00805f9b34fb";

/// 16-bit UUID → full 128-bit lowercase string.
pub fn uuid16(u: u16) -> String {
    format!("0000{u:04x}{BASE_SUFFIX}")
}

/// Normalise a UUID given as 4 / 8 / 32 / 36 hex chars (any case).
pub fn normalize_uuid(s: &str) -> String {
    let s = s.trim().to_ascii_lowercase();
    let s = s.strip_prefix("0x").unwrap_or(&s).to_owned();
    // Sent by any device in range: only slice what is known to be ASCII hex.
    if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return s;
    }
    match s.len() {
        4 => format!("0000{s}{BASE_SUFFIX}"),
        8 => format!("{s}{BASE_SUFFIX}"),
        32 => format!("{}-{}-{}-{}-{}", &s[0..8], &s[8..12], &s[12..16], &s[16..20], &s[20..32]),
        _ => s,
    }
}

/// The 16-bit form of a base-UUID string, if it is one.
pub fn short_uuid(s: &str) -> Option<u16> {
    let s = s.strip_suffix(BASE_SUFFIX)?;
    u16::from_str_radix(s.strip_prefix("0000")?, 16).ok()
}

fn uuid128_le(b: &[u8]) -> String {
    let mut v = b.to_vec();
    v.reverse();
    normalize_uuid(&hex::encode(v))
}

/// 48-bit address (as ESPHome sends it, big-endian in a u64) → "AA:BB:…".
pub fn mac_from_u64(a: u64) -> String {
    let b = a.to_be_bytes();
    format_mac(&b[2..8])
}

pub fn format_mac(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(":")
}

/// "AA:BB:CC:DD:EE:FF" (or without separators) → bytes in display order.
pub fn mac_bytes(s: &str) -> Option<[u8; 6]> {
    let h: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if h.len() != 12 {
        return None;
    }
    let v = hex::decode(h).ok()?;
    v.try_into().ok()
}

/// Canonical "AA:BB:CC:DD:EE:FF" or None.
pub fn normalize_mac(s: &str) -> Option<String> {
    mac_bytes(s).map(|b| format_mac(&b))
}

/// "a4c1388d18b2": unique ids / discovery ids.
pub fn compact_mac(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_hexdigit()).collect::<String>().to_ascii_lowercase()
}

/// One received advertisement (one packet, or a decoded legacy message).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Advertisement {
    /// "AA:BB:CC:DD:EE:FF".
    pub address: String,
    /// 0 public, 1 random.
    pub address_type: u8,
    pub name: Option<String>,
    pub rssi: i16,
    pub tx_power: Option<i8>,
    pub manufacturer_data: BTreeMap<u16, Vec<u8>>,
    /// Full 128-bit lowercase UUID → data.
    pub service_data: BTreeMap<String, Vec<u8>>,
    pub service_uuids: Vec<String>,
    pub connectable: bool,
    /// The raw AD bytes when the source delivered them.
    pub raw: Option<Vec<u8>>,
    /// Scanner id.
    pub source: String,
}

impl Advertisement {
    pub fn new(address: &str, rssi: i16, source: &str) -> Self {
        Self { address: normalize_mac(address).unwrap_or_else(|| address.to_owned()), rssi, source: source.into(), ..Default::default() }
    }

    /// Decode raw AD structures (advertising data and/or scan response).
    pub fn from_raw(address: &str, address_type: u8, rssi: i16, data: &[u8], source: &str) -> Self {
        let mut a = Self::new(address, rssi, source);
        a.address_type = address_type;
        parse_ad(data, &mut a);
        a.raw = Some(data.to_vec());
        a
    }

    pub fn service_data16(&self, u: u16) -> Option<&[u8]> {
        self.service_data.get(&uuid16(u)).map(Vec::as_slice)
    }

    pub fn has_service_uuid16(&self, u: u16) -> bool {
        self.service_uuids.contains(&uuid16(u))
    }

    pub fn mac(&self) -> Option<[u8; 6]> {
        mac_bytes(&self.address)
    }

    /// Fold a later packet of the same device into this one (devices often
    /// alternate payloads between advertisement and scan response).
    pub fn merge(&mut self, o: &Advertisement) {
        if o.name.as_ref().is_some_and(|n| self.name.as_ref().is_none_or(|m| n.len() >= m.len())) {
            self.name.clone_from(&o.name);
        }
        self.rssi = o.rssi;
        if o.tx_power.is_some() {
            self.tx_power = o.tx_power;
        }
        for (k, v) in &o.manufacturer_data {
            self.manufacturer_data.insert(*k, v.clone());
        }
        for (k, v) in &o.service_data {
            self.service_data.insert(k.clone(), v.clone());
        }
        for u in &o.service_uuids {
            if !self.service_uuids.contains(u) {
                self.service_uuids.push(u.clone());
            }
        }
        self.connectable |= o.connectable;
        if o.raw.is_some() {
            self.raw.clone_from(&o.raw);
        }
        self.source.clone_from(&o.source);
    }

    /// API form (hex payloads, manufacturer ids as decimal strings).
    pub fn data_json(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("manufacturer_data".into(), Value::Object(self.manufacturer_data.iter().map(|(k, v)| (k.to_string(), json!(hex::encode(v)))).collect()));
        m.insert("service_data".into(), Value::Object(self.service_data.iter().map(|(k, v)| (k.clone(), json!(hex::encode(v)))).collect()));
        m.insert("service_uuids".into(), json!(self.service_uuids));
        m.insert("raw".into(), json!(self.raw.as_ref().map(hex::encode)));
        m
    }
}

/// Parse AD structures into `a` (unknown types are skipped, truncated data stops).
pub fn parse_ad(data: &[u8], a: &mut Advertisement) {
    let mut i = 0;
    while i < data.len() {
        let len = data[i] as usize;
        if len == 0 {
            break;
        }
        let Some(el) = data.get(i + 1..i + 1 + len) else { break };
        let (ty, v) = (el[0], &el[1..]);
        match ty {
            // Incomplete / complete 16-bit service UUID lists.
            0x02 | 0x03 => {
                for c in v.chunks_exact(2) {
                    push_uuid(a, uuid16(u16::from_le_bytes([c[0], c[1]])));
                }
            }
            0x04 | 0x05 => {
                for c in v.chunks_exact(4) {
                    push_uuid(a, normalize_uuid(&format!("{:08x}", u32::from_le_bytes([c[0], c[1], c[2], c[3]]))));
                }
            }
            0x06 | 0x07 => {
                for c in v.chunks_exact(16) {
                    push_uuid(a, uuid128_le(c));
                }
            }
            // Shortened / complete local name (complete wins).
            0x08 | 0x09 => {
                let n = String::from_utf8_lossy(v).trim_end_matches('\0').to_owned();
                if !n.is_empty() && (ty == 0x09 || a.name.is_none()) {
                    a.name = Some(n);
                }
            }
            0x0A if !v.is_empty() => a.tx_power = Some(v[0] as i8),
            0x16 if v.len() >= 2 => {
                a.service_data.insert(uuid16(u16::from_le_bytes([v[0], v[1]])), v[2..].to_vec());
            }
            0x20 if v.len() >= 4 => {
                a.service_data.insert(normalize_uuid(&format!("{:08x}", u32::from_le_bytes([v[0], v[1], v[2], v[3]]))), v[4..].to_vec());
            }
            0x21 if v.len() >= 16 => {
                a.service_data.insert(uuid128_le(&v[..16]), v[16..].to_vec());
            }
            0xFF if v.len() >= 2 => {
                a.manufacturer_data.insert(u16::from_le_bytes([v[0], v[1]]), v[2..].to_vec());
            }
            _ => {}
        }
        i += 1 + len;
    }
}

fn push_uuid(a: &mut Advertisement, u: String) {
    if !a.service_uuids.contains(&u) {
        a.service_uuids.push(u);
    }
}

/// Build raw AD bytes (tests / fake devices).
pub fn build_ad(name: Option<&str>, service_data: &[(u16, &[u8])], manufacturer: &[(u16, &[u8])]) -> Vec<u8> {
    let mut out = vec![0x02, 0x01, 0x06];
    for (u, d) in service_data {
        out.push((d.len() + 3) as u8);
        out.push(0x16);
        out.extend_from_slice(&u.to_le_bytes());
        out.extend_from_slice(d);
    }
    for (id, d) in manufacturer {
        out.push((d.len() + 3) as u8);
        out.push(0xFF);
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(d);
    }
    if let Some(n) = name {
        out.push((n.len() + 1) as u8);
        out.push(0x09);
        out.extend_from_slice(n.as_bytes());
    }
    out
}
