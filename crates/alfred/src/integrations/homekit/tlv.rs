//! TLV8 (HAP spec §14.1): type byte, length byte, ≤255 value bytes. Longer
//! values are split into consecutive fragments of the same type; a zero-length
//! `Separator` item delimits list entries (`/pairings` list).

pub const METHOD: u8 = 0x00;
pub const IDENTIFIER: u8 = 0x01;
pub const SALT: u8 = 0x02;
pub const PUBLIC_KEY: u8 = 0x03;
pub const PROOF: u8 = 0x04;
pub const ENCRYPTED_DATA: u8 = 0x05;
pub const STATE: u8 = 0x06;
pub const ERROR: u8 = 0x07;
pub const SIGNATURE: u8 = 0x0A;
pub const PERMISSIONS: u8 = 0x0B;
pub const FLAGS: u8 = 0x13;
pub const SEPARATOR: u8 = 0xFF;

pub const ERR_UNKNOWN: u8 = 0x01;
pub const ERR_AUTHENTICATION: u8 = 0x02;
pub const ERR_BACKOFF: u8 = 0x03;
pub const ERR_MAX_PEERS: u8 = 0x04;
pub const ERR_MAX_TRIES: u8 = 0x05;
pub const ERR_UNAVAILABLE: u8 = 0x06;
pub const ERR_BUSY: u8 = 0x07;

/// Encode items in order; values over 255 bytes are fragmented.
pub fn encode(items: &[(u8, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (ty, v) in items {
        if v.is_empty() {
            out.extend([*ty, 0]);
            continue;
        }
        for chunk in v.chunks(255) {
            out.push(*ty);
            out.push(chunk.len() as u8);
            out.extend_from_slice(chunk);
        }
    }
    out
}

/// Decode into items, joining fragments (a 255-byte item followed by the same type).
pub fn decode(data: &[u8]) -> Result<Vec<(u8, Vec<u8>)>, &'static str> {
    let mut out: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut i = 0;
    let mut prev_full = false;
    while i < data.len() {
        if i + 2 > data.len() {
            return Err("truncated tlv header");
        }
        let (ty, len) = (data[i], data[i + 1] as usize);
        i += 2;
        if i + len > data.len() {
            return Err("truncated tlv value");
        }
        let v = &data[i..i + len];
        i += len;
        match out.last_mut() {
            Some((t, acc)) if *t == ty && prev_full => acc.extend_from_slice(v),
            _ => out.push((ty, v.to_vec())),
        }
        prev_full = len == 255;
    }
    Ok(out)
}

/// Decoded TLV with lookups.
#[derive(Debug, Default, Clone)]
pub struct Tlv(pub Vec<(u8, Vec<u8>)>);

impl Tlv {
    pub fn parse(data: &[u8]) -> Result<Self, &'static str> {
        decode(data).map(Tlv)
    }
    pub fn get(&self, ty: u8) -> Option<&[u8]> {
        self.0.iter().find(|(t, _)| *t == ty).map(|(_, v)| v.as_slice())
    }
    pub fn byte(&self, ty: u8) -> Option<u8> {
        self.get(ty).and_then(|v| v.first().copied())
    }
}
