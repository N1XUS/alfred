//! End-to-end encryption between the phone app and the hub (docs/mobile-api.md › Crypto).
//!
//! - Key agreement: X25519 between the hub's static key (`hub_pub` in the pairing QR) and the
//!   phone's static key (`phone_pub` sent at registration).
//! - Key derivation: HKDF-SHA256(ikm = shared secret, salt = [`SALT`], info = one of the
//!   `INFO_*` labels) → 32-byte key. One key per direction (+ one for push payloads).
//! - Sealing: ChaCha20-Poly1305, 12-byte random nonce, wire form `nonce ‖ ciphertext ‖ tag`
//!   (CryptoKit's `ChaChaPoly.SealedBox.combined`), base64 (standard, padded).
//! - AAD binds the envelope to its webhook and message type (see [`aad`]).

use anyhow::{anyhow, bail, Result};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use rand::RngCore;

/// HKDF salt (ASCII).
pub const SALT: &[u8] = b"alfred-mobile-v1";
/// Phone → hub (webhook request bodies).
pub const INFO_PHONE_TO_HUB: &[u8] = b"alfred phone-to-hub";
/// Hub → phone (webhook responses).
pub const INFO_HUB_TO_PHONE: &[u8] = b"alfred hub-to-phone";
/// Hub → phone push payloads (`alfred_enc`).
pub const INFO_PUSH: &[u8] = b"alfred push";
pub const NONCE_LEN: usize = 12;
pub const TAG_LEN: usize = 16;

/// The hub's static X25519 key pair.
#[derive(Clone)]
pub struct HubKey {
    secret: [u8; 32],
}

impl HubKey {
    pub fn generate() -> Self {
        let mut s = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut s);
        HubKey { secret: s }
    }
    pub fn from_bytes(secret: [u8; 32]) -> Self {
        HubKey { secret }
    }
    pub fn secret_bytes(&self) -> [u8; 32] {
        self.secret
    }
    pub fn public(&self) -> [u8; 32] {
        x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(self.secret)).to_bytes()
    }
    /// `hub_pub` as shown in the QR (base64url, no padding).
    pub fn public_b64(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.public())
    }
    /// The three session keys shared with a phone.
    pub fn keys_for(&self, phone_pub: &[u8; 32]) -> Result<Keys> {
        derive(&self.secret, phone_pub)
    }
}

/// Keys derived for one (hub, phone) pair.
#[derive(Clone, PartialEq, Debug)]
pub struct Keys {
    pub phone_to_hub: [u8; 32],
    pub hub_to_phone: [u8; 32],
    pub push: [u8; 32],
}

/// X25519(our_secret, their_pub) → HKDF keys. Either side computes the same keys.
pub fn derive(our_secret: &[u8; 32], their_pub: &[u8; 32]) -> Result<Keys> {
    let shared = x25519_dalek::StaticSecret::from(*our_secret).diffie_hellman(&x25519_dalek::PublicKey::from(*their_pub));
    if !shared.was_contributory() {
        bail!("invalid public key");
    }
    let hk = hkdf::Hkdf::<sha2::Sha256>::new(Some(SALT), shared.as_bytes());
    let key = |info: &[u8]| -> Result<[u8; 32]> {
        let mut k = [0u8; 32];
        hk.expand(info, &mut k).map_err(|_| anyhow!("hkdf"))?;
        Ok(k)
    };
    Ok(Keys { phone_to_hub: key(INFO_PHONE_TO_HUB)?, hub_to_phone: key(INFO_HUB_TO_PHONE)?, push: key(INFO_PUSH)? })
}

/// AAD of a webhook request (`<webhook_id>:<type>`), its response (`…:response`) or a push (`push:<device_id>`).
pub fn aad(webhook_id: &str, ty: &str, response: bool) -> Vec<u8> {
    let mut s = format!("{webhook_id}:{ty}");
    if response {
        s.push_str(":response");
    }
    s.into_bytes()
}

pub fn push_aad(device_id: &str) -> Vec<u8> {
    format!("push:{device_id}").into_bytes()
}

/// Seal with a given nonce (test vectors); use [`seal`] otherwise.
pub fn seal_with_nonce(key: &[u8; 32], nonce: &[u8; NONCE_LEN], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let c = ChaCha20Poly1305::new(Key::from_slice(key));
    let ct = c.encrypt(Nonce::from_slice(nonce), Payload { msg: plaintext, aad }).expect("chacha20poly1305 encrypt");
    let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&ct);
    out
}

/// `nonce ‖ ciphertext ‖ tag` with a fresh random nonce.
pub fn seal(key: &[u8; 32], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let mut n = [0u8; NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut n);
    seal_with_nonce(key, &n, aad, plaintext)
}

pub fn open(key: &[u8; 32], aad: &[u8], combined: &[u8]) -> Result<Vec<u8>> {
    if combined.len() < NONCE_LEN + TAG_LEN {
        bail!("ciphertext too short");
    }
    let (n, ct) = combined.split_at(NONCE_LEN);
    ChaCha20Poly1305::new(Key::from_slice(key)).decrypt(Nonce::from_slice(n), Payload { msg: ct, aad }).map_err(|_| anyhow!("decryption failed"))
}

pub fn seal_b64(key: &[u8; 32], aad: &[u8], plaintext: &[u8]) -> String {
    STANDARD.encode(seal(key, aad, plaintext))
}

pub fn open_b64(key: &[u8; 32], aad: &[u8], data: &str) -> Result<Vec<u8>> {
    let raw = STANDARD.decode(data.trim()).map_err(|_| anyhow!("data is not base64"))?;
    open(key, aad, &raw)
}

/// A 32-byte X25519 public key from base64url (padded or not) or standard base64.
pub fn parse_pub(s: &str) -> Result<[u8; 32]> {
    let t = s.trim().trim_end_matches('=');
    let raw =
        URL_SAFE_NO_PAD.decode(t).or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(t)).map_err(|_| anyhow!("public key is not base64"))?;
    raw.try_into().map_err(|_| anyhow!("public key must be 32 bytes"))
}

/// `n` random bytes, base64url without padding.
pub fn random_id(n: usize) -> String {
    let mut b = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut b);
    URL_SAFE_NO_PAD.encode(b)
}
