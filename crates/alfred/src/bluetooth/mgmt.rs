//! Linux kernel Bluetooth management protocol (BlueZ doc/mgmt-protocol.rst):
//! message encoding/decoding only (pure; the socket lives in `local`).
//! The HCI control channel coexists with bluetoothd: Device Found events go
//! to every trusted control socket, whoever started the scan.

use super::adv::{format_mac, parse_ad, Advertisement};
use super::BluetoothMatcher;

pub const INDEX_NONE: u16 = 0xffff;

pub const OP_READ_INDEX_LIST: u16 = 0x0003;
pub const OP_READ_INFO: u16 = 0x0004;
pub const OP_SET_POWERED: u16 = 0x0005;
pub const OP_SET_LE: u16 = 0x000d;
pub const OP_START_DISCOVERY: u16 = 0x0023;
pub const OP_STOP_DISCOVERY: u16 = 0x0024;
pub const OP_READ_ADV_MONITOR_FEATURES: u16 = 0x0051;
pub const OP_ADD_ADV_PATTERNS_MONITOR: u16 = 0x0052;
pub const OP_REMOVE_ADV_MONITOR: u16 = 0x0053;

pub const EV_CMD_COMPLETE: u16 = 0x0001;
pub const EV_CMD_STATUS: u16 = 0x0002;
pub const EV_INDEX_ADDED: u16 = 0x0004;
pub const EV_INDEX_REMOVED: u16 = 0x0005;
pub const EV_DEVICE_FOUND: u16 = 0x0012;
pub const EV_DISCOVERING: u16 = 0x0013;
pub const EV_ADV_MONITOR_DEVICE_FOUND: u16 = 0x002f;

pub const STATUS_BUSY: u8 = 0x0a;
pub const STATUS_NOT_SUPPORTED: u8 = 0x0c;
pub const STATUS_PERMISSION_DENIED: u8 = 0x14;

/// LE public + LE random.
pub const ADDR_TYPE_LE: u8 = 0x06;

pub const SETTING_POWERED: u32 = 1 << 0;
pub const SETTING_LE: u32 = 1 << 9;

/// Max AD value length in an advertisement pattern.
const PATTERN_VALUE: usize = 31;

pub fn command(op: u16, index: u16, params: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(6 + params.len());
    v.extend_from_slice(&op.to_le_bytes());
    v.extend_from_slice(&index.to_le_bytes());
    v.extend_from_slice(&(params.len() as u16).to_le_bytes());
    v.extend_from_slice(params);
    v
}

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub address: String,
    /// 0 BR/EDR, 1 LE public, 2 LE random.
    pub address_type: u8,
    pub rssi: i8,
    pub flags: u32,
    pub eir: Vec<u8>,
}

impl Found {
    pub fn to_advertisement(&self, source: &str) -> Advertisement {
        let mut a = Advertisement::new(&self.address, i16::from(self.rssi), source);
        a.address_type = u8::from(self.address_type == 2);
        parse_ad(&self.eir, &mut a);
        a.raw = Some(self.eir.clone());
        a.connectable = self.flags & 0x04 == 0;
        a
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    CmdComplete { op: u16, status: u8, params: Vec<u8> },
    CmdStatus { op: u16, status: u8 },
    DeviceFound(Found),
    Discovering { active: bool },
    IndexAdded,
    IndexRemoved,
    Other(u16),
}

fn found(b: &[u8]) -> Option<Found> {
    if b.len() < 14 {
        return None;
    }
    let mut mac = b[0..6].to_vec();
    mac.reverse();
    let eir_len = u16::from_le_bytes([b[12], b[13]]) as usize;
    let eir = b.get(14..14 + eir_len)?.to_vec();
    Some(Found { address: format_mac(&mac), address_type: b[6], rssi: b[7] as i8, flags: u32::from_le_bytes([b[8], b[9], b[10], b[11]]), eir })
}

/// Decode one event message: (controller index, event).
pub fn parse_event(buf: &[u8]) -> Option<(u16, Event)> {
    if buf.len() < 6 {
        return None;
    }
    let code = u16::from_le_bytes([buf[0], buf[1]]);
    let index = u16::from_le_bytes([buf[2], buf[3]]);
    let len = u16::from_le_bytes([buf[4], buf[5]]) as usize;
    let p = buf.get(6..6 + len)?;
    let ev = match code {
        EV_CMD_COMPLETE if p.len() >= 3 => Event::CmdComplete { op: u16::from_le_bytes([p[0], p[1]]), status: p[2], params: p[3..].to_vec() },
        EV_CMD_STATUS if p.len() >= 3 => Event::CmdStatus { op: u16::from_le_bytes([p[0], p[1]]), status: p[2] },
        EV_DEVICE_FOUND => Event::DeviceFound(found(p)?),
        // Monitor handle (2) precedes the Device Found layout.
        EV_ADV_MONITOR_DEVICE_FOUND if p.len() >= 2 => Event::DeviceFound(found(&p[2..])?),
        EV_DISCOVERING if p.len() >= 2 => Event::Discovering { active: p[1] != 0 },
        EV_INDEX_ADDED => Event::IndexAdded,
        EV_INDEX_REMOVED => Event::IndexRemoved,
        c => Event::Other(c),
    };
    Some((index, ev))
}

/// Read Controller Information reply: (address, current settings, name).
pub fn parse_info(p: &[u8]) -> Option<(String, u32, String)> {
    if p.len() < 20 {
        return None;
    }
    let mut mac = p[0..6].to_vec();
    mac.reverse();
    let current = u32::from_le_bytes([p[13], p[14], p[15], p[16]]);
    let name = p.get(20..).map(|n| String::from_utf8_lossy(n.split(|c| *c == 0).next().unwrap_or_default()).into_owned()).unwrap_or_default();
    Some((format_mac(&mac), current, name))
}

/// One advertisement pattern: (AD type, offset in the AD value, bytes).
pub type Pattern = (u8, u8, Vec<u8>);

/// Kernel advertisement-monitor patterns for the matchers (ORed). Matchers
/// on 128-bit UUIDs have no pattern and are only seen by active scans.
pub fn patterns(matchers: &[BluetoothMatcher]) -> Vec<Pattern> {
    let mut out: Vec<Pattern> = vec![];
    let mut push = |p: Pattern| {
        if !p.2.is_empty() && p.2.len() <= PATTERN_VALUE && !out.contains(&p) {
            out.push(p);
        }
    };
    for m in matchers {
        if let Some(u) = m.service_data_uuid.as_deref().and_then(super::adv::short_uuid) {
            push((0x16, 0, u.to_le_bytes().to_vec()));
        } else if let Some(id) = m.manufacturer_id {
            let mut v = id.to_le_bytes().to_vec();
            v.extend(m.manufacturer_data_start.iter().flatten());
            push((0xff, 0, v));
        } else if let Some(u) = m.service_uuid.as_deref().and_then(super::adv::short_uuid) {
            push((0x03, 0, u.to_le_bytes().to_vec()));
            push((0x02, 0, u.to_le_bytes().to_vec()));
        } else if let Some(n) = &m.local_name {
            let n = n.trim_end_matches('*').as_bytes().to_vec();
            push((0x09, 0, n.clone()));
            push((0x08, 0, n));
        }
    }
    out
}

/// Add Advertisement Patterns Monitor parameters.
pub fn monitor_params(patterns: &[Pattern]) -> Vec<u8> {
    let mut v = vec![patterns.len() as u8];
    for (ty, off, val) in patterns {
        v.push(*ty);
        v.push(*off);
        v.push(val.len() as u8);
        let mut fixed = [0u8; PATTERN_VALUE];
        fixed[..val.len()].copy_from_slice(val);
        v.extend_from_slice(&fixed);
    }
    v
}
