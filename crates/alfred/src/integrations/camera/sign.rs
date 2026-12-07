//! Short-lived signed paths (`?authSig=`) for `<img>` / `<video>` tags and
//! WebSockets, where the browser cannot send an `Authorization` header.
//! Like HA's `auth/sign_path`: an HMAC over the path, the user and the expiry,
//! keyed with a per-process secret (signatures die with a restart).

use hmac::{Hmac, Mac};
use once_cell::sync::Lazy;
use rand::RngCore;
use sha2::Sha256;

static SECRET: Lazy<[u8; 32]> = Lazy::new(|| {
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    b
});

/// Default lifetime of a signature (seconds).
pub const DEFAULT_TTL: i64 = 30;
/// Longest lifetime a client may request (seconds).
pub const MAX_TTL: i64 = 3600;

fn mac(path: &str, user_id: &str, exp: i64) -> String {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&SECRET[..]).expect("HMAC accepts any key length");
    m.update(format!("{path}\n{user_id}\n{exp}").as_bytes());
    hex::encode(m.finalize().into_bytes())
}

/// Signature value for `path` valid until `exp` (unix seconds).
pub fn signature(path: &str, user_id: &str, exp: i64) -> String {
    format!("{exp}.{user_id}.{}", mac(path, user_id, exp))
}

/// `path?authSig=...` valid for `ttl` seconds (clamped to 1..=MAX_TTL).
pub fn sign_path(path: &str, user_id: &str, ttl: i64) -> String {
    let exp = chrono::Utc::now().timestamp() + ttl.clamp(1, MAX_TTL);
    let sep = if path.contains('?') { '&' } else { '?' };
    let p = path.split('?').next().unwrap_or(path);
    format!("{path}{sep}authSig={}", signature(p, user_id, exp))
}

/// The user id a signature was issued to, when it matches `path` and has not expired at `now`.
pub fn verify_at(path: &str, sig: &str, now: i64) -> Option<String> {
    let mut it = sig.splitn(3, '.');
    let exp: i64 = it.next()?.parse().ok()?;
    let user = it.next()?;
    let given = it.next()?;
    if exp < now || user.is_empty() {
        return None;
    }
    let want = mac(path, user, exp);
    let eq = want.len() == given.len() && want.bytes().zip(given.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0;
    eq.then(|| user.to_owned())
}

pub fn verify(path: &str, sig: &str) -> Option<String> {
    verify_at(path, sig, chrono::Utc::now().timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_path_roundtrip_and_expiry() {
        let now = chrono::Utc::now().timestamp();
        let s = signature("/api/camera_proxy/camera.door", "u1", now + 30);
        assert_eq!(verify_at("/api/camera_proxy/camera.door", &s, now).as_deref(), Some("u1"));
        // Expired.
        assert!(verify_at("/api/camera_proxy/camera.door", &s, now + 31).is_none());
        // Other path / tampered user / tampered expiry.
        assert!(verify_at("/api/camera_proxy/camera.garage", &s, now).is_none());
        assert!(verify_at("/api/camera_proxy/camera.door", &s.replace(".u1.", ".u2."), now).is_none());
        let bumped = s.replacen(&(now + 30).to_string(), &(now + 9999).to_string(), 1);
        assert!(verify_at("/api/camera_proxy/camera.door", &bumped, now).is_none());
        assert!(verify_at("/x", "garbage", now).is_none());
        let p = sign_path("/api/camera_proxy_stream/camera.door?fps=2", "u1", 10);
        assert!(p.starts_with("/api/camera_proxy_stream/camera.door?fps=2&authSig="));
        let sig = p.split("authSig=").nth(1).unwrap();
        assert_eq!(verify("/api/camera_proxy_stream/camera.door", sig).as_deref(), Some("u1"));
    }
}
