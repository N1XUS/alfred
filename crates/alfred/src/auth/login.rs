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

/// Throttle keys that count one account, user or guest link rather than one client
/// address (`ip`, `ip|username`, `guest:ip`, `invite:ip`, `setup:ip`). They are only
/// created for accounts and links that exist, and a full table never drops them, so
/// filling it from many addresses cannot reset an account's throttle.
pub(super) const ACCOUNT_KEY_PREFIXES: [&str; 4] = ["user|", "mfa|", "stepup|", "guest-link|"];

pub(super) fn account_key(key: &str) -> bool {
    ACCOUNT_KEY_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// Why [`Auth::begin_attempt`] refused to start an attempt.
#[derive(Debug)]
pub(super) enum Refused {
    /// Every password-hashing slot is in use ([`HashBusy`]).
    Busy,
    /// Held back by earlier failures: seconds to wait.
    Wait(i64),
}

impl Refused {
    /// The usual error: [`HashBusy`] or "too many failed attempts, try again in N s".
    pub(super) fn into_error(self) -> anyhow::Error {
        match self {
            Refused::Busy => anyhow::Error::new(HashBusy),
            Refused::Wait(w) => anyhow!("too many failed attempts, try again in {w} s"),
        }
    }
}

/// A throttled attempt in progress. It was counted as a failure on all its keys when it
/// started, so parallel attempts see it; [`Attempt::succeeded`] takes that back. Dropping it
/// without success leaves the failure counted. May hold a password-hashing slot.
pub(super) struct Attempt<'a> {
    auth: &'a Auth,
    keys: Vec<String>,
    _slot: Option<HashPermit<'a>>,
}

impl Attempt<'_> {
    /// Whether `secret` matches the argon2 `hash`, using this attempt's hashing slot.
    pub(super) fn verify(&self, hash: &str, secret: &str) -> bool {
        PasswordHash::new(hash).is_ok_and(|h| argon().verify_password(secret.as_bytes(), &h).is_ok())
    }

    /// The attempt succeeded: reset the `clear` keys and take back the failure counted on
    /// the others (the client address keeps earlier failures).
    pub(super) fn succeeded(self, clear: &[&str]) {
        let mut f = self.auth.failures.lock();
        for k in &self.keys {
            if clear.contains(&k.as_str()) {
                f.remove(k);
            } else if let Some(e) = f.get_mut(k) {
                e.0 = e.0.saturating_sub(1);
                if e.0 == 0 {
                    f.remove(k);
                }
            }
        }
    }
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
        } else if key.contains('|') || key.starts_with("setup:") {
            FREE_FAILURES_PAIR
        } else {
            FREE_FAILURES_IP
        }
    }

    /// Seconds until `key` may try again with its usual free attempts (per-user waits are
    /// capped at [`USER_BACKOFF_MAX_SECS`]).
    fn wait_in(f: &HashMap<String, (u32, DateTime<Utc>)>, key: &str, now: DateTime<Utc>) -> i64 {
        let Some((n, last)) = f.get(key) else { return 0 };
        let w = (*last + backoff(*n, Self::free_for(key)) - now).num_seconds().max(0);
        if key.starts_with("user|") {
            w.min(USER_BACKOFF_MAX_SECS)
        } else {
            w
        }
    }

    /// Start a throttled attempt on `keys`: with `hashing`, take a password-hashing slot
    /// first (none free: [`Refused::Busy`], nothing counted); refuse while any key is held
    /// back; else count one failure on every key now, under one lock, so a burst of
    /// parallel requests cannot all pass the check before the first one fails.
    pub(super) fn begin_attempt(&self, keys: &[&str], hashing: bool) -> std::result::Result<Attempt<'_>, Refused> {
        let slot = if hashing { Some(self.hash_permit().map_err(|_| Refused::Busy)?) } else { None };
        let now = Utc::now();
        let mut f = self.failures.lock();
        let wait = keys.iter().map(|k| Self::wait_in(&f, k, now)).max().unwrap_or(0);
        if wait > 0 {
            return Err(Refused::Wait(wait));
        }
        for k in keys {
            Self::count_failure(&mut f, k, now);
        }
        Ok(Attempt { auth: self, keys: keys.iter().map(|k| (*k).to_owned()).collect(), _slot: slot })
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
        Self::count_failure(&mut self.failures.lock(), key, now);
    }

    /// Count one failure on `key`, keeping the table bounded.
    fn count_failure(f: &mut HashMap<String, (u32, DateTime<Utc>)>, key: &str, now: DateTime<Utc>) {
        // Prune entries whose backoff has expired and that are idle for an hour.
        if f.len() >= MAX_FAILURE_KEYS / 2 && !f.contains_key(key) {
            f.retain(|k, (n, last)| now - *last < Duration::hours(1) || *last + backoff(*n, Self::free_for(k)) > now);
            if f.len() >= MAX_FAILURE_KEYS {
                // Still full (distributed attack): keep the throttle bounded by dropping
                // the oldest client-address entries. Per-account keys (sign-in, two-factor,
                // step-up, guest-link PIN) stay, so rotating addresses does not reset a
                // targeted account's throttle.
                let mut by_age: Vec<(String, DateTime<Utc>)> = f.iter().filter(|(k, _)| !account_key(k)).map(|(k, (_, last))| (k.clone(), *last)).collect();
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
        let user = self.users().into_iter().find(|u| u.username == username && !u.expired());
        // The per-account key exists only for real accounts (it is never evicted).
        let keys: &[&str] = if user.is_some() { &[&pair, client, &per_user] } else { &[&pair, client] };
        let attempt = self.begin_attempt(keys, true).map_err(Refused::into_error)?;
        // Always run one argon2 verification so unknown usernames take as long as known ones.
        let hash = user.as_ref().map_or(DUMMY_HASH.as_str(), |u| u.password_hash.as_str());
        let verified = attempt.verify(hash, password);
        let Some(user) = user.filter(|_| verified) else {
            tracing::warn!("failed login for '{username}' from {client}");
            bail!("invalid username or password");
        };
        attempt.succeeded(&[&pair, &per_user]);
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
