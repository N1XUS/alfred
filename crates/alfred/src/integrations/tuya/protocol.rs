//! Tuya local (LAN) protocol: framing, crypto and payload encoding for
//! protocol versions 3.1, 3.3, 3.4 and 3.5.
//!
//! Frame layouts (all integers big-endian):
//!
//! * `55AA` (3.1–3.4): `prefix(4)=0x000055AA seq(4) cmd(4) len(4) [retcode(4)] payload
//!   crc32(4)|hmac_sha256(32) suffix(4)=0x0000AA55`. `len` counts everything after the
//!   16-byte header (retcode, payload, checksum, suffix). The checksum covers header +
//!   retcode + payload. Only device→client frames carry a return code.
//! * `6699` (3.5): `prefix(4)=0x00006699 reserved(2) seq(4) cmd(4) len(4) iv(12)
//!   ciphertext tag(16) suffix(4)=0x00009966`; AES-128-GCM with the header minus the
//!   prefix as AAD. `len` = 12 + ciphertext + 16. The return code (device→client) is
//!   inside the ciphertext.
//!
//! Payload rules (as implemented by tinytuya / tuyapi):
//!
//! * 3.1: CONTROL is `"3.1" + md5hex[8..24] + base64(AES-ECB(json))`, everything else
//!   is plain JSON.
//! * 3.3: AES-ECB(local_key, json); commands other than the "no header" set are
//!   prefixed (outside the encryption) with `"3.3" + 12 zero bytes`.
//! * 3.4: AES-ECB(session_key, ["3.4" + 12 zero bytes] + json), HMAC-SHA256(session_key).
//! * 3.5: `["3.5" + 12 zero bytes] + json` sealed by the 6699 frame (AES-GCM, session key).
//!
//! 3.4/3.5 negotiate a session key: client nonce → device nonce + HMAC(local_key,
//! client nonce) → HMAC(local_key, device nonce); key = AES(local_key, nonce_a ^ nonce_b)
//! (3.4: ECB; 3.5: GCM with iv = client_nonce[..12], ciphertext only).

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use aes_gcm::aead::AeadInPlace;
use aes_gcm::Aes128Gcm;
use anyhow::{anyhow, bail, Result};
use base64::Engine;
use hmac::{Hmac, Mac};
use md5::{Digest as _, Md5};
use serde_json::{json, Map, Value};
use sha2::Sha256;

pub const PREFIX_55AA: u32 = 0x0000_55AA;
pub const SUFFIX_55AA: u32 = 0x0000_AA55;
pub const PREFIX_6699: u32 = 0x0000_6699;
pub const SUFFIX_6699: u32 = 0x0000_9966;
/// Largest frame we accept (devices send a few hundred bytes).
pub const MAX_FRAME: usize = 64 * 1024;

pub mod cmd {
    pub const SESS_KEY_NEG_START: u32 = 0x03;
    pub const SESS_KEY_NEG_RESP: u32 = 0x04;
    pub const SESS_KEY_NEG_FINISH: u32 = 0x05;
    pub const CONTROL: u32 = 0x07;
    pub const STATUS: u32 = 0x08;
    pub const HEART_BEAT: u32 = 0x09;
    pub const DP_QUERY: u32 = 0x0a;
    pub const CONTROL_NEW: u32 = 0x0d;
    pub const DP_QUERY_NEW: u32 = 0x10;
    pub const UPDATEDPS: u32 = 0x12;
    pub const UDP_NEW: u32 = 0x13;
    pub const BROADCAST_LPV34: u32 = 0x23;
    /// Active discovery probe (`{"from":"app","ip":...}`) sent to UDP 7000.
    pub const REQ_DEVINFO: u32 = 0x25;
    pub const LAN_EXT_STREAM: u32 = 0x40;
}

/// Commands whose payload is never prefixed with the `"3.x" + 12 zero` header.
const NO_HEADER_CMDS: &[u32] = &[
    cmd::DP_QUERY,
    cmd::DP_QUERY_NEW,
    cmd::UPDATEDPS,
    cmd::HEART_BEAT,
    cmd::SESS_KEY_NEG_START,
    cmd::SESS_KEY_NEG_RESP,
    cmd::SESS_KEY_NEG_FINISH,
    cmd::LAN_EXT_STREAM,
];

/// Key used to encrypt UDP discovery broadcasts: `md5("yGAdlopoPVldABfn")`.
pub fn udp_key() -> [u8; 16] {
    Md5::digest(b"yGAdlopoPVldABfn").into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Version {
    V31,
    V33,
    V34,
    V35,
}

impl Version {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "3.1" => Some(Self::V31),
            "3.2" | "3.3" => Some(Self::V33),
            "3.4" => Some(Self::V34),
            "3.5" => Some(Self::V35),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::V31 => "3.1",
            Self::V33 => "3.3",
            Self::V34 => "3.4",
            Self::V35 => "3.5",
        }
    }
    /// 3.4+ negotiate a session key.
    pub fn needs_session(self) -> bool {
        matches!(self, Self::V34 | Self::V35)
    }
    /// `"3.x"` followed by 12 zero bytes.
    pub fn header(self) -> [u8; 15] {
        let mut h = [0u8; 15];
        h[..3].copy_from_slice(self.as_str().as_bytes());
        h
    }
}

// ------------------------------------------------------------------ crypto primitives

pub fn ecb_encrypt(key: &[u8; 16], data: &[u8], pad: bool) -> Vec<u8> {
    let c = Aes128::new(GenericArray::from_slice(key));
    let mut buf = data.to_vec();
    if pad {
        let n = 16 - data.len() % 16;
        buf.extend(std::iter::repeat_n(n as u8, n));
    }
    for chunk in buf.chunks_exact_mut(16) {
        c.encrypt_block(GenericArray::from_mut_slice(chunk));
    }
    buf
}

/// AES-128-ECB decrypt + PKCS#7 unpad (lenient: bad padding is left in place,
/// some firmwares pad oddly).
pub fn ecb_decrypt(key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    if data.is_empty() {
        return Ok(vec![]);
    }
    if data.len() % 16 != 0 {
        bail!("ciphertext length {} is not a multiple of 16", data.len());
    }
    let c = Aes128::new(GenericArray::from_slice(key));
    let mut buf = data.to_vec();
    for chunk in buf.chunks_exact_mut(16) {
        c.decrypt_block(GenericArray::from_mut_slice(chunk));
    }
    if let Some(&n) = buf.last() {
        let n = n as usize;
        if (1..=16).contains(&n) && n <= buf.len() && buf[buf.len() - n..].iter().all(|b| *b as usize == n) {
            buf.truncate(buf.len() - n);
        }
    }
    Ok(buf)
}

/// AES-128-GCM seal. Returns `ciphertext || tag`.
pub fn gcm_seal(key: &[u8; 16], iv: &[u8; 12], aad: &[u8], pt: &[u8]) -> Vec<u8> {
    let c = Aes128Gcm::new(GenericArray::from_slice(key));
    let mut buf = pt.to_vec();
    // Encrypting in memory cannot fail for sizes we use (< 64 GiB).
    let tag = c.encrypt_in_place_detached(GenericArray::from_slice(iv), aad, &mut buf).unwrap_or_default();
    buf.extend_from_slice(&tag);
    buf
}

pub fn gcm_open(key: &[u8; 16], iv: &[u8], aad: &[u8], ct: &[u8], tag: &[u8]) -> Result<Vec<u8>> {
    if iv.len() != 12 || tag.len() != 16 {
        bail!("bad GCM iv/tag length");
    }
    let c = Aes128Gcm::new(GenericArray::from_slice(key));
    let mut buf = ct.to_vec();
    c.decrypt_in_place_detached(GenericArray::from_slice(iv), aad, &mut buf, GenericArray::from_slice(tag))
        .map_err(|_| anyhow!("GCM tag mismatch (wrong key?)"))?;
    Ok(buf)
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC accepts any key length");
    m.update(data);
    m.finalize().into_bytes().into()
}

pub fn crc32(data: &[u8]) -> u32 {
    crc32fast::hash(data)
}

// ------------------------------------------------------------------ framing

/// One decoded frame. `payload` is everything between header and checksum
/// (55AA) or the GCM plaintext (6699) and may start with a return code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub prefix: u32,
    pub seq: u32,
    pub cmd: u32,
    pub payload: Vec<u8>,
}

/// Integrity/encryption used for the frame itself.
#[derive(Clone, Copy)]
pub enum FrameKey<'a> {
    /// 55AA with CRC32 (3.1, 3.3, discovery).
    Crc,
    /// 55AA with HMAC-SHA256 (3.4).
    Hmac(&'a [u8; 16]),
    /// 6699 AES-GCM (3.5).
    Gcm(&'a [u8; 16]),
}

pub fn encode_55aa(seq: u32, command: u32, payload: &[u8], hmac_key: Option<&[u8; 16]>) -> Vec<u8> {
    let end = if hmac_key.is_some() { 36 } else { 8 };
    let mut out = Vec::with_capacity(16 + payload.len() + end);
    out.extend_from_slice(&PREFIX_55AA.to_be_bytes());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&command.to_be_bytes());
    out.extend_from_slice(&((payload.len() + end) as u32).to_be_bytes());
    out.extend_from_slice(payload);
    match hmac_key {
        Some(k) => {
            let mac = hmac_sha256(k, &out);
            out.extend_from_slice(&mac);
        }
        None => {
            let c = crc32(&out);
            out.extend_from_slice(&c.to_be_bytes());
        }
    }
    out.extend_from_slice(&SUFFIX_55AA.to_be_bytes());
    out
}

pub fn encode_6699(seq: u32, command: u32, plaintext: &[u8], key: &[u8; 16], iv: &[u8; 12]) -> Vec<u8> {
    let mut out = Vec::with_capacity(18 + 12 + plaintext.len() + 16 + 4);
    out.extend_from_slice(&PREFIX_6699.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&command.to_be_bytes());
    out.extend_from_slice(&((12 + plaintext.len() + 16) as u32).to_be_bytes());
    let sealed = gcm_seal(key, iv, &out[4..18], plaintext);
    out.extend_from_slice(iv);
    out.extend_from_slice(&sealed);
    out.extend_from_slice(&SUFFIX_6699.to_be_bytes());
    out
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Try to decode one frame from the start of `buf`. Leading garbage before a
/// known prefix is skipped. Returns `Ok(None)` when more bytes are needed,
/// otherwise the frame and the number of bytes consumed.
pub fn decode_frame(buf: &[u8], key: FrameKey) -> Result<Option<(Frame, usize)>> {
    // Resync to a prefix.
    let mut start = 0;
    while start + 4 <= buf.len() {
        let p = be32(buf, start);
        if p == PREFIX_55AA || p == PREFIX_6699 {
            break;
        }
        start += 1;
    }
    if start + 4 > buf.len() {
        return Ok(None);
    }
    let b = &buf[start..];
    match be32(b, 0) {
        PREFIX_55AA => {
            if b.len() < 16 {
                return Ok(None);
            }
            let (seq, command, len) = (be32(b, 4), be32(b, 8), be32(b, 12) as usize);
            let end = if matches!(key, FrameKey::Hmac(_)) { 36 } else { 8 };
            if len < end || len > MAX_FRAME {
                bail!("bad frame length {len}");
            }
            let total = 16 + len;
            if b.len() < total {
                return Ok(None);
            }
            if be32(b, total - 4) != SUFFIX_55AA {
                bail!("bad frame suffix");
            }
            let body_end = total - end;
            match key {
                FrameKey::Hmac(k) => {
                    if hmac_sha256(k, &b[..body_end]) != b[body_end..total - 4] {
                        bail!("HMAC mismatch (wrong local key?)");
                    }
                }
                _ => {
                    if crc32(&b[..body_end]) != be32(b, body_end) {
                        bail!("CRC mismatch");
                    }
                }
            }
            Ok(Some((Frame { prefix: PREFIX_55AA, seq, cmd: command, payload: b[16..body_end].to_vec() }, start + total)))
        }
        _ => {
            if b.len() < 18 {
                return Ok(None);
            }
            let (seq, command, len) = (be32(b, 6), be32(b, 10), be32(b, 14) as usize);
            if !(28..=MAX_FRAME).contains(&len) {
                bail!("bad frame length {len}");
            }
            let total = 18 + len + 4;
            if b.len() < total {
                return Ok(None);
            }
            if be32(b, total - 4) != SUFFIX_6699 {
                bail!("bad frame suffix");
            }
            let FrameKey::Gcm(k) = key else { bail!("unexpected 6699 frame (protocol 3.5) for this version") };
            let iv = &b[18..30];
            let ct = &b[30..18 + len - 16];
            let tag = &b[18 + len - 16..18 + len];
            let pt = gcm_open(k, iv, &b[4..18], ct, tag)?;
            Ok(Some((Frame { prefix: PREFIX_6699, seq, cmd: command, payload: pt }, start + total)))
        }
    }
}

/// Split an optional leading return code off a device→client payload.
pub fn split_retcode(version: Version, frame: &Frame) -> (Option<u32>, &[u8]) {
    let p = &frame.payload[..];
    if p.len() < 4 {
        return (None, p);
    }
    let rc = be32(p, 0);
    let has = if frame.cmd == cmd::SESS_KEY_NEG_RESP {
        // nonce(16) + hmac(32), encrypted (3.4: 64 bytes) or plain (3.5: 48 bytes).
        matches!(p.len(), 52 | 68)
    } else if version == Version::V34 && frame.prefix == PREFIX_55AA {
        // Pure AES-ECB ciphertext: always a multiple of 16 without the code.
        p.len() % 16 == 4
    } else {
        rc & 0xFFFF_FF00 == 0
    };
    if has {
        (Some(rc), &p[4..])
    } else {
        (None, p)
    }
}

// ------------------------------------------------------------------ session codec

/// Per-connection codec: knows the version, keys and sequence numbers.
pub struct Codec {
    pub version: Version,
    pub local_key: [u8; 16],
    /// Negotiated key (3.4/3.5); `None` until negotiation finishes.
    pub session_key: Option<[u8; 16]>,
    pub seq: u32,
}

/// Local keys are 16 ASCII characters.
pub fn parse_local_key(s: &str) -> Result<[u8; 16]> {
    let b = s.as_bytes();
    if b.len() != 16 {
        bail!("local_key must be exactly 16 characters (got {})", b.len());
    }
    let mut k = [0u8; 16];
    k.copy_from_slice(b);
    Ok(k)
}

impl Codec {
    pub fn new(version: Version, local_key: [u8; 16]) -> Self {
        Self { version, local_key, session_key: None, seq: 0 }
    }

    /// Key used for the current message: session key once negotiated.
    pub fn key(&self) -> [u8; 16] {
        self.session_key.unwrap_or(self.local_key)
    }

    pub fn frame_key(&self) -> FrameKeyOwned {
        match self.version {
            Version::V31 | Version::V33 => FrameKeyOwned::Crc,
            Version::V34 => FrameKeyOwned::Hmac(self.key()),
            Version::V35 => FrameKeyOwned::Gcm(self.key()),
        }
    }

    /// Encode an outgoing client→device message (payload is the plaintext JSON
    /// or raw negotiation bytes). `iv` is only used by 3.5.
    pub fn encode_with(&mut self, command: u32, payload: &[u8], iv: &[u8; 12]) -> Vec<u8> {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        encode_payload(self.version, &self.local_key, &self.key(), seq, command, payload, None, iv)
    }

    pub fn encode(&mut self, command: u32, payload: &[u8]) -> Vec<u8> {
        let iv: [u8; 12] = rand::random();
        self.encode_with(command, payload, &iv)
    }

    pub fn decode_frame(&self, buf: &[u8]) -> Result<Option<(Frame, usize)>> {
        let fk = self.frame_key();
        decode_frame(buf, fk.as_ref())
    }

    /// Decrypt a device→client frame into `(retcode, plaintext)`.
    pub fn decrypt(&self, frame: &Frame) -> Result<(Option<u32>, Vec<u8>)> {
        let (rc, p) = split_retcode(self.version, frame);
        Ok((rc, decrypt_payload(self.version, &self.local_key, &self.key(), frame.cmd, p)?))
    }
}

#[derive(Clone, Copy)]
pub enum FrameKeyOwned {
    Crc,
    Hmac([u8; 16]),
    Gcm([u8; 16]),
}

impl FrameKeyOwned {
    pub fn as_ref(&self) -> FrameKey<'_> {
        match self {
            Self::Crc => FrameKey::Crc,
            Self::Hmac(k) => FrameKey::Hmac(k),
            Self::Gcm(k) => FrameKey::Gcm(k),
        }
    }
}

/// Wrap a plaintext payload for the wire. `key` is the session key (3.4/3.5)
/// or the local key. `retcode` is prepended for device→client frames.
#[allow(clippy::too_many_arguments)]
pub fn encode_payload(
    version: Version,
    local_key: &[u8; 16],
    key: &[u8; 16],
    seq: u32,
    command: u32,
    payload: &[u8],
    retcode: Option<u32>,
    iv: &[u8; 12],
) -> Vec<u8> {
    let header = !NO_HEADER_CMDS.contains(&command);
    let mut body = retcode.map(|r| r.to_be_bytes().to_vec()).unwrap_or_default();
    match version {
        Version::V31 => {
            if command == cmd::CONTROL || (retcode.is_some() && command == cmd::STATUS) {
                let b64 = base64::engine::general_purpose::STANDARD.encode(ecb_encrypt(local_key, payload, true));
                let mut pre = b"data=".to_vec();
                pre.extend_from_slice(b64.as_bytes());
                pre.extend_from_slice(b"||lpv=3.1||");
                pre.extend_from_slice(local_key);
                let md = hex::encode(Md5::digest(&pre));
                body.extend_from_slice(b"3.1");
                body.extend_from_slice(&md.as_bytes()[8..24]);
                body.extend_from_slice(b64.as_bytes());
            } else {
                body.extend_from_slice(payload);
            }
            encode_55aa(seq, command, &body, None)
        }
        Version::V33 => {
            if header {
                body.extend_from_slice(&version.header());
            }
            body.extend_from_slice(&ecb_encrypt(local_key, payload, true));
            encode_55aa(seq, command, &body, None)
        }
        Version::V34 => {
            let mut pt = vec![];
            if header {
                pt.extend_from_slice(&version.header());
            }
            pt.extend_from_slice(payload);
            body.extend_from_slice(&ecb_encrypt(key, &pt, true));
            encode_55aa(seq, command, &body, Some(key))
        }
        Version::V35 => {
            if header {
                body.extend_from_slice(&version.header());
            }
            body.extend_from_slice(payload);
            encode_6699(seq, command, &body, key, iv)
        }
    }
}

/// Inverse of [`encode_payload`] (after the return code was split off).
pub fn decrypt_payload(version: Version, local_key: &[u8; 16], key: &[u8; 16], command: u32, p: &[u8]) -> Result<Vec<u8>> {
    let strip = |v: &[u8]| -> Vec<u8> {
        if v.len() >= 15 && v.starts_with(version.as_str().as_bytes()) && !v.starts_with(b"{") {
            v[15..].to_vec()
        } else {
            v.to_vec()
        }
    };
    Ok(match version {
        Version::V31 => {
            if p.starts_with(b"3.1") && p.len() >= 19 {
                let b64 = &p[19..];
                let raw = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| anyhow!("bad base64 in 3.1 payload: {e}"))?;
                ecb_decrypt(local_key, &raw)?
            } else {
                p.to_vec()
            }
        }
        Version::V33 => {
            let p = strip(p);
            let plain_json = p.starts_with(b"{") && serde_json::from_slice::<Value>(&p).is_ok();
            if p.is_empty() || plain_json || p.len() % 16 != 0 {
                // Plain text (errors such as "data format error") or empty ack.
                p
            } else {
                ecb_decrypt(local_key, &p)?
            }
        }
        Version::V34 => {
            if p.is_empty() {
                return Ok(vec![]);
            }
            let pt = ecb_decrypt(key, p)?;
            if command == cmd::SESS_KEY_NEG_RESP {
                pt
            } else {
                strip(&pt)
            }
        }
        Version::V35 => {
            if command == cmd::SESS_KEY_NEG_RESP {
                p.to_vec()
            } else {
                strip(p)
            }
        }
    })
}

// ------------------------------------------------------------------ session key

/// 3.4/3.5 session key from both nonces.
pub fn session_key(version: Version, local_key: &[u8; 16], local_nonce: &[u8; 16], remote_nonce: &[u8; 16]) -> [u8; 16] {
    let mut x = [0u8; 16];
    for i in 0..16 {
        x[i] = local_nonce[i] ^ remote_nonce[i];
    }
    let out = match version {
        Version::V35 => {
            let mut iv = [0u8; 12];
            iv.copy_from_slice(&local_nonce[..12]);
            gcm_seal(local_key, &iv, &[], &x)[..16].to_vec()
        }
        _ => ecb_encrypt(local_key, &x, false),
    };
    let mut k = [0u8; 16];
    k.copy_from_slice(&out[..16]);
    k
}

/// Client side: validate the device's `SESS_KEY_NEG_RESP` plaintext and return
/// the device nonce.
pub fn check_neg_resp(local_key: &[u8; 16], local_nonce: &[u8; 16], payload: &[u8]) -> Result<[u8; 16]> {
    if payload.len() < 48 {
        bail!("session negotiation: short response ({} bytes)", payload.len());
    }
    if hmac_sha256(local_key, local_nonce) != payload[16..48] {
        bail!("session negotiation: HMAC mismatch (wrong local key?)");
    }
    let mut rn = [0u8; 16];
    rn.copy_from_slice(&payload[..16]);
    Ok(rn)
}

// ------------------------------------------------------------------ JSON payloads

/// Message flavours (tinytuya's `device22` and `v3.4` dialects).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// 3.1/3.3 default ("type_0a").
    Default,
    /// 3.3 devices with 22-character ids: DP_QUERY via CONTROL_NEW with null dps.
    Device22,
    /// 3.4/3.5.
    New,
}

impl Dialect {
    pub fn for_version(v: Version) -> Self {
        if v.needs_session() {
            Self::New
        } else {
            Self::Default
        }
    }
}

/// `(command, json)` for a status query. `dps` (device22 only) lists DPs to ask for.
pub fn query_payload(dialect: Dialect, dev_id: &str, t: u64, dps: &[String]) -> (u32, Value) {
    match dialect {
        Dialect::Default => (cmd::DP_QUERY, json!({"gwId": dev_id, "devId": dev_id, "uid": dev_id, "t": t.to_string()})),
        Dialect::Device22 => {
            let m: Map<String, Value> = dps.iter().map(|d| (d.clone(), Value::Null)).collect();
            (cmd::CONTROL_NEW, json!({"devId": dev_id, "uid": dev_id, "t": t.to_string(), "dps": m}))
        }
        Dialect::New => (cmd::DP_QUERY_NEW, json!({})),
    }
}

pub fn control_payload(dialect: Dialect, dev_id: &str, t: u64, dps: &Map<String, Value>) -> (u32, Value) {
    match dialect {
        Dialect::Default | Dialect::Device22 => (cmd::CONTROL, json!({"devId": dev_id, "uid": dev_id, "t": t.to_string(), "dps": dps})),
        Dialect::New => (cmd::CONTROL_NEW, json!({"protocol": 5, "t": t, "data": {"dps": dps}})),
    }
}

pub fn heartbeat_payload(dialect: Dialect, dev_id: &str) -> (u32, Value) {
    match dialect {
        Dialect::New => (cmd::HEART_BEAT, json!({})),
        _ => (cmd::HEART_BEAT, json!({"gwId": dev_id, "devId": dev_id})),
    }
}

/// What a decrypted device payload says.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Empty,
    Dps(Map<String, Value>),
    /// JSON without dps (e.g. heartbeat reply).
    Json(Value),
    /// Non-JSON text, e.g. "json obj data unvalid" (device22 hint).
    Text(String),
}

pub fn parse_reply(pt: &[u8]) -> Reply {
    let trimmed: &[u8] = {
        let mut end = pt.len();
        while end > 0 && (pt[end - 1] == 0 || pt[end - 1].is_ascii_whitespace()) {
            end -= 1;
        }
        &pt[..end]
    };
    if trimmed.is_empty() {
        return Reply::Empty;
    }
    match serde_json::from_slice::<Value>(trimmed) {
        Ok(v) => {
            let dps = v.get("dps").or_else(|| v.get("data").and_then(|d| d.get("dps")));
            match dps.and_then(Value::as_object) {
                Some(m) => Reply::Dps(m.clone()),
                None => Reply::Json(v),
            }
        }
        Err(_) => Reply::Text(String::from_utf8_lossy(trimmed).into_owned()),
    }
}

// ------------------------------------------------------------------ discovery

/// A device announced via UDP broadcast.
#[derive(Debug, Clone, PartialEq)]
pub struct Announcement {
    pub id: String,
    pub ip: String,
    pub version: String,
    pub product_key: Option<String>,
}

/// Active discovery probe: 3.5 GCM frame (udp key), cmd 0x25, to UDP 7000.
pub fn discovery_probe(our_ip: &str, iv: &[u8; 12]) -> Vec<u8> {
    let payload = json!({"from": "app", "ip": our_ip}).to_string();
    encode_6699(0, cmd::REQ_DEVINFO, payload.as_bytes(), &udp_key(), iv)
}

/// Decode a discovery datagram (ports 6666/6667/7000). `Ok(None)` for packets
/// that are not device announcements (our own or other apps' probes).
pub fn decode_discovery(data: &[u8]) -> Result<Option<Announcement>> {
    let key = udp_key();
    let (command, json_bytes): (Option<u32>, Vec<u8>) = if data.len() >= 4 && be32(data, 0) == PREFIX_6699 {
        let (f, _) = decode_frame(data, FrameKey::Gcm(&key))?.ok_or_else(|| anyhow!("truncated datagram"))?;
        let (_, p) = split_retcode(Version::V35, &f);
        (Some(f.cmd), p.to_vec())
    } else if data.len() >= 4 && be32(data, 0) == PREFIX_55AA {
        let (f, _) = decode_frame(data, FrameKey::Crc)?.ok_or_else(|| anyhow!("truncated datagram"))?;
        let (_, p) = split_retcode(Version::V33, &f);
        (Some(f.cmd), if p.starts_with(b"{") { p.to_vec() } else { ecb_decrypt(&key, p)? })
    } else {
        (None, ecb_decrypt(&key, data)?)
    };
    if command == Some(cmd::REQ_DEVINFO) {
        return Ok(None);
    }
    let Reply::Json(v) = parse_reply(&json_bytes) else { bail!("discovery payload is not a JSON object") };
    if v.get("from").is_some() && v.get("gwId").is_none() {
        return Ok(None);
    }
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    Ok(Some(Announcement {
        id: s("gwId").or_else(|| s("devId")).ok_or_else(|| anyhow!("discovery payload without gwId"))?,
        ip: s("ip").ok_or_else(|| anyhow!("discovery payload without ip"))?,
        version: s("version").unwrap_or_else(|| "3.1".into()),
        product_key: s("productKey"),
    }))
}
