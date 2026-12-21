//! Second-factor sign-in and authenticator enrolment.

use super::*;

/// A password-verified login waits this long for its second factor.
pub(super) const MFA_CHALLENGE_SECS: i64 = 300;
/// Wrong codes allowed per challenge (the per-user throttle also applies).
pub(super) const MFA_CHALLENGE_ATTEMPTS: u32 = 5;
/// An authenticator secret offered by setup must be confirmed within this time.
pub(super) const MFA_SETUP_SECS: i64 = 600;

pub(super) struct Challenge {
    pub(super) user_id: String,
    pub(super) client: String,
    pub(super) expires: DateTime<Utc>,
    pub(super) attempts: u32,
}

impl Auth {
    /// Second login step: a code from the authenticator app or an unused recovery code.
    /// The challenge is bound to the client ip that passed the password step.
    pub fn login_mfa(&self, challenge: &str, code: &str, client: &str) -> Result<(String, User)> {
        let key = hash_token(challenge);
        let user_id = {
            let c = self.challenges.lock();
            match c.get(&key) {
                Some(ch) if ch.expires > Utc::now() && ch.client == client => ch.user_id.clone(),
                _ => bail!("sign-in expired, enter your password again"),
            }
        };
        let throttle = format!("mfa|{user_id}");
        let wait = self.wait_secs(&throttle, FREE_FAILURES_PAIR);
        if wait > 0 {
            bail!("too many failed attempts, try again in {wait} s");
        }
        let attempt = self.begin_attempt(&[&throttle, client], false).map_err(Refused::into_error)?;
        if !self.check_second_factor(&user_id, code)? {
            let mut c = self.challenges.lock();
            if let Some(ch) = c.get_mut(&key) {
                ch.attempts += 1;
                if ch.attempts >= MFA_CHALLENGE_ATTEMPTS {
                    c.remove(&key);
                }
            }
            tracing::warn!("failed two-factor code for user {user_id} from {client}");
            bail!("invalid code");
        }
        self.challenges.lock().remove(&key);
        attempt.succeeded(&[&throttle]);
        let user = self.user(&user_id).ok_or_else(|| anyhow!("user not found"))?;
        let token = self.issue(&user.id, "Login", TokenKind::Session)?;
        self.mark_step_up(&token);
        Ok((token, user))
    }

    /// Verify a TOTP code (each time step accepted once) or consume a recovery code.
    pub(super) fn check_second_factor(&self, user_id: &str, code: &str) -> Result<bool> {
        let _g = self.create_lock.lock();
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        let Some(t) = u.totp.as_mut() else { bail!("two-factor sign-in is not enabled") };
        let digits: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        if digits.len() == 6 && digits.chars().all(|c| c.is_ascii_digit()) {
            let now = totp::step_of(Utc::now().timestamp().max(0) as u64);
            match totp::verify(&t.secret, &digits, now) {
                Some(step) if step > t.last_step => t.last_step = step,
                _ => return Ok(false),
            }
        } else {
            let h = totp::hash_recovery(code);
            let Some(i) = t.recovery.iter().position(|r| ct_eq(r.as_bytes(), h.as_bytes())) else { return Ok(false) };
            t.recovery.remove(i);
            tracing::info!("recovery code used for user {user_id} ({} left)", t.recovery.len());
        }
        self.save_user(&u)?;
        Ok(true)
    }

    /// Start enrolment: a fresh secret (and `otpauth://` URI for the QR code), pending
    /// until confirmed with [`Auth::mfa_enable`].
    pub fn mfa_setup(&self, user_id: &str) -> Result<(String, String)> {
        let u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        if u.totp.is_some() {
            bail!("two-factor sign-in is already on; turn it off first");
        }
        let secret = totp::new_secret();
        let uri = totp::uri(&secret, &u.username, "Alfred");
        self.pending_totp.lock().insert(user_id.to_owned(), (secret.clone(), Utc::now() + Duration::seconds(MFA_SETUP_SECS)));
        Ok((secret, uri))
    }

    /// Finish enrolment with a code from the app. Returns recovery codes (shown once).
    pub fn mfa_enable(&self, user_id: &str, code: &str) -> Result<Vec<String>> {
        let secret = match self.pending_totp.lock().get(user_id) {
            Some((s, exp)) if *exp > Utc::now() => s.clone(),
            _ => bail!("setup expired, start again"),
        };
        let now = totp::step_of(Utc::now().timestamp().max(0) as u64);
        let Some(step) = totp::verify(&secret, code, now) else { bail!("invalid code, check the time on your phone") };
        let _g = self.create_lock.lock();
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        let (codes, hashes) = totp::new_recovery_codes();
        u.totp = Some(Totp { secret, recovery: hashes, last_step: step });
        self.save_user(&u)?;
        self.pending_totp.lock().remove(user_id);
        Ok(codes)
    }

    /// New recovery codes (old ones stop working); needs a current authenticator code.
    /// Throttled per user ([`Auth::verify_own_code`]).
    pub fn mfa_recovery_codes(&self, user_id: &str, code: &str, client: &str) -> Result<Vec<String>> {
        self.verify_own_code(user_id, code, client)?;
        let _g = self.create_lock.lock();
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        let (codes, hashes) = totp::new_recovery_codes();
        if let Some(t) = u.totp.as_mut() {
            t.recovery = hashes;
        }
        self.save_user(&u)?;
        Ok(codes)
    }

    /// Turn two-factor off for yourself (needs the password; throttled per user).
    pub fn mfa_disable(&self, user_id: &str, password: &str, client: &str) -> Result<()> {
        self.verify_own_password(user_id, password, client)?;
        self.mfa_reset(user_id)
    }

    /// Remove a user's authenticator (admin reset, or after [`Auth::mfa_disable`]).
    pub fn mfa_reset(&self, user_id: &str) -> Result<()> {
        let _g = self.create_lock.lock();
        let mut u = self.user(user_id).ok_or_else(|| anyhow!("user not found"))?;
        u.totp = None;
        u.mfa = false;
        self.save_user(&u)
    }

    /// Unused recovery codes left (None = two-factor off).
    pub fn mfa_recovery_left(&self, user_id: &str) -> Option<usize> {
        self.user(user_id).and_then(|u| u.totp).map(|t| t.recovery.len())
    }
}
