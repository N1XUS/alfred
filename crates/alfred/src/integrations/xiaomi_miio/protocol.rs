//! miIO binary protocol (UDP 54321): 32-byte header, MD5 checksum over
//! header+token+payload, AES-128-CBC payload keyed from the device token.

use crate::integrations::wifi_common::{aes128_cbc_decrypt, aes128_cbc_encrypt};
use anyhow::{anyhow, bail, Result};
use md5::{Digest, Md5};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

pub const PORT: u16 = 54321;
pub const MAGIC: u16 = 0x2131;

/// Hello / handshake: magic, length 32, then 0xff everywhere else.
pub const HELLO: [u8; 32] = {
    let mut h = [0xffu8; 32];
    h[0] = 0x21;
    h[1] = 0x31;
    h[2] = 0x00;
    h[3] = 0x20;
    h
};

fn md5(parts: &[&[u8]]) -> [u8; 16] {
    let mut h = Md5::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// Parse a 32-hex-character token.
pub fn parse_token(s: &str) -> Result<[u8; 16]> {
    let s = s.trim();
    let b = hex::decode(s).map_err(|_| anyhow!("token must be 32 hexadecimal characters"))?;
    b.try_into().map_err(|_| anyhow!("token must be 32 hexadecimal characters (got {})", s.len()))
}

/// (key, iv) = (MD5(token), MD5(key ‖ token)).
pub fn key_iv(token: &[u8; 16]) -> ([u8; 16], [u8; 16]) {
    let key = md5(&[token]);
    (key, md5(&[&key, token]))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub length: u16,
    pub unknown: u32,
    pub device_id: u32,
    pub stamp: u32,
    pub checksum: [u8; 16],
}

pub fn parse_header(b: &[u8]) -> Result<Header> {
    if b.len() < 32 {
        bail!("short miIO packet ({} bytes)", b.len());
    }
    let u16_at = |i: usize| u16::from_be_bytes([b[i], b[i + 1]]);
    let u32_at = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    if u16_at(0) != MAGIC {
        bail!("bad miIO magic");
    }
    let length = u16_at(2);
    if (length as usize) < 32 || length as usize > b.len() {
        bail!("bad miIO length {length} (packet {} bytes)", b.len());
    }
    let mut checksum = [0u8; 16];
    checksum.copy_from_slice(&b[16..32]);
    Ok(Header { length, unknown: u32_at(4), device_id: u32_at(8), stamp: u32_at(12), checksum })
}

/// Encrypt `payload` and build a full packet.
pub fn encode(token: &[u8; 16], device_id: u32, stamp: u32, payload: &[u8]) -> Vec<u8> {
    let (key, iv) = key_iv(token);
    let ct = aes128_cbc_encrypt(&key, &iv, payload);
    let mut p = Vec::with_capacity(32 + ct.len());
    p.extend(MAGIC.to_be_bytes());
    p.extend(((32 + ct.len()) as u16).to_be_bytes());
    p.extend(0u32.to_be_bytes());
    p.extend(device_id.to_be_bytes());
    p.extend(stamp.to_be_bytes());
    let sum = md5(&[&p, token, &ct]);
    p.extend(sum);
    p.extend(ct);
    p
}

/// Verify the checksum and decrypt. Empty payload (hello reply) → empty vec.
pub fn decode(token: &[u8; 16], b: &[u8]) -> Result<(Header, Vec<u8>)> {
    let h = parse_header(b)?;
    let ct = &b[32..h.length as usize];
    if ct.is_empty() {
        return Ok((h, vec![]));
    }
    if md5(&[&b[..16], token, ct]) != h.checksum {
        bail!("checksum mismatch (wrong token?)");
    }
    let (key, iv) = key_iv(token);
    Ok((h, aes128_cbc_decrypt(&key, &iv, ct)?))
}

/// Parse a decrypted reply (devices may append NUL bytes).
pub fn parse_json(pt: &[u8]) -> Result<Value> {
    let end = pt.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    serde_json::from_slice(&pt[..end]).map_err(|e| anyhow!("invalid JSON from device: {e}"))
}

/// Token from a hello reply's checksum field (un-provisioned devices only;
/// provisioned ones return all 0xff / 0x00).
pub fn hello_token(h: &Header) -> Option<String> {
    (!h.checksum.iter().all(|b| *b == 0xff) && !h.checksum.iter().all(|b| *b == 0)).then(|| hex::encode(h.checksum))
}

struct Session {
    device_id: u32,
    stamp: u32,
    at: Instant,
}

struct Inner {
    sock: Option<UdpSocket>,
    session: Option<Session>,
    id: u32,
}

/// One device connection; requests are serialised.
pub struct Miio {
    pub addr: SocketAddr,
    token: [u8; 16],
    timeout: Duration,
    retries: u32,
    inner: tokio::sync::Mutex<Inner>,
}

/// python-miio's recoverable device errors (reused id / ack timeout).
const RECOVERABLE: [i64; 2] = [-30001, -9999];
/// Re-handshake after this much idle time.
const SESSION_MAX: Duration = Duration::from_secs(300);

impl Miio {
    pub fn new(addr: SocketAddr, token: [u8; 16], timeout: Duration) -> Self {
        let id = 1 + rand::random::<u32>() % 9000;
        Self { addr, token, timeout, retries: 3, inner: tokio::sync::Mutex::new(Inner { sock: None, session: None, id }) }
    }

    /// Device id from the last hello (None before the first exchange).
    pub async fn device_id(&self) -> Option<u32> {
        self.inner.lock().await.session.as_ref().map(|s| s.device_id)
    }

    async fn recv(sock: &UdpSocket, deadline: Instant, buf: &mut [u8]) -> Option<usize> {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, sock.recv(buf)).await {
            Ok(Ok(n)) => Some(n),
            _ => None,
        }
    }

    async fn hello(&self, inner: &mut Inner) -> Result<()> {
        if inner.sock.is_none() {
            let bind = if self.addr.ip().is_loopback() { "127.0.0.1:0" } else { "0.0.0.0:0" };
            let s = UdpSocket::bind(bind).await?;
            s.connect(self.addr).await?;
            inner.sock = Some(s);
        }
        let sock = inner.sock.as_ref().ok_or_else(|| anyhow!("no socket"))?;
        sock.send(&HELLO).await?;
        let deadline = Instant::now() + self.timeout;
        let mut buf = [0u8; 1024];
        while let Some(n) = Self::recv(sock, deadline, &mut buf).await {
            if let Ok(h) = parse_header(&buf[..n]) {
                inner.session = Some(Session { device_id: h.device_id, stamp: h.stamp, at: Instant::now() });
                return Ok(());
            }
        }
        bail!("no reply to miIO hello from {}", self.addr)
    }

    /// Send one command; returns `result`.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let mut inner = self.inner.lock().await;
        let mut hello_ok = false;
        let mut last = anyhow!("no attempt");
        for _ in 0..self.retries {
            if inner.session.as_ref().is_none_or(|s| s.at.elapsed() > SESSION_MAX) {
                if let Err(e) = self.hello(&mut inner).await {
                    last = e;
                    continue;
                }
            }
            hello_ok = true;
            inner.id = if inner.id >= 999_999 { 1 } else { inner.id + 1 };
            let id = inner.id;
            let Some(s) = inner.session.as_ref() else { continue };
            let stamp = s.stamp.wrapping_add(s.at.elapsed().as_secs() as u32 + 1);
            let pkt = encode(&self.token, s.device_id, stamp, json!({"id": id, "method": method, "params": params}).to_string().as_bytes());
            let Some(sock) = inner.sock.as_ref() else { continue };
            sock.send(&pkt).await?;
            let deadline = Instant::now() + self.timeout;
            let mut buf = vec![0u8; 8192];
            let mut reply = None;
            while let Some(n) = Self::recv(sock, deadline, &mut buf).await {
                let v = match decode(&self.token, &buf[..n]).and_then(|(_, pt)| parse_json(&pt)) {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::debug!("miio {}: {e:#}", self.addr);
                        continue;
                    }
                };
                if v["id"].as_u64() == Some(id as u64) {
                    reply = Some(v);
                    break;
                }
            }
            let Some(v) = reply else {
                // Timeout: skip ahead (python-miio) and re-handshake.
                inner.id += 100;
                inner.session = None;
                last = anyhow!("{} did not answer {method}", self.addr);
                continue;
            };
            if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
                let code = e["code"].as_i64().unwrap_or(0);
                if RECOVERABLE.contains(&code) {
                    inner.id += 100;
                    last = anyhow!("device error {e}");
                    continue;
                }
                bail!("device error for {method}: {}", e.get("message").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| e.to_string()));
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
        if hello_ok && last.to_string().contains("did not answer") {
            bail!("{} answers the miIO hello but not encrypted requests: the token is probably wrong", self.addr);
        }
        Err(last)
    }
}

/// Collect hello replies from `targets` for `wait`: (address, device id, token if exposed).
pub async fn scan_with(sock: &UdpSocket, targets: &[SocketAddr], wait: Duration) -> Vec<(SocketAddr, u32, Option<String>)> {
    let replies = crate::integrations::wifi_common::udp_collect(sock, targets, &HELLO, wait).await;
    let mut out: Vec<(SocketAddr, u32, Option<String>)> = vec![];
    for (a, b) in replies {
        // Skip our own hello (device id all ones) and repeats.
        let Ok(h) = parse_header(&b) else { continue };
        if h.device_id != 0xffff_ffff && !out.iter().any(|x| x.0 == a) {
            out.push((a, h.device_id, hello_token(&h)));
        }
    }
    out
}
