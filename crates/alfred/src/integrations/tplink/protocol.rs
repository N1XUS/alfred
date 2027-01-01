//! TP-Link local transports (python-kasa `xortransport` / `klaptransport` /
//! `aestransport`): every transport takes a JSON request and returns the
//! device's JSON reply.
//!
//! * XOR "autokey" — legacy Kasa, TCP 9999, 4-byte length prefix.
//! * KLAP v1/v2 — newer Kasa firmware and most Tapo: `/app/handshake1`,
//!   `/app/handshake2`, `/app/request?seq=N` (AES-CBC + SHA-256 signature).
//! * AES securePassthrough — older Tapo firmware: RSA handshake on `/app`,
//!   `login_device`, then AES-wrapped requests with `?token=`.

use super::rsa::RsaKey;
use crate::integrations::wifi_common::{aes128_cbc_decrypt, aes128_cbc_encrypt};
use anyhow::{anyhow, bail, Context as _, Result};
use base64::Engine;
use md5::Md5;
use once_cell::sync::{Lazy, OnceCell};
use rand::RngCore;
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const TIMEOUT: Duration = Duration::from_secs(5);
static CLIENT: Lazy<reqwest::Client> =
    Lazy::new(|| crate::integrations::http_client(reqwest::Client::builder().timeout(TIMEOUT).connect_timeout(Duration::from_secs(4)), Some(TIMEOUT)));
static B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

// ---------------------------------------------------------------- XOR

/// XOR autokey cipher (initial key 171, key = last ciphertext byte).
pub fn xor_encrypt(p: &[u8]) -> Vec<u8> {
    let mut k = 171u8;
    p.iter()
        .map(|b| {
            k ^= b;
            k
        })
        .collect()
}

pub fn xor_decrypt(c: &[u8]) -> Vec<u8> {
    let mut k = 171u8;
    c.iter()
        .map(|b| {
            let p = k ^ b;
            k = *b;
            p
        })
        .collect()
}

/// One request over a fresh TCP connection (the plugs close idle sockets anyway).
pub async fn xor_query(addr: &str, req: &Value) -> Result<Value> {
    let io = async {
        let mut s = tokio::net::TcpStream::connect(addr).await?;
        let body = xor_encrypt(req.to_string().as_bytes());
        let mut frame = (body.len() as u32).to_be_bytes().to_vec();
        frame.extend(body);
        s.write_all(&frame).await?;
        let len = s.read_u32().await? as usize;
        if len > 1 << 20 {
            return Err(std::io::Error::other("oversized reply"));
        }
        let mut buf = vec![0u8; len];
        s.read_exact(&mut buf).await?;
        Ok::<_, std::io::Error>(buf)
    };
    let buf = tokio::time::timeout(TIMEOUT, io).await.map_err(|_| anyhow!("{addr}: timed out"))?.map_err(|e| anyhow!("{addr}: {e}"))?;
    serde_json::from_slice(&xor_decrypt(&buf)).map_err(|e| anyhow!("invalid reply from {addr}: {e}"))
}

// ---------------------------------------------------------------- credentials

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Creds {
    pub user: String,
    pub pass: String,
}

/// The user's credentials, then the fallbacks python-kasa tries: blank,
/// the Kasa setup default and the Tapo default.
pub fn candidates(user: Option<String>, pass: Option<String>) -> Vec<Creds> {
    let mut v: Vec<Creds> = vec![];
    if user.is_some() || pass.is_some() {
        v.push(Creds { user: user.unwrap_or_default(), pass: pass.unwrap_or_default() });
    }
    for c in
        [Creds::default(), Creds { user: "kasa@tp-link.net".into(), pass: "kasaSetup".into() }, Creds { user: "test@tp-link.net".into(), pass: "test".into() }]
    {
        if !v.contains(&c) {
            v.push(c);
        }
    }
    v
}

// ---------------------------------------------------------------- KLAP

fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

pub fn klap_auth_hash(v2: bool, c: &Creds) -> Vec<u8> {
    if v2 {
        sha256(&[&Sha1::digest(c.user.as_bytes()), &Sha1::digest(c.pass.as_bytes())]).to_vec()
    } else {
        let (u, p) = (Md5::digest(c.user.as_bytes()), Md5::digest(c.pass.as_bytes()));
        Md5::digest([u.as_slice(), p.as_slice()].concat()).to_vec()
    }
}

/// The server hash expected in the handshake1 reply.
pub fn klap_hs1_hash(v2: bool, local: &[u8], remote: &[u8], auth: &[u8]) -> [u8; 32] {
    if v2 {
        sha256(&[local, remote, auth])
    } else {
        sha256(&[local, auth])
    }
}

/// The handshake2 body.
pub fn klap_hs2_payload(v2: bool, local: &[u8], remote: &[u8], auth: &[u8]) -> [u8; 32] {
    if v2 {
        sha256(&[remote, local, auth])
    } else {
        sha256(&[remote, auth])
    }
}

/// Per-session KLAP cipher state.
#[derive(Debug, Clone)]
pub struct KlapSession {
    key: [u8; 16],
    iv: [u8; 12],
    sig: [u8; 28],
    pub seq: i32,
}

impl KlapSession {
    pub fn new(local: &[u8], remote: &[u8], auth: &[u8]) -> Self {
        let k = sha256(&[b"lsk", local, remote, auth]);
        let iv = sha256(&[b"iv", local, remote, auth]);
        let sig = sha256(&[b"ldk", local, remote, auth]);
        Self {
            key: k[..16].try_into().unwrap(),
            iv: iv[..12].try_into().unwrap(),
            sig: sig[..28].try_into().unwrap(),
            seq: i32::from_be_bytes(iv[28..].try_into().unwrap()),
        }
    }
    fn iv_seq(&self) -> [u8; 16] {
        let mut iv = [0u8; 16];
        iv[..12].copy_from_slice(&self.iv);
        iv[12..].copy_from_slice(&self.seq.to_be_bytes());
        iv
    }
    /// Bump the sequence and return `(sig(32) + ciphertext, seq)`.
    pub fn encrypt(&mut self, msg: &[u8]) -> (Vec<u8>, i32) {
        self.seq = self.seq.wrapping_add(1);
        let ct = aes128_cbc_encrypt(&self.key, &self.iv_seq(), msg);
        let mut out = sha256(&[&self.sig, &self.seq.to_be_bytes(), &ct]).to_vec();
        out.extend(ct);
        (out, self.seq)
    }
    /// Decrypt a reply (or request, on the device side) for the current seq.
    pub fn decrypt(&self, body: &[u8]) -> Result<Vec<u8>> {
        if body.len() < 48 {
            bail!("KLAP reply too short ({} bytes)", body.len());
        }
        aes128_cbc_decrypt(&self.key, &self.iv_seq(), &body[32..])
    }
    /// Verify the signature of a message produced by [`Self::encrypt`] at `seq` (device side).
    #[cfg(test)]
    pub fn verify(&self, seq: i32, body: &[u8]) -> bool {
        body.len() >= 32 && sha256(&[&self.sig, &seq.to_be_bytes(), &body[32..]])[..] == body[..32]
    }
}

// ---------------------------------------------------------------- AES (securePassthrough)

#[derive(Debug, Clone)]
pub struct AesSession {
    pub key: [u8; 16],
    pub iv: [u8; 16],
}

impl AesSession {
    pub fn from_key_iv(b: &[u8]) -> Result<Self> {
        if b.len() < 32 {
            bail!("handshake key is {} bytes, expected 32", b.len());
        }
        Ok(Self { key: b[..16].try_into()?, iv: b[16..32].try_into()? })
    }
    pub fn encrypt(&self, msg: &[u8]) -> String {
        B64.encode(aes128_cbc_encrypt(&self.key, &self.iv, msg))
    }
    pub fn decrypt(&self, b64: &str) -> Result<Vec<u8>> {
        aes128_cbc_decrypt(&self.key, &self.iv, &B64.decode(b64.trim())?)
    }
}

pub fn b64(s: &[u8]) -> String {
    B64.encode(s)
}

pub fn b64_decode_str(s: &str) -> Option<String> {
    B64.decode(s).ok().and_then(|b| String::from_utf8(b).ok())
}

fn sha1_hex(s: &str) -> String {
    hex::encode(Sha1::digest(s.as_bytes()))
}

/// Shared RSA key (generated once, off the async runtime).
pub async fn rsa_key() -> Result<Arc<RsaKey>> {
    static KEY: OnceCell<Arc<RsaKey>> = OnceCell::new();
    if let Some(k) = KEY.get() {
        return Ok(k.clone());
    }
    let k = tokio::task::spawn_blocking(|| Arc::new(RsaKey::generate(1024))).await?;
    Ok(KEY.get_or_init(|| k).clone())
}

// ---------------------------------------------------------------- HTTP

struct Reply {
    status: u16,
    body: Vec<u8>,
    cookie: Option<String>,
    timeout: Option<u64>,
}

async fn post(url: &str, body: Vec<u8>, cookie: Option<&str>, json: bool) -> Result<Reply> {
    let mut rb = CLIENT.post(url).body(body);
    if let Some(c) = cookie {
        rb = rb.header(reqwest::header::COOKIE, c);
    }
    if json {
        rb = rb.header(reqwest::header::CONTENT_TYPE, "application/json");
    }
    let resp = rb.send().await.map_err(|e| anyhow!("{url}: {e}"))?;
    let (mut ck, mut timeout) = (None, None);
    for h in resp.headers().get_all(reqwest::header::SET_COOKIE) {
        for part in h.to_str().unwrap_or_default().split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                match k {
                    "TP_SESSIONID" | "SESSIONID" => ck = Some(format!("{k}={v}")),
                    "TIMEOUT" => timeout = v.parse().ok(),
                    _ => {}
                }
            }
        }
    }
    let status = resp.status().as_u16();
    let body = resp.bytes().await.map_err(|e| anyhow!("{url}: {e}"))?.to_vec();
    Ok(Reply { status, body, cookie: ck, timeout })
}

pub(super) fn expiry(timeout: Option<u64>) -> Instant {
    // Renew 20 min before the device's session timeout (default and most 24 h: the
    // number is the device's, and a huge one would overflow the clock).
    Instant::now() + Duration::from_secs(timeout.unwrap_or(86400).min(86400).saturating_sub(1200).max(60))
}

// ---------------------------------------------------------------- transport

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proto {
    Xor,
    Klap,
    Aes,
}

impl Proto {
    pub fn as_str(self) -> &'static str {
        match self {
            Proto::Xor => "xor",
            Proto::Klap => "klap",
            Proto::Aes => "aes",
        }
    }
}

enum Session {
    None,
    Klap { s: KlapSession, cookie: Option<String>, until: Instant },
    Aes { s: AesSession, cookie: Option<String>, token: String, until: Instant },
}

/// One device connection: serialises requests and re-handshakes as needed.
pub struct Transport {
    pub proto: Proto,
    /// `ip:port` — XOR TCP port or the HTTP port.
    pub addr: String,
    creds: Vec<Creds>,
    /// Credentials (and KLAP version) that worked last time.
    good: parking_lot::Mutex<Option<(Creds, bool)>>,
    session: tokio::sync::Mutex<Session>,
}

impl Transport {
    pub fn new(proto: Proto, addr: String, creds: Vec<Creds>) -> Self {
        Self { proto, addr, creds, good: Default::default(), session: tokio::sync::Mutex::new(Session::None) }
    }

    /// Detect the protocol: XOR on `xor_addr` (unless skipped), then KLAP on `http_addr`.
    /// Never AES: whatever answers there would get the account password, and answering
    /// "no KLAP here" is all it takes to ask for it.
    pub async fn detect(xor_addr: Option<String>, http_addr: String, creds: Vec<Creds>) -> Result<Self> {
        if let Some(x) = xor_addr {
            match xor_query(&x, &json!({"system": {"get_sysinfo": {}}})).await {
                Ok(v) if v.pointer("/system/get_sysinfo").is_some() => return Ok(Self::new(Proto::Xor, x, creds)),
                Ok(_) => {}
                Err(e) => tracing::debug!("tplink {x}: no XOR protocol: {e:#}"),
            }
        }
        let t = Self::new(Proto::Klap, http_addr, creds);
        let Some(sess) = t.klap_handshake().await? else {
            bail!(
                "no KLAP sign-in there. A Tapo device with old firmware needs its firmware updated, or the protocol \"aes\": \
                 it then receives your TP-Link password, so choose that only for a device you know"
            )
        };
        *t.session.lock().await = sess;
        Ok(t)
    }

    /// Establish the session now (setup fails fast on bad credentials).
    pub async fn connect(&self) -> Result<()> {
        let mut s = self.session.lock().await;
        if matches!(*s, Session::None) {
            *s = match self.proto {
                Proto::Xor => return Ok(()),
                Proto::Klap => self.klap_handshake().await?.ok_or_else(|| anyhow!("{}: device does not speak KLAP", self.addr))?,
                Proto::Aes => self.aes_handshake().await?,
            };
        }
        Ok(())
    }

    pub async fn query(&self, req: &Value) -> Result<Value> {
        if self.proto == Proto::Xor {
            return xor_query(&self.addr, req).await;
        }
        let mut s = self.session.lock().await;
        let mut last = anyhow!("no attempt");
        for _ in 0..2 {
            let expired = match &*s {
                Session::None => true,
                Session::Klap { until, .. } | Session::Aes { until, .. } => Instant::now() >= *until,
            };
            if expired {
                *s = match self.proto {
                    Proto::Klap => self.klap_handshake().await?.ok_or_else(|| anyhow!("{}: KLAP handshake rejected", self.addr))?,
                    _ => self.aes_handshake().await?,
                };
            }
            let r = match &mut *s {
                Session::Klap { s: ks, cookie, .. } => self.klap_request(ks, cookie.as_deref(), req).await,
                Session::Aes { s: a, cookie, token, .. } => {
                    aes_passthrough(&format!("http://{}/app?token={token}", self.addr), a, cookie.as_deref(), req).await
                }
                Session::None => unreachable!(),
            };
            match r {
                Ok(v) => return Ok(v),
                Err(e) => {
                    // Session rejected / expired / device rebooted: re-handshake once.
                    *s = Session::None;
                    last = e;
                }
            }
        }
        Err(last)
    }

    /// `Ok(None)` when the endpoint is not KLAP (e.g. 404 on AES-only firmware).
    async fn klap_handshake(&self) -> Result<Option<Session>> {
        let mut local = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut local);
        let base = format!("http://{}/app", self.addr);
        let r = post(&format!("{base}/handshake1"), local.to_vec(), None, false).await?;
        if r.status != 200 || r.body.len() != 48 {
            return Ok(None);
        }
        let (remote, server_hash) = r.body.split_at(16);
        let mut tries: Vec<(Creds, bool)> = self.good.lock().clone().into_iter().collect();
        tries.extend(self.creds.iter().flat_map(|c| [(c.clone(), true), (c.clone(), false)]));
        let Some((creds, v2, auth)) = tries.into_iter().find_map(|(c, v2)| {
            let auth = klap_auth_hash(v2, &c);
            (klap_hs1_hash(v2, &local, remote, &auth) == server_hash).then_some((c, v2, auth))
        }) else {
            bail!("{}: authentication failed (check the TP-Link account e-mail / password)", self.addr)
        };
        let cookie = r.cookie;
        let r2 = post(&format!("{base}/handshake2"), klap_hs2_payload(v2, &local, remote, &auth).to_vec(), cookie.as_deref(), false).await?;
        if r2.status != 200 {
            bail!("{}: KLAP handshake2 failed (HTTP {})", self.addr, r2.status);
        }
        if self.creds.first() != Some(&creds) {
            tracing::debug!("tplink {}: authenticated with fallback credentials", self.addr);
        }
        *self.good.lock() = Some((creds, v2));
        Ok(Some(Session::Klap { s: KlapSession::new(&local, remote, &auth), cookie, until: expiry(r.timeout) }))
    }

    async fn klap_request(&self, s: &mut KlapSession, cookie: Option<&str>, req: &Value) -> Result<Value> {
        let (body, seq) = s.encrypt(req.to_string().as_bytes());
        let r = post(&format!("http://{}/app/request?seq={seq}", self.addr), body, cookie, false).await?;
        if r.status != 200 {
            bail!("{}: KLAP request failed (HTTP {})", self.addr, r.status);
        }
        serde_json::from_slice(&s.decrypt(&r.body)?).context("KLAP reply is not JSON")
    }

    async fn aes_handshake(&self) -> Result<Session> {
        let key = rsa_key().await?;
        let url = format!("http://{}/app", self.addr);
        let r =
            post(&url, json!({"method": "handshake", "params": {"key": key.public_pem(), "requestTimeMils": 0}}).to_string().into_bytes(), None, true).await?;
        if r.status != 200 {
            bail!("{}: neither KLAP nor AES handshake accepted (HTTP {})", self.addr, r.status);
        }
        let v: Value = serde_json::from_slice(&r.body).context("AES handshake reply")?;
        let k = v.pointer("/result/key").and_then(Value::as_str).ok_or_else(|| anyhow!("{}: AES handshake error {}", self.addr, v["error_code"]))?;
        let s = AesSession::from_key_iv(&key.decrypt(&B64.decode(k)?)?)?;
        // What worked before, nothing else; at first the hashed form, then the password itself.
        let good = self.good.lock().clone();
        let tries: Vec<(Creds, bool)> = match good {
            Some(g) => vec![g],
            None => [true, false].into_iter().flat_map(|v2| self.creds.iter().map(move |c| (c.clone(), v2))).collect(),
        };
        for (c, v2) in tries {
            let mut p = json!({"username": b64(sha1_hex(&c.user).as_bytes())});
            if v2 {
                p["password2"] = json!(b64(sha1_hex(&c.pass).as_bytes()));
            } else {
                p["password"] = json!(b64(c.pass.as_bytes()));
            }
            let req = json!({"method": "login_device", "params": p, "request_time_milis": now_ms()});
            let resp = aes_passthrough(&url, &s, r.cookie.as_deref(), &req).await?;
            if let Some(token) = resp.pointer("/result/token").and_then(Value::as_str) {
                *self.good.lock() = Some((c, v2));
                return Ok(Session::Aes { s, cookie: r.cookie, token: token.into(), until: expiry(r.timeout) });
            }
        }
        bail!("{}: authentication failed (check the TP-Link account e-mail / password)", self.addr)
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or_default()
}

async fn aes_passthrough(url: &str, s: &AesSession, cookie: Option<&str>, req: &Value) -> Result<Value> {
    let body = json!({"method": "securePassthrough", "params": {"request": s.encrypt(req.to_string().as_bytes())}});
    let r = post(url, body.to_string().into_bytes(), cookie, true).await?;
    if r.status != 200 {
        bail!("securePassthrough failed (HTTP {})", r.status);
    }
    let v: Value = serde_json::from_slice(&r.body).context("securePassthrough reply")?;
    let inner = v.pointer("/result/response").and_then(Value::as_str).ok_or_else(|| anyhow!("securePassthrough error {}", v["error_code"]))?;
    serde_json::from_slice(&s.decrypt(inner)?).context("securePassthrough payload is not JSON")
}
