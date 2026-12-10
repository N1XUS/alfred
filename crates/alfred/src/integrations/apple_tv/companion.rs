//! Companion link framing (`_companion-link._tcp`), groundwork only.
//!
//! Every frame is `type (1 byte) | payload length (3 bytes, big endian) |
//! payload`. Before pairing, payloads are OPACK dictionaries; after pair-verify
//! (`E_OPACK`) they are ChaCha20-Poly1305 sealed with the 4-byte header as
//! associated data. Nothing here opens a connection: the integration does
//! not talk to Apple TVs yet (see the module docs of `apple_tv`).

use anyhow::{bail, Result};

pub const HEADER_LEN: usize = 4;
/// Refuse frames above this size (the protocol allows 16 MiB; real ones are small).
pub const MAX_PAYLOAD: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameType {
    NoOp = 0x01,
    PairSetupStart = 0x03,
    PairSetupNext = 0x04,
    PairVerifyStart = 0x05,
    PairVerifyNext = 0x06,
    UnencryptedOpack = 0x07,
    EncryptedOpack = 0x08,
    PackedOpack = 0x09,
    SessionStartRequest = 0x10,
    SessionStartResponse = 0x11,
    SessionData = 0x12,
}

impl FrameType {
    pub fn from_u8(b: u8) -> Option<Self> {
        Some(match b {
            0x01 => Self::NoOp,
            0x03 => Self::PairSetupStart,
            0x04 => Self::PairSetupNext,
            0x05 => Self::PairVerifyStart,
            0x06 => Self::PairVerifyNext,
            0x07 => Self::UnencryptedOpack,
            0x08 => Self::EncryptedOpack,
            0x09 => Self::PackedOpack,
            0x10 => Self::SessionStartRequest,
            0x11 => Self::SessionStartResponse,
            0x12 => Self::SessionData,
            _ => return None,
        })
    }
}

pub fn encode_frame(t: FrameType, payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() > MAX_PAYLOAD {
        bail!("companion frame too large ({} bytes)", payload.len());
    }
    let n = payload.len() as u32;
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.push(t as u8);
    out.extend_from_slice(&n.to_be_bytes()[1..]);
    out.extend_from_slice(payload);
    Ok(out)
}

/// `(type byte, payload length)` of a header.
pub fn parse_header(h: &[u8]) -> Option<(u8, usize)> {
    let h = h.get(..HEADER_LEN)?;
    Some((h[0], u32::from_be_bytes([0, h[1], h[2], h[3]]) as usize))
}

/// Reassembles frames from a byte stream.
#[derive(Default)]
pub struct FrameReader {
    buf: Vec<u8>,
}

impl FrameReader {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }
    /// The next complete frame: `Ok(None)` when more bytes are needed.
    pub fn next_frame(&mut self) -> Result<Option<(FrameType, Vec<u8>)>> {
        let Some((t, n)) = parse_header(&self.buf) else { return Ok(None) };
        if n > MAX_PAYLOAD {
            bail!("companion frame too large ({n} bytes)");
        }
        let Some(ft) = FrameType::from_u8(t) else { bail!("unknown companion frame type 0x{t:02x}") };
        if self.buf.len() < HEADER_LEN + n {
            return Ok(None);
        }
        let payload = self.buf[HEADER_LEN..HEADER_LEN + n].to_vec();
        self.buf.drain(..HEADER_LEN + n);
        Ok(Some((ft, payload)))
    }
}

/// Pair-setup M1 (`PS_Start`): OPACK `{"_pd": TLV8{Method: 0, State: 1}, "_pwTy": 1}`.
/// The Apple TV would then show a PIN; M2–M6 (SRP-6a, Ed25519 exchange) are
/// not implemented.
#[cfg(test)]
pub fn pair_setup_m1() -> Vec<u8> {
    use super::opack::{self, Opack};
    use crate::integrations::homekit::tlv;
    let pd = tlv::encode(&[(tlv::METHOD, &[0x00]), (tlv::STATE, &[0x01])]);
    let body = Opack::Dict(vec![(Opack::str("_pd"), Opack::Data(pd)), (Opack::str("_pwTy"), Opack::Int(1))]);
    encode_frame(FrameType::PairSetupStart, &opack::encode(&body)).expect("small frame")
}
