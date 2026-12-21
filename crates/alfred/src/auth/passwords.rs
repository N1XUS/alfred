//! Password and token hashing (argon2id / sha256) and password changes.

use super::*;

/// Argon2 hash verified for unknown usernames so timing doesn't reveal which exist.
pub(super) static DUMMY_HASH: once_cell::sync::Lazy<String> = once_cell::sync::Lazy::new(|| {
    let salt = SaltString::generate(&mut OsRng);
    argon().hash_password(b"alfred-dummy-password", &salt).map(|h| h.to_string()).unwrap_or_default()
});

pub(super) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub(super) fn hash_token(t: &str) -> String {
    hex::encode(Sha256::digest(t.as_bytes()))
}

pub fn random_token() -> String {
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

/// Argon2 params tuned for a Raspberry Pi 2 (≈ 0.3–0.5 s, 19 MiB).
pub(super) fn argon() -> Argon2<'static> {
    Argon2::default()
}

/// Password / PIN hashes computed or checked at the same time. Each one takes about
/// 19 MiB and most of a CPU core on a Raspberry Pi 2, so a burst of sign-ins could
/// otherwise run the hub out of memory; requests over the limit are refused at once
/// ([`HashBusy`], answered with 429) instead of queueing.
pub const MAX_PARALLEL_HASHES: usize = 2;

/// Every password-hashing slot is in use: try again in a moment (HTTP 429).
#[derive(Debug)]
pub struct HashBusy;

impl std::fmt::Display for HashBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("too many sign-in checks at once; try again in a moment")
    }
}

impl std::error::Error for HashBusy {}

/// One of the [`MAX_PARALLEL_HASHES`] hashing slots; released on drop.
pub(super) struct HashPermit<'a>(&'a std::sync::atomic::AtomicUsize);

impl Drop for HashPermit<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Auth {
    /// Take a hashing slot without waiting, or fail with [`HashBusy`].
    pub(super) fn hash_permit(&self) -> Result<HashPermit<'_>> {
        use std::sync::atomic::Ordering::SeqCst;
        self.hashing
            .fetch_update(SeqCst, SeqCst, |n| (n < MAX_PARALLEL_HASHES).then_some(n + 1))
            .map(|_| HashPermit(&self.hashing))
            .map_err(|_| anyhow::Error::new(HashBusy))
    }

    /// Argon2 hash of `secret` with a fresh salt. Holds a hashing slot while hashing.
    pub(super) fn hash_secret(&self, secret: &str) -> Result<String> {
        let _slot = self.hash_permit()?;
        let salt = SaltString::generate(&mut OsRng);
        Ok(argon().hash_password(secret.as_bytes(), &salt).map_err(|e| anyhow!("hashing: {e}"))?.to_string())
    }
}

impl Auth {
    /// Set a password and revoke every token of the user (sessions and long-lived).
    pub fn set_password(&self, user_id: &str, password: &str) -> Result<()> {
        self.set_password_keep(user_id, password, None)
    }

    /// Set a password and revoke every token of the user except `keep` (the caller's
    /// own current token, for a self-service change).
    pub fn set_password_keep(&self, user_id: &str, password: &str, keep: Option<&str>) -> Result<()> {
        if password.len() < 8 {
            bail!("password must be at least 8 characters");
        }
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        u.password_hash = self.hash_secret(password)?;
        self.save_user(&u)?;
        self.revoke_all(user_id, keep)?;
        Ok(())
    }
}
