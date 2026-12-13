//! Short pairing codes (docs/mobile-api.md › Short code): 8 characters a person can type,
//! shown as `XXXX-XXXX` next to the QR. The phone never sends the code itself: it sends
//! `lookup = SHA-256("alfred-pair-lookup-v1:" ‖ code)`, so someone on the network who sees the
//! request does not learn the code and cannot forge the check code for a key of their own.
//! The check code (6 digits from `SHA-256(hub_pub ‖ code)`) lets the person compare the hub key
//! the phone received with the one the hub shows.

use rand::RngCore;
use sha2::{Digest, Sha256};

/// Crockford base32 without the ambiguous characters (no I L O U, no 0 1): 30 symbols.
pub const ALPHABET: &[u8; 30] = b"23456789ABCDEFGHJKMNPQRSTVWXYZ";
/// Characters in a code (≈ 39 bits).
pub const LEN: usize = 8;
const LOOKUP_PREFIX: &[u8] = b"alfred-pair-lookup-v1:";

/// A fresh random code (unbiased: bytes ≥ 240 are redrawn), without the dash.
pub fn generate() -> String {
    let mut out = String::with_capacity(LEN);
    let mut rng = rand::thread_rng();
    let mut buf = [0u8; 16];
    while out.len() < LEN {
        rng.fill_bytes(&mut buf);
        for b in buf {
            if out.len() == LEN {
                break;
            }
            if b < 240 {
                out.push(ALPHABET[(b % 30) as usize] as char);
            }
        }
    }
    out
}

/// `K7QM2XRP` → `K7QM-2XRP`.
pub fn display(code: &str) -> String {
    if code.len() == LEN {
        format!("{}-{}", &code[..4], &code[4..])
    } else {
        code.to_owned()
    }
}

/// Typed / pasted text → the canonical code: spaces and dashes dropped, upper case, exactly 8
/// characters of the alphabet. `None` otherwise.
pub fn normalize(input: &str) -> Option<String> {
    let s: String = input.chars().filter(|c| !c.is_whitespace() && !matches!(c, '-' | '‐' | '‑' | '–' | '—')).map(|c| c.to_ascii_uppercase()).collect();
    (s.len() == LEN && s.bytes().all(|b| ALPHABET.contains(&b))).then_some(s)
}

/// What the phone sends: `SHA-256("alfred-pair-lookup-v1:" ‖ code)` (code canonical, no dash).
pub fn lookup_id(code: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(LOOKUP_PREFIX);
    h.update(code.as_bytes());
    h.finalize().into()
}

/// 6 digits: the first 4 bytes of `SHA-256(hub_pub[32] ‖ code)` as a big-endian u32, mod 10^6,
/// zero-padded.
pub fn check_code(hub_pub: &[u8; 32], code: &str) -> String {
    let mut h = Sha256::new();
    h.update(hub_pub);
    h.update(code.as_bytes());
    let d = h.finalize();
    format!("{:06}", u32::from_be_bytes([d[0], d[1], d[2], d[3]]) % 1_000_000)
}

/// Compare without stopping at the first difference.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
