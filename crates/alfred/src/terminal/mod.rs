//! Owner-only shell in the browser (docs/terminal.md): the switch, the one-time tickets
//! and the single running session. Who may use it, and from where, is decided in
//! `api/terminal.rs`; the pseudo-terminal itself is in [`pty`].
//!
//! Nothing here is a service, an AI / MCP tool or reachable by plugins: the HTTP API is
//! the only way in.

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod pty;

use crate::auth::User;
use crate::core::storage::Storage;
use anyhow::Result;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

const K: &str = "terminal/enabled";
/// Environment variable that turns the terminal off for good, like `terminal = false`.
pub const ENV: &str = "ALFRED_TERMINAL";

/// A shell can run on this system.
pub const SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "macos"));

/// Is the terminal allowed at all? Off with `terminal = false` in alfred.toml or with
/// `ALFRED_TERMINAL` set to anything but yes; the variable cannot turn it on against the file.
pub fn allowed(file: bool, env: Option<&str>) -> bool {
    file && env.is_none_or(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "" | "1" | "true" | "yes" | "on"))
}

/// Time and size limits of a session.
#[derive(Debug, Clone)]
pub struct Limits {
    /// A ticket must be used within this time.
    pub ticket: Duration,
    /// No typing for this long ends the session (output does not count).
    pub idle: Duration,
    /// Longest session.
    pub max: Duration,
    /// A new WebSocket must present its ticket within this time.
    pub hello: Duration,
    /// How often an open session re-checks the sign-in (changes end it at once anyway).
    pub recheck: Duration,
    /// Keep-alive ping interval; three silent intervals mean the browser is gone.
    pub ping: Duration,
    /// Output sent but not yet shown by the browser; beyond it the shell has to wait.
    pub window: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            ticket: Duration::from_secs(30),
            idle: Duration::from_secs(10 * 60),
            max: Duration::from_secs(60 * 60),
            hello: Duration::from_secs(10),
            recheck: Duration::from_secs(5),
            ping: Duration::from_secs(20),
            window: 256 * 1024,
        }
    }
}

/// Why a session ended (`reason` in the closing message and the access log).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    /// The shell exited.
    Exited,
    /// The browser went away.
    Disconnected,
    Idle,
    MaxTime,
    /// Signed out, session revoked, password changed or no longer the owner.
    SignedOut,
    /// The terminal was turned off.
    Disabled,
    /// The owner ended it from another window.
    Closed,
    /// The hub is stopping.
    Shutdown,
}

impl End {
    pub fn as_str(self) -> &'static str {
        match self {
            End::Exited => "exited",
            End::Disconnected => "disconnected",
            End::Idle => "idle",
            End::MaxTime => "max_time",
            End::SignedOut => "signed_out",
            End::Disabled => "disabled",
            End::Closed => "closed",
            End::Shutdown => "shutdown",
        }
    }
}

/// The stored switch: who turned it on. It counts for that person only, so a new owner
/// starts with the terminal off.
#[derive(Serialize, Deserialize)]
struct Switch {
    by: String,
    at: DateTime<Utc>,
}

/// A granted opening, waiting for its WebSocket. Holds hashes only.
struct Ticket {
    hash: [u8; 32],
    session: [u8; 32],
    user_id: String,
    password_hash: String,
    until: Instant,
}

#[derive(Debug, Clone, Serialize)]
pub struct Active {
    pub since: DateTime<Utc>,
    pub ip: String,
}

struct Running {
    info: Active,
    stop: watch::Sender<Option<End>>,
}

#[derive(Default)]
struct State {
    ticket: Option<Ticket>,
    running: Option<Running>,
    stopping: bool,
}

pub struct Terminal {
    storage: Storage,
    allowed: bool,
    pub limits: Limits,
    /// Where the shell starts (`HOME`).
    pub home: PathBuf,
    pub shell: Option<PathBuf>,
    state: Mutex<State>,
    running: watch::Sender<bool>,
    /// One password check at a time, so parallel guesses cannot slip past the throttle.
    pub checking: tokio::sync::Mutex<()>,
    /// WebSockets that have not shown a ticket yet.
    pub waiting: Arc<tokio::sync::Semaphore>,
}

fn sha(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}

impl Terminal {
    pub fn new(storage: Storage, allowed: bool, config_dir: &std::path::Path) -> Arc<Self> {
        // The service account's home (set by systemd) is the config dir; behind `ProtectHome` others don't exist.
        let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute() && h.is_dir());
        let home = home.or_else(|| config_dir.canonicalize().ok()).unwrap_or_else(|| "/".into());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let shell = pty::pick_shell(std::env::var_os("SHELL").as_deref());
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let shell = None;
        Self::with(storage, allowed, home, shell, Limits::default())
    }

    pub fn with(storage: Storage, allowed: bool, home: PathBuf, shell: Option<PathBuf>, limits: Limits) -> Arc<Self> {
        Arc::new(Terminal {
            storage,
            allowed,
            limits,
            home,
            shell,
            state: Default::default(),
            running: watch::Sender::new(false),
            checking: Default::default(),
            waiting: Arc::new(tokio::sync::Semaphore::new(4)),
        })
    }

    /// Not switched off in the configuration file or environment.
    pub fn allowed(&self) -> bool {
        self.allowed
    }

    pub fn available(&self) -> bool {
        SUPPORTED && self.shell.is_some()
    }

    /// Turned on by this user (the owner; see [`Switch`]).
    pub fn enabled_for(&self, user_id: &str) -> bool {
        self.allowed && self.storage.get::<Switch>(K).ok().flatten().is_some_and(|s| s.by == user_id)
    }

    pub fn enable(&self, user_id: &str) -> Result<()> {
        self.storage.set(K, &Switch { by: user_id.to_owned(), at: Utc::now() })
    }

    /// Turn off: a waiting ticket is void and a running session ends.
    pub fn disable(&self) -> Result<()> {
        let mut st = self.state.lock();
        st.ticket = None;
        if let Some(r) = &st.running {
            r.stop.send_replace(Some(End::Disabled));
        }
        // Under the lock: an opening that comes next sees the switch off.
        self.storage.delete(K).map(|_| ())
    }

    pub fn active(&self) -> Option<Active> {
        self.state.lock().running.as_ref().map(|r| r.info.clone())
    }

    /// A ticket for the sign-in `session_token` of `user`; replaces an unused one.
    pub fn issue(&self, user: &User, session_token: &str) -> String {
        let ticket = crate::auth::random_token();
        self.state.lock().ticket = Some(Ticket {
            hash: sha(&ticket),
            session: sha(session_token),
            user_id: user.id.clone(),
            password_hash: user.password_hash.clone(),
            until: Instant::now() + self.limits.ticket,
        });
        ticket
    }

    /// Use a ticket. The first presentation spends it, whatever the outcome.
    pub fn redeem(&self, ticket: &str, user: &User, session_token: &str) -> bool {
        let mut st = self.state.lock();
        // Hashes of random 256-bit values: comparing them leaks nothing useful.
        if st.ticket.as_ref().is_none_or(|t| t.hash != sha(ticket)) {
            return false;
        }
        let Some(t) = st.ticket.take() else { return false };
        Instant::now() < t.until && t.session == sha(session_token) && t.user_id == user.id && t.password_hash == user.password_hash
    }

    /// Take the single session slot; `None` while another session runs, after the
    /// terminal was turned off, or when the hub is stopping.
    pub fn claim(self: &Arc<Self>, user: &User, ip: &str) -> Option<Slot> {
        let mut st = self.state.lock();
        if st.running.is_some() || st.stopping || !self.enabled_for(&user.id) {
            return None;
        }
        let (stop, rx) = watch::channel(None);
        st.running = Some(Running { info: Active { since: Utc::now(), ip: ip.to_owned() }, stop });
        self.running.send_replace(true);
        Some(Slot { terminal: self.clone(), stop: rx })
    }

    /// End the running session; returns whether there was one.
    pub fn end(&self, why: End) -> bool {
        let st = self.state.lock();
        st.running.as_ref().map(|r| r.stop.send_replace(Some(why))).is_some()
    }

    /// Hub shutdown: no new sessions, and wait until the running one's processes are gone.
    pub async fn shutdown(&self) {
        {
            let mut st = self.state.lock();
            st.stopping = true;
            st.ticket = None;
        }
        self.end(End::Shutdown);
        let mut rx = self.running.subscribe();
        if tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|r| !r)).await.is_err() {
            tracing::warn!("terminal: the session did not end in time");
        }
    }
}

/// The running session's place; freed on drop.
pub struct Slot {
    terminal: Arc<Terminal>,
    stop: watch::Receiver<Option<End>>,
}

impl Slot {
    /// Resolves when the session is told to end from outside.
    pub async fn stopped(&mut self) -> End {
        match self.stop.wait_for(Option::is_some).await {
            Ok(v) => v.unwrap_or(End::Closed),
            Err(_) => End::Closed,
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.terminal.state.lock().running = None;
        self.terminal.running.send_replace(false);
    }
}

#[cfg(test)]
mod tests {
    use super::allowed;

    #[test]
    fn file_and_environment_can_only_turn_it_off() {
        assert!(allowed(true, None) && allowed(true, Some("1")) && allowed(true, Some(" On ")));
        for off in ["0", "false", "off", "no", "disabled", "ture"] {
            assert!(!allowed(true, Some(off)), "{off}");
        }
        assert!(!allowed(false, None) && !allowed(false, Some("1")) && !allowed(false, Some("true")));
        let c: crate::config::FileConfig = toml::from_str("terminal = false").unwrap();
        assert!(!c.terminal);
        assert!(crate::config::FileConfig::default().terminal);
        let c: crate::config::FileConfig = toml::from_str(crate::config::DEFAULT_TOML).unwrap();
        assert!(c.terminal, "allowed by default, but off until the owner turns it on");
    }
}
