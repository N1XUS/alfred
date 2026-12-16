//! Two-factor sign-in: TOTP (RFC 6238, HMAC-SHA1, 6 digits, 30 s — what every
//! authenticator app supports) plus single-use recovery codes.

use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};

pub const PERIOD: u64 = 30;
pub const RECOVERY_CODES: usize = 10;

/// A user's enrolled authenticator (persisted with the user record).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Totp {
    /// Base32 (RFC 4648, no padding) shared secret.
    pub secret: String,
    /// sha256 (hex) of each unused recovery code.
    #[serde(default)]
    pub recovery: Vec<String>,
    /// Last accepted time step: a code is accepted once (no replay within its window).
    #[serde(default)]
    pub last_step: u64,
}

const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn base32_encode(data: &[u8]) -> String {
    let mut out = String::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for &b in data {
        buf = (buf << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            out.push(B32[((buf >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(B32[((buf << (5 - bits)) & 31) as usize] as char);
    }
    out
}

pub fn base32_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = vec![];
    let (mut buf, mut bits) = (0u32, 0u32);
    for c in s.chars().filter(|c| !c.is_whitespace() && *c != '=' && *c != '-') {
        let v = B32.iter().position(|&x| x as char == c.to_ascii_uppercase())? as u32;
        buf = (buf << 5) | v;
        bits += 5;
        if bits >= 8 {
            out.push((buf >> (bits - 8)) as u8);
            bits -= 8;
        }
    }
    Some(out)
}

/// New random 160-bit secret (base32).
pub fn new_secret() -> String {
    let mut b = [0u8; 20];
    rand::thread_rng().fill_bytes(&mut b);
    base32_encode(&b)
}

/// The 6-digit code for a time step.
pub fn code_at(secret: &[u8], step: u64) -> u32 {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret).expect("hmac takes any key length");
    mac.update(&step.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let off = (h[19] & 0x0f) as usize;
    let bin = u32::from_be_bytes([h[off] & 0x7f, h[off + 1], h[off + 2], h[off + 3]]);
    bin % 1_000_000
}

pub fn step_of(unix_secs: u64) -> u64 {
    unix_secs / PERIOD
}

/// Step matched by `code` within ±1 step of `now_step` (clock drift), if any.
pub fn verify(secret_b32: &str, code: &str, now_step: u64) -> Option<u64> {
    let code = code.trim().replace(' ', "");
    if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let want: u32 = code.parse().ok()?;
    let secret = base32_decode(secret_b32)?;
    [now_step.saturating_sub(1), now_step, now_step + 1].into_iter().find(|&s| code_at(&secret, s) == want)
}

/// `otpauth://` URI for authenticator apps (shown as a QR code).
pub fn uri(secret_b32: &str, account: &str, issuer: &str) -> String {
    let enc = |s: &str| {
        s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>()
    };
    format!("otpauth://totp/{}:{}?secret={secret_b32}&issuer={}&algorithm=SHA1&digits=6&period={PERIOD}", enc(issuer), enc(account), enc(issuer))
}

/// Fresh recovery codes: (plain codes to show once, hashes to store).
pub fn new_recovery_codes() -> (Vec<String>, Vec<String>) {
    (0..RECOVERY_CODES)
        .map(|_| {
            let mut b = [0u8; 5];
            rand::thread_rng().fill_bytes(&mut b);
            let s = base32_encode(&b).to_lowercase();
            let code = format!("{}-{}", &s[..4], &s[4..8]);
            let h = hash_recovery(&code);
            (code, h)
        })
        .unzip()
}

pub fn hash_recovery(code: &str) -> String {
    let norm: String = code.trim().to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    hex::encode(Sha256::digest(norm.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6238_sha1_vectors() {
        // RFC 6238 appendix B, SHA1 secret "12345678901234567890", 8-digit codes mod 10^6.
        let k = b"12345678901234567890";
        assert_eq!(code_at(k, step_of(59)), 287_082);
        assert_eq!(code_at(k, step_of(1_111_111_109)), 81_804);
        assert_eq!(code_at(k, step_of(1_234_567_890)), 5_924);
        assert_eq!(code_at(k, step_of(2_000_000_000)), 279_037);
    }

    #[test]
    fn base32_round_trip_and_verify_window() {
        let s = new_secret();
        assert_eq!(s.len(), 32);
        let raw = base32_decode(&s).unwrap();
        assert_eq!(base32_encode(&raw), s);
        let now = 1_000_000;
        let code = format!("{:06}", code_at(&raw, now));
        assert_eq!(verify(&s, &code, now), Some(now));
        assert_eq!(verify(&s, &code, now + 1), Some(now), "one step of drift");
        assert_eq!(verify(&s, &code, now + 2), None);
        assert_eq!(verify(&s, "12345", now), None);
        assert!(uri(&s, "me@home", "Alfred").starts_with("otpauth://totp/Alfred:me%40home?secret="));
    }

    #[test]
    fn recovery_codes_normalise() {
        let (codes, hashes) = new_recovery_codes();
        assert_eq!(codes.len(), RECOVERY_CODES);
        assert_eq!(hash_recovery(&codes[0].to_uppercase().replace('-', " ")), hashes[0]);
    }
}
