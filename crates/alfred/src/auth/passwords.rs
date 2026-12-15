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
        let salt = SaltString::generate(&mut OsRng);
        u.password_hash = argon().hash_password(password.as_bytes(), &salt).map_err(|e| anyhow!("hashing: {e}"))?.to_string();
        self.save_user(&u)?;
        self.revoke_all(user_id, keep)?;
        Ok(())
    }
}
