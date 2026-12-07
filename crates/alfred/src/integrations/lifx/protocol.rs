//! LIFX LAN protocol (UDP 56700, little-endian): 36-byte header (frame,
//! frame address, protocol header) + payload, the messages this integration
//! uses, HSBK conversions and a short product table.

pub const PORT: u16 = 56700;
pub const HEADER_LEN: usize = 36;

pub const GET_SERVICE: u16 = 2;
pub const STATE_SERVICE: u16 = 3;
pub const GET_HOST_FIRMWARE: u16 = 14;
pub const STATE_HOST_FIRMWARE: u16 = 15;
pub const GET_LABEL: u16 = 23;
pub const STATE_LABEL: u16 = 25;
pub const GET_VERSION: u16 = 32;
pub const STATE_VERSION: u16 = 33;
pub const ACK: u16 = 45;
pub const LIGHT_GET: u16 = 101;
pub const SET_COLOR: u16 = 102;
pub const SET_WAVEFORM: u16 = 103;
pub const LIGHT_STATE: u16 = 107;
pub const LIGHT_SET_POWER: u16 = 117;
pub const GET_COLOR_ZONES: u16 = 502;
pub const STATE_ZONE: u16 = 503;
pub const STATE_MULTI_ZONE: u16 = 506;
pub const STATE_EXTENDED_ZONES: u16 = 512;

pub const WAVE_SINE: u8 = 1;
pub const WAVE_PULSE: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Header {
    pub tagged: bool,
    pub source: u32,
    /// MAC (first 6 bytes of the 8-byte target); zero = all devices.
    pub target: [u8; 6],
    pub ack: bool,
    pub res: bool,
    pub seq: u8,
    pub typ: u16,
}

/// Header + payload.
pub fn packet(h: &Header, payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(HEADER_LEN + payload.len());
    b.extend(((HEADER_LEN + payload.len()) as u16).to_le_bytes());
    // protocol 1024 | addressable | tagged
    b.extend((1024u16 | 0x1000 | if h.tagged { 0x2000 } else { 0 }).to_le_bytes());
    b.extend(h.source.to_le_bytes());
    b.extend(h.target);
    b.extend([0u8; 8]); // target bytes 6-7 + 6 reserved
    b.push(h.res as u8 | (h.ack as u8) << 1);
    b.push(h.seq);
    b.extend([0u8; 8]);
    b.extend(h.typ.to_le_bytes());
    b.extend([0u8; 2]);
    b.extend(payload);
    b
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// Split a datagram into header and payload (None when not LIFX).
pub fn parse(b: &[u8]) -> Option<(Header, &[u8])> {
    let size = u16_at(b, 0)? as usize;
    if size < HEADER_LEN || size > b.len() || u16_at(b, 2)? & 0x0fff != 1024 {
        return None;
    }
    let h = Header {
        tagged: u16_at(b, 2)? & 0x2000 != 0,
        source: u32_at(b, 4)?,
        target: b[8..14].try_into().ok()?,
        res: b[22] & 1 != 0,
        ack: b[22] & 2 != 0,
        seq: b[23],
        typ: u16_at(b, 32)?,
    };
    Some((h, &b[HEADER_LEN..size]))
}

// ---------------------------------------------------------------- HSBK

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Hsbk {
    pub hue: u16,
    pub sat: u16,
    pub bri: u16,
    pub kelvin: u16,
}

impl Hsbk {
    pub fn bytes(&self) -> [u8; 8] {
        let mut b = [0u8; 8];
        for (i, v) in [self.hue, self.sat, self.bri, self.kelvin].iter().enumerate() {
            b[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    pub fn read(b: &[u8]) -> Option<Self> {
        Some(Self { hue: u16_at(b, 0)?, sat: u16_at(b, 2)?, bri: u16_at(b, 4)?, kelvin: u16_at(b, 6)? })
    }
    /// HA hue 0-360 / saturation 0-100.
    pub fn hs(&self) -> (f64, f64) {
        ((self.hue as f64 * 360.0 / 65535.0 * 10.0).round() / 10.0, (self.sat as f64 * 100.0 / 65535.0 * 10.0).round() / 10.0)
    }
    /// HA brightness 0-255.
    pub fn bri255(&self) -> u8 {
        (self.bri as f64 / 257.0).round() as u8
    }
}

pub fn hue_u16(h: f64) -> u16 {
    (h.rem_euclid(360.0) / 360.0 * 65535.0).round() as u16
}

pub fn sat_u16(s: f64) -> u16 {
    (s.clamp(0.0, 100.0) / 100.0 * 65535.0).round() as u16
}

pub fn bri_u16(b: u8) -> u16 {
    b as u16 * 257
}

// ---------------------------------------------------------------- payloads

pub fn set_color(c: &Hsbk, duration_ms: u32) -> Vec<u8> {
    let mut b = vec![0u8];
    b.extend(c.bytes());
    b.extend(duration_ms.to_le_bytes());
    b
}

pub fn set_waveform(transient: bool, c: &Hsbk, period_ms: u32, cycles: f32, skew_ratio: i16, waveform: u8) -> Vec<u8> {
    let mut b = vec![0u8, transient as u8];
    b.extend(c.bytes());
    b.extend(period_ms.to_le_bytes());
    b.extend(cycles.to_le_bytes());
    b.extend(skew_ratio.to_le_bytes());
    b.push(waveform);
    b
}

pub fn light_set_power(on: bool, duration_ms: u32) -> Vec<u8> {
    let mut b = if on { 65535u16 } else { 0 }.to_le_bytes().to_vec();
    b.extend(duration_ms.to_le_bytes());
    b
}

/// StateService → (service, port); service 1 = UDP.
pub fn state_service(p: &[u8]) -> Option<(u8, u32)> {
    Some((*p.first()?, u32_at(p, 1)?))
}

/// StateHostFirmware → "major.minor".
pub fn firmware(p: &[u8]) -> Option<String> {
    Some(format!("{}.{}", u16_at(p, 18)?, u16_at(p, 16)?))
}

/// StateVersion → (vendor, product).
pub fn state_version(p: &[u8]) -> Option<(u32, u32)> {
    Some((u32_at(p, 0)?, u32_at(p, 4)?))
}

/// 32-byte NUL-padded label.
pub fn label(p: &[u8]) -> String {
    let p = &p[..p.len().min(32)];
    let end = p.iter().position(|b| *b == 0).unwrap_or(p.len());
    String::from_utf8_lossy(&p[..end]).trim().to_owned()
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LightMsg {
    pub color: Hsbk,
    pub power: u16,
    pub label: String,
}

/// LightState (107): HSBK, reserved i16, power u16, label[32], reserved u64.
pub fn light_state(p: &[u8]) -> Option<LightMsg> {
    Some(LightMsg { color: Hsbk::read(p)?, power: u16_at(p, 10)?, label: label(p.get(12..44)?) })
}

/// Zone count from StateZone / StateMultiZone / StateExtendedColorZones.
pub fn zone_count(typ: u16, p: &[u8]) -> Option<u32> {
    match typ {
        STATE_ZONE | STATE_MULTI_ZONE => p.first().map(|c| *c as u32),
        STATE_EXTENDED_ZONES => u16_at(p, 0).map(u32::from),
        _ => None,
    }
}

// ---------------------------------------------------------------- products

/// Common LIFX products: (id, name, flags: 1 color / 2 multizone, min K, max K).
const PRODUCTS: &[(u32, &str, u8, u16, u16)] = &[
    (1, "LIFX Original 1000", 1, 2500, 9000),
    (3, "LIFX Color 650", 1, 2500, 9000),
    (10, "LIFX White 800", 0, 2700, 6500),
    (11, "LIFX White 800", 0, 2700, 6500),
    (15, "LIFX Color 1000", 1, 2500, 9000),
    (18, "LIFX White 900 BR30", 0, 2500, 9000),
    (22, "LIFX Color 1000", 1, 2500, 9000),
    (27, "LIFX A19", 1, 2500, 9000),
    (28, "LIFX BR30", 1, 2500, 9000),
    (29, "LIFX A19 Night Vision", 1, 2500, 9000),
    (31, "LIFX Z", 3, 2500, 9000),
    (32, "LIFX Z", 3, 2500, 9000),
    (36, "LIFX Downlight", 1, 2500, 9000),
    (38, "LIFX Beam", 3, 2500, 9000),
    (43, "LIFX A19", 1, 2500, 9000),
    (49, "LIFX Mini Color", 1, 1500, 9000),
    (50, "LIFX Mini White to Warm", 0, 1500, 4000),
    (51, "LIFX Mini White", 0, 2700, 2700),
    (52, "LIFX GU10", 1, 1500, 9000),
    (55, "LIFX Tile", 1, 2500, 9000),
    (57, "LIFX Candle", 1, 1500, 9000),
    (59, "LIFX Mini Color", 1, 1500, 9000),
    (60, "LIFX Mini White to Warm", 0, 1500, 4000),
    (61, "LIFX Mini White", 0, 2700, 2700),
    (81, "LIFX Candle White to Warm", 0, 2200, 6500),
    (90, "LIFX Clean", 1, 1500, 9000),
    (91, "LIFX Color", 1, 1500, 9000),
    (97, "LIFX A19", 1, 1500, 9000),
    (117, "LIFX Z", 3, 1500, 9000),
    (118, "LIFX Z", 3, 1500, 9000),
    (119, "LIFX Beam", 3, 1500, 9000),
    (120, "LIFX Beam", 3, 1500, 9000),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Product {
    pub name: String,
    pub color: bool,
    pub multizone: bool,
    pub min_k: u32,
    pub max_k: u32,
}

/// Unknown ids: a color light, 1500-9000 K.
pub fn product(id: u32) -> Product {
    match PRODUCTS.iter().find(|p| p.0 == id) {
        Some(&(_, name, f, lo, hi)) => Product { name: name.into(), color: f & 1 != 0, multizone: f & 2 != 0, min_k: lo as u32, max_k: hi as u32 },
        None => Product { name: format!("LIFX product {id}"), color: true, multizone: false, min_k: 1500, max_k: 9000 },
    }
}
