//! First-account onboarding: the setup code and pre-onboarding restore.

use super::*;

/// File in the config dir holding the onboarding setup code until the first account exists.
pub const SETUP_CODE_FILE: &str = "setup-code";

pub(super) fn valid_setup_code(c: &str) -> bool {
    c.len() == 14 && c.char_indices().all(|(i, ch)| if i == 4 || i == 9 { ch == '-' } else { ch.is_ascii_hexdigit() })
}

pub(super) fn read_setup_code_file(p: &std::path::Path) -> std::io::Result<Option<String>> {
    match std::fs::read_to_string(p) {
        Ok(s) => Ok(Some(s.trim().to_owned()).filter(|c| valid_setup_code(c))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn write_setup_code_file(p: &std::path::Path, code: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(p)?;
    f.write_all(format!("{code}\n").as_bytes())?;
    // An older file may have been created with other permissions.
    crate::core::storage::restrict(p, 0o600);
    Ok(())
}

/// The onboarding setup code kept in `dir` (`alfred setup-code`); `None` once onboarding is done.
pub fn read_setup_code(dir: &std::path::Path) -> std::io::Result<Option<String>> {
    read_setup_code_file(&dir.join(SETUP_CODE_FILE))
}

impl Auth {
    /// Keep the onboarding setup code in `<dir>/setup-code` (owner-only) until the first
    /// account exists, so it survives restarts and `alfred setup-code` can print it.
    pub fn with_setup_code_dir(mut self, dir: &std::path::Path) -> Self {
        self.setup_code_file = Some(dir.join(SETUP_CODE_FILE));
        self
    }

    /// One-time setup code required by `POST /api/onboarding` from non-local clients.
    /// Generated on first use while the hub has no users (or read back from the setup-code
    /// file); logged at boot. `None` (and the file removed) once onboarding is done.
    pub fn onboarding_setup_code(&self) -> Option<String> {
        if !self.needs_onboarding() {
            *self.setup_code.lock() = None;
            self.remove_setup_code_file();
            return None;
        }
        let mut c = self.setup_code.lock();
        if c.is_none() {
            let kept = self.setup_code_file.as_deref().and_then(|p| read_setup_code_file(p).ok().flatten());
            let code = kept.clone().unwrap_or_else(|| {
                let mut b = [0u8; 6];
                rand::thread_rng().fill_bytes(&mut b);
                let h = hex::encode(b);
                format!("{}-{}-{}", &h[0..4], &h[4..8], &h[8..12])
            });
            if kept.is_none() {
                if let Some(p) = &self.setup_code_file {
                    if let Err(e) = write_setup_code_file(p, &code) {
                        tracing::warn!("could not save the setup code to {}: {e}", p.display());
                    }
                }
            }
            *c = Some(code);
        }
        c.clone()
    }

    pub(super) fn remove_setup_code_file(&self) {
        if let Some(p) = &self.setup_code_file {
            match std::fs::remove_file(p) {
                Ok(()) => tracing::info!("onboarding done: removed {}", p.display()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => tracing::warn!("could not remove {}: {e}", p.display()),
            }
        }
    }

    pub(super) fn setup_code_ok(&self, code: &str) -> bool {
        let norm = |s: &str| s.trim().to_ascii_lowercase().replace([' ', '-'], "");
        self.setup_code.lock().as_deref().is_some_and(|c| ct_eq(norm(c).as_bytes(), norm(code).as_bytes()))
    }

    /// Create the first (admin) user. Atomic: concurrent calls create at most one user.
    /// `setup_code` is required unless `trusted_local` (request from this machine).
    pub fn onboard(&self, username: &str, password: &str, name: &str, setup_code: Option<&str>, trusted_local: bool) -> Result<User> {
        let _g = self.create_lock.lock();
        if !self.needs_onboarding() {
            bail!("already onboarded");
        }
        if self.restoring.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::i18n::error(crate::i18n::Msg::new("onboarding.error.restoring")));
        }
        if !trusted_local {
            // Ensure a code exists (and is logged) even if boot didn't generate one.
            if self.setup_code.lock().is_none() {
                let c = self.onboarding_setup_code();
                tracing::warn!("onboarding setup code: {}", c.unwrap_or_default());
            }
            if !setup_code.is_some_and(|c| self.setup_code_ok(c)) {
                bail!("invalid setup code (run `sudo -u alfred alfred setup-code` on the hub, or check its log)");
            }
        }
        let u = self.create_user_unlocked(&NewUser {
            username: username.into(),
            password: password.into(),
            name: name.into(),
            role: Some(Role::Owner),
            ..Default::default()
        })?;
        *self.setup_code.lock() = None;
        self.remove_setup_code_file();
        Ok(u)
    }

    /// Check the onboarding setup code for a pre-onboarding request (restore from a backup)
    /// from `client`: required unless `trusted_local`, like [`Self::onboard`]. Wrong codes are
    /// throttled per client address with the login backoff.
    pub fn check_setup_code(&self, code: Option<&str>, trusted_local: bool, client: &str) -> Result<()> {
        if trusted_local {
            return Ok(());
        }
        let key = format!("setup:{client}");
        let wait = self.wait_secs(&key, FREE_FAILURES_PAIR);
        if wait > 0 {
            return Err(crate::i18n::error(crate::i18n::Msg::new("invites.error.too_many").p("s", wait)));
        }
        let missing = self.setup_code.lock().is_none();
        // Generated (and logged / saved) on first use, like `onboard`; none once onboarded.
        if missing && self.onboarding_setup_code().is_none() {
            return Err(crate::i18n::error(crate::i18n::Msg::new("onboarding.error.already")));
        }
        // Counted as a failure until the code matched, so parallel guesses see each other.
        let attempt = self.begin_attempt(&[&key], false).map_err(|r| {
            let wait = match r {
                Refused::Wait(w) => w,
                Refused::Busy => 1,
            };
            crate::i18n::error(crate::i18n::Msg::new("invites.error.too_many").p("s", wait))
        })?;
        if !code.is_some_and(|c| self.setup_code_ok(c)) {
            tracing::warn!("wrong onboarding setup code from {client}");
            return Err(crate::i18n::error(crate::i18n::Msg::new("onboarding.error.setup_code")));
        }
        attempt.succeeded(&[]);
        Ok(())
    }

    /// Start restoring a backup before onboarding: refused once any account exists or while
    /// another restore runs. While it is held, onboarding is refused; [`Self::end_restore`]
    /// releases it when the restore failed (a staged restore keeps it until the restart).
    pub fn begin_restore(&self) -> Result<()> {
        let _g = self.create_lock.lock();
        if !self.needs_onboarding() {
            return Err(crate::i18n::error(crate::i18n::Msg::new("onboarding.error.already")));
        }
        if self.restoring.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::i18n::error(crate::i18n::Msg::new("onboarding.error.restoring")));
        }
        Ok(())
    }

    /// Still no account (checked again once the upload is in: onboarding may have won the race).
    pub fn restore_still_allowed(&self) -> bool {
        let _g = self.create_lock.lock();
        self.needs_onboarding()
    }

    /// A pre-onboarding restore failed: onboarding is possible again.
    pub fn end_restore(&self) {
        self.restoring.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}
