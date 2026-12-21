//! Password login with per-ip / per-user failure backoff, and trusted home networks.

use super::*;

/// Failed logins allowed per (ip, username) before backoff starts.
pub(super) const FREE_FAILURES_PAIR: u32 = 5;
/// Failed logins allowed per ip (any username) before backoff starts.
pub(super) const FREE_FAILURES_IP: u32 = 20;
/// Failed logins allowed per username from all addresses together before backoff
/// starts (an attacker rotating addresses); its wait is capped at
/// [`USER_BACKOFF_MAX_SECS`] so the account cannot be locked out for long.
pub(super) const FREE_FAILURES_USER: u32 = 30;
pub(super) const USER_BACKOFF_MAX_SECS: i64 = 300;
pub(super) const BACKOFF_BASE_SECS: i64 = 30;
pub(super) const BACKOFF_MAX_SECS: i64 = 3600;
/// Bound on the throttle map (entries are pruned once their backoff has expired).
pub(super) const MAX_FAILURE_KEYS: usize = 10_000;

/// Outcome of a password check.
#[derive(Debug)]
pub enum Login {
    /// Signed in: session token.
    Token(String, Box<User>),
    /// Password ok, second factor required: answer with [`Auth::login_mfa`].
    Mfa(String),
}

/// One throttled login source, for the admin view.
#[derive(Debug, Clone, Serialize)]
pub struct Blocked {
    /// Throttle key: `ip`, `ip|username` or `mfa|user id`.
    pub key: String,
    pub failures: u32,
    pub last_failure: DateTime<Utc>,
    /// Seconds until the next attempt is accepted (0 = not blocked now).
    pub retry_in: i64,
}

/// Parse `addr/prefix` (or a bare address = single host) into (network, prefix, is_v4).
pub(super) fn parse_cidr(s: &str) -> Option<(u128, u32, bool)> {
    let (a, p) = s.trim().split_once('/').map_or((s.trim(), None), |(a, p)| (a, Some(p)));
    let ip: std::net::IpAddr = a.parse().ok()?;
    let (bits, v4, max) = match ip.to_canonical() {
        std::net::IpAddr::V4(v) => (u32::from(v) as u128, true, 32),
        std::net::IpAddr::V6(v) => (u128::from(v), false, 128),
    };
    let prefix = match p {
        Some(p) => p.parse::<u32>().ok().filter(|p| *p <= max)?,
        None => max,
    };
    Some((bits & mask(prefix, max), prefix, v4))
}

/// Network mask with the top `prefix` of `max` (32 or 128) bits set.
pub(super) fn mask(prefix: u32, max: u32) -> u128 {
    let full = if max >= 128 { u128::MAX } else { (1u128 << max) - 1 };
    full & !full.checked_shr(prefix).unwrap_or(0)
}

/// Whether `ip` is inside any of `nets` (CIDR strings; invalid entries never match).
pub fn ip_in_networks(ip: &str, nets: &[String]) -> bool {
    let Some((addr, _, v4)) = parse_cidr(ip) else { return false };
    nets.iter().filter_map(|n| parse_cidr(n)).any(|(net, prefix, nv4)| nv4 == v4 && addr & mask(prefix, if v4 { 32 } else { 128 }) == net)
}

/// Backoff for `n` failures with `free` free attempts: none, then 30 s doubling up to 1 h.
pub(super) fn backoff(n: u32, free: u32) -> Duration {
    if n < free {
        return Duration::zero();
    }
    let exp = (n - free).min(16);
    Duration::seconds((BACKOFF_BASE_SECS << exp).min(BACKOFF_MAX_SECS))
}

impl Auth {
    /// Seconds until `key` may try again (0 = allowed).
    pub(super) fn wait_secs(&self, key: &str, free: u32) -> i64 {
        let f = self.failures.lock();
        match f.get(key) {
            Some((n, last)) => (*last + backoff(*n, free) - Utc::now()).num_seconds().max(0),
            None => 0,
        }
    }

    pub(super) fn free_for(key: &str) -> u32 {
        if key.starts_with("user|") {
            FREE_FAILURES_USER
        } else if key.contains('|') {
            FREE_FAILURES_PAIR
        } else {
            FREE_FAILURES_IP
        }
    }

    /// Login sources with failures (most recent first), for the admin view.
    pub fn blocked(&self) -> Vec<Blocked> {
        let now = Utc::now();
        let mut v: Vec<Blocked> = self
            .failures
            .lock()
            .iter()
            .map(|(k, (n, last))| Blocked {
                key: k.clone(),
                failures: *n,
                last_failure: *last,
                retry_in: (*last + backoff(*n, Self::free_for(k)) - now).num_seconds().max(0),
            })
            // Per-account counters show only while they hold sign-ins back.
            .filter(|b| b.retry_in > 0 || (!b.key.starts_with("user|") && now - b.last_failure < Duration::hours(24)))
            .collect();
        v.sort_by_key(|b| std::cmp::Reverse(b.last_failure));
        v
    }

    /// Clear failures for a key (`ip` clears the ip and every `ip|user` pair). Returns count.
    pub fn unblock(&self, key: &str) -> usize {
        let mut f = self.failures.lock();
        let before = f.len();
        let pair = format!("{key}|");
        f.retain(|k, _| k != key && !(k.starts_with(&pair) && !key.contains('|')));
        before - f.len()
    }

    pub(super) fn fail(&self, key: &str) {
        let now = Utc::now();
        let mut f = self.failures.lock();
        // Prune entries whose backoff has expired and that are idle for an hour.
        if f.len() >= MAX_FAILURE_KEYS / 2 {
            f.retain(|k, (n, last)| now - *last < Duration::hours(1) || *last + backoff(*n, Self::free_for(k)) > now);
            if f.len() >= MAX_FAILURE_KEYS {
                // Still full (distributed attack): keep the throttle bounded by
                // dropping the oldest sources; per-user keys stay, so rotating
                // addresses does not reset a targeted account's throttle.
                let mut by_age: Vec<(String, DateTime<Utc>)> =
                    f.iter().filter(|(k, _)| !k.starts_with("user|")).map(|(k, (_, last))| (k.clone(), *last)).collect();
                by_age.sort_by_key(|(_, last)| *last);
                for (k, _) in by_age.into_iter().take(MAX_FAILURE_KEYS / 2) {
                    f.remove(&k);
                }
            }
        }
        let e = f.entry(key.to_owned()).or_insert((0, now));
        e.0 += 1;
        e.1 = now;
    }

    /// Login. Throttled per (client ip, username) and per client ip with exponential
    /// backoff, so a remote attacker cannot lock a user out from everywhere.
    /// `trusted_network`: the client is on a home network where the second factor is
    /// skipped (never true for relay traffic; see [`Auth::is_trusted_network`]).
    pub fn login(&self, username: &str, password: &str, client: &str, trusted_network: bool) -> Result<Login> {
        let username = username.trim().to_lowercase();
        let pair = format!("{client}|{username}");
        let per_user = format!("user|{username}");
        let wait = self
            .wait_secs(&pair, FREE_FAILURES_PAIR)
            .max(self.wait_secs(client, FREE_FAILURES_IP))
            .max(self.wait_secs(&per_user, FREE_FAILURES_USER).min(USER_BACKOFF_MAX_SECS));
        if wait > 0 {
            bail!("too many failed attempts, try again in {wait} s");
        }
        let user = self.users().into_iter().find(|u| u.username == username && !u.expired());
        // Always run one argon2 verification so unknown usernames take as long as known ones.
        let hash = user.as_ref().map_or(DUMMY_HASH.as_str(), |u| u.password_hash.as_str());
        let verified = PasswordHash::new(hash).map(|h| argon().verify_password(password.as_bytes(), &h).is_ok()).unwrap_or(false);
        let ok = user.is_some() && verified;
        let known = user.is_some();
        let Some(user) = user.filter(|_| ok) else {
            self.fail(&pair);
            self.fail(client);
            if known {
                self.fail(&per_user);
            }
            tracing::warn!("failed login for '{username}' from {client}");
            bail!("invalid username or password");
        };
        {
            let mut f = self.failures.lock();
            f.remove(&pair);
            f.remove(&per_user);
        }
        if user.totp.is_some() && !trusted_network {
            let challenge = random_token();
            let mut c = self.challenges.lock();
            let now = Utc::now();
            c.retain(|_, ch| ch.expires > now);
            c.insert(
                hash_token(&challenge),
                Challenge { user_id: user.id.clone(), client: client.to_owned(), expires: now + Duration::seconds(MFA_CHALLENGE_SECS), attempts: 0 },
            );
            return Ok(Login::Mfa(challenge));
        }
        let token = self.issue(&user.id, "Login", TokenKind::Session)?;
        self.mark_step_up(&token);
        Ok(Login::Token(token, Box::new(user)))
    }

    /// Home networks (CIDR) where two-factor sign-in is skipped; the password is still needed.
    pub fn trusted_networks(&self) -> Vec<String> {
        self.storage.get(K_TRUSTED_NETS).ok().flatten().unwrap_or_default()
    }

    pub fn set_trusted_networks(&self, nets: Vec<String>) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for n in nets.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            let Some((_, prefix, v4)) = parse_cidr(n) else { bail!("not a network: {n} (use e.g. 192.168.1.0/24)") };
            // Refuse "everything" ranges: they would turn two-factor off for the internet.
            if prefix < if v4 { 8 } else { 32 } {
                bail!("{n} is too wide; list your home network, e.g. 192.168.1.0/24");
            }
            if !out.iter().any(|o: &String| o == n) {
                out.push(n.to_owned());
            }
        }
        self.storage.set(K_TRUSTED_NETS, &out)?;
        Ok(out)
    }

    /// `client` is in a trusted home network and the request did not come through the
    /// relay (relay traffic is never trusted, whatever address it reports).
    pub fn is_trusted_network(&self, client: &str, via_relay: bool) -> bool {
        !via_relay && ip_in_networks(client, &self.trusted_networks())
    }
}
