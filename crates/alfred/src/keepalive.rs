//! Keeping an unattended hub up.
//!
//! - **Watchdog.** A heartbeat task proves the async runtime (and the state
//!   and storage locks it touches) still answer. A plain thread pings systemd
//!   while the heartbeat is fresh; when it goes stale, the thread writes a note
//!   and stops pinging, and systemd kills and restarts the hub. The hub turns
//!   the systemd watchdog on itself (`WATCHDOG_USEC=` over `$NOTIFY_SOCKET`),
//!   so the unit file needs no `WatchdogSec=`, and rolling back to an older
//!   build without a heartbeat can never get it killed in a loop.
//! - **Safe mode.** Every start counts as an attempt until the hub has been up
//!   for [`STABLE_AFTER`] or shuts down cleanly. After [`SAFE_AFTER`] failed
//!   attempts by the same build, the next start skips integrations, plugins,
//!   automations and the background planners, so the UI, backups and updates
//!   stay reachable to fix whatever keeps crashing it. `/api/health` reports
//!   `safe_mode`, so the update helper rolls back a build that only starts in
//!   safe mode.
//! - **Crash note.** A panic or a watchdog stall writes [`CRASH`] with the
//!   reason and the last log lines, shown next to safe mode.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Failed-start counter (config dir).
pub const BOOTS: &str = "boot-attempts.json";
/// Last crash note (config dir).
pub const CRASH: &str = "last-crash.txt";
/// Starts that did not last before safe mode kicks in.
pub const SAFE_AFTER: u32 = 3;
/// Uptime after which a start counts as good.
pub const STABLE_AFTER: Duration = Duration::from_secs(5 * 60);
/// Heartbeat older than this means the hub is stuck.
pub const STALL_AFTER: Duration = Duration::from_secs(60);
/// Watchdog timeout the hub asks systemd for.
const WATCHDOG: Duration = Duration::from_secs(90);
const HEARTBEAT_EVERY: Duration = Duration::from_secs(5);
const NOTE_LOG_LINES: usize = 60;

#[derive(Debug, Clone, Serialize)]
pub struct SafeMode {
    /// Why this start is in safe mode, in plain words.
    pub reason: String,
    /// Failed starts that led here (0 when forced).
    pub failed_starts: u32,
    pub forced: bool,
    /// The crash note from the failed starts, when one was written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crash: Option<String>,
    /// `{ "reason": "system.safe_mode.reason", "params": { forced, n } }` (docs/i18n.md).
    pub i18n: serde_json::Value,
}

impl SafeMode {
    /// The reason as a hub message (`reason` is its English text).
    pub fn reason_msg(forced: bool, failed: u32) -> crate::i18n::Msg {
        crate::i18n::Msg::new("system.safe_mode.reason").p("forced", if forced { "yes" } else { "no" }).p("n", failed)
    }

    fn new(forced: bool, failed: u32, crash: Option<String>) -> Self {
        let m = Self::reason_msg(forced, failed);
        SafeMode { reason: m.en(), failed_starts: failed, forced, crash, i18n: crate::i18n::fields(&[("reason", &m)]) }
    }
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
struct Boots {
    /// Consecutive starts that did not last.
    count: u32,
    /// The build that made them (a different build starts fresh).
    build: String,
    /// When the first of them started (unix seconds).
    #[serde(default)]
    since: u64,
}

static SAFE: OnceLock<Option<SafeMode>> = OnceLock::new();
static DIR: OnceLock<PathBuf> = OnceLock::new();
/// Last heartbeat, in seconds of [`mono_s`] (monotonic: an NTP step of the
/// wall clock must not look like a stall).
static BEAT: AtomicU64 = AtomicU64::new(0);
static MONO_EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
static STALLED: AtomicBool = AtomicBool::new(false);

/// Seconds on a monotonic clock since the first call.
fn mono_s() -> u64 {
    MONO_EPOCH.get_or_init(std::time::Instant::now).elapsed().as_secs()
}

/// Seconds since the last heartbeat.
fn beat_age() -> u64 {
    mono_s().saturating_sub(BEAT.load(Ordering::SeqCst))
}

fn now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Identity of the running binary: version + size + mtime, so a rebuild or an
/// update (or a rollback) is a different build with a fresh count.
fn build_id() -> String {
    let meta = std::env::current_exe().and_then(std::fs::metadata);
    let (len, mtime) =
        meta.map(|m| (m.len(), m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0))).unwrap_or((0, 0));
    format!("{}:{len}:{mtime}", env!("CARGO_PKG_VERSION"))
}

fn read_boots(dir: &Path) -> Boots {
    std::fs::read(dir.join(BOOTS)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn write_boots(dir: &Path, b: &Boots) {
    let path = dir.join(BOOTS);
    let tmp = dir.join(format!(".{BOOTS}.tmp"));
    let ok = serde_json::to_vec(b).ok().and_then(|bytes| std::fs::write(&tmp, bytes).ok()).and_then(|_| std::fs::rename(&tmp, &path).ok());
    if ok.is_none() {
        tracing::warn!("could not record the start attempt in {}", path.display());
    }
}

/// Decide whether this start is a safe-mode start, and count it. `force` comes
/// from `ALFRED_SAFE_MODE=1`. Call once, before integrations start.
pub fn begin(dir: &Path, force: bool) -> Option<SafeMode> {
    let _ = DIR.set(dir.to_owned());
    let safe = count_start(dir, &build_id(), force);
    if let Some(s) = &safe {
        tracing::error!("SAFE MODE: {}", s.reason);
    }
    let _ = SAFE.set(safe.clone());
    safe
}

fn count_start(dir: &Path, build: &str, force: bool) -> Option<SafeMode> {
    let mut b = read_boots(dir);
    if b.build != build {
        b = Boots { count: 0, build: build.to_owned(), since: 0 };
    }
    if b.count == 0 {
        b.since = now_s();
    }
    let failed = b.count;
    b.count += 1;
    write_boots(dir, &b);
    let crash = recent_crash(dir, b.since);
    if force {
        Some(SafeMode::new(true, 0, crash))
    } else if failed >= SAFE_AFTER {
        Some(SafeMode::new(false, failed, crash))
    } else {
        None
    }
}

fn reset(dir: &Path) {
    let b = read_boots(dir);
    if b.count != 0 {
        write_boots(dir, &Boots { count: 0, build: b.build, since: 0 });
    }
}

/// The crash note, when it was written during the current run of failed starts.
fn recent_crash(dir: &Path, since: u64) -> Option<String> {
    let path = dir.join(CRASH);
    let written = std::fs::metadata(&path).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    if written + 60 < since {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Safe-mode info for this run (None = normal start).
pub fn safe_mode() -> Option<SafeMode> {
    SAFE.get().cloned().flatten()
}

pub fn is_safe_mode() -> bool {
    matches!(SAFE.get(), Some(Some(_)))
}

/// This start went fine (stayed up, or shut down cleanly): reset the count.
pub fn started_ok() {
    if let Some(dir) = DIR.get() {
        reset(dir);
    }
}

/// Write the crash note (reason + last log lines).
pub fn write_crash(dir: &Path, reason: &str) {
    let mut s = format!("{} · Alfred {}\n{reason}\n\nLast log lines:\n", chrono::Utc::now().format("%Y-%m-%d %H:%M:%S UTC"), env!("CARGO_PKG_VERSION"));
    let mut lines = crate::logbuf::tail(NOTE_LOG_LINES);
    lines.reverse();
    for l in lines {
        s.push_str(&format!("{} {:5} {}: {}\n", l.time.format("%H:%M:%S"), l.level, l.target, l.message));
    }
    let _ = std::fs::write(dir.join(CRASH), s);
}

/// Record panics in the crash note, then run the default hook.
pub fn install_panic_hook(dir: &Path) {
    let dir = dir.to_owned();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let place = info.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default();
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".into());
        let thread = std::thread::current().name().unwrap_or("unnamed").to_owned();
        write_crash(&dir, &format!("Panic in thread {thread}{place}: {msg}"));
        prev(info);
    }));
}

/// Start the heartbeat (on the runtime) and the watchdog thread. `probe` runs
/// with every heartbeat and must touch what a stuck hub would block on.
pub fn start(dir: &Path, probe: Arc<dyn Fn() + Send + Sync>) {
    BEAT.store(mono_s(), Ordering::SeqCst);
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let mut marked = false;
        let mut tick = tokio::time::interval(HEARTBEAT_EVERY);
        loop {
            tick.tick().await;
            probe();
            BEAT.store(mono_s(), Ordering::SeqCst);
            if !marked && started.elapsed() >= STABLE_AFTER {
                marked = true;
                started_ok();
            }
        }
    });
    let systemd = sd::enable_watchdog(WATCHDOG);
    let dir = dir.to_owned();
    let every = if systemd { WATCHDOG / 3 } else { Duration::from_secs(10) };
    let _ = std::thread::Builder::new().name("watchdog".into()).spawn(move || loop {
        std::thread::sleep(every);
        let age = beat_age();
        if age <= STALL_AFTER.as_secs() {
            if STALLED.swap(false, Ordering::SeqCst) {
                tracing::warn!("hub answers again after a {age} s stall");
            }
            if systemd {
                sd::notify("WATCHDOG=1");
            }
        } else if !STALLED.swap(true, Ordering::SeqCst) {
            let what = if systemd { "systemd restarts it" } else { "no service manager to restart it" };
            tracing::error!("hub stuck: no heartbeat for {age} s; {what}");
            write_crash(&dir, &format!("Alfred stopped responding (no heartbeat for {age} s); {what}."));
        }
    });
}

/// Tell systemd the hub is up (harmless for `Type=simple` units and without systemd).
pub fn ready() {
    sd::notify("READY=1");
}

/// Tell systemd a clean stop is under way.
pub fn stopping() {
    sd::notify("STOPPING=1");
}

/// Status for Settings → System.
pub fn status() -> serde_json::Value {
    serde_json::json!({
        "safe_mode": safe_mode(),
        "watchdog": sd::watchdog_on(),
        "stalled": STALLED.load(Ordering::SeqCst),
    })
}

/// Minimal `sd_notify`: a datagram to `$NOTIFY_SOCKET` (Linux only).
mod sd {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    static ON: AtomicBool = AtomicBool::new(false);

    pub fn watchdog_on() -> bool {
        ON.load(Ordering::SeqCst)
    }

    /// Ask systemd to watch us. True when the message was delivered (the unit
    /// must allow it with `NotifyAccess=main`; systemd silently drops it otherwise,
    /// so the old unit stays without watchdog and nothing breaks).
    pub fn enable_watchdog(timeout: Duration) -> bool {
        let ok = notify(&format!("WATCHDOG_USEC={}", timeout.as_micros()));
        ON.store(ok, Ordering::SeqCst);
        ok
    }

    #[cfg(target_os = "linux")]
    pub fn notify(msg: &str) -> bool {
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::net::UnixDatagram;
        let Some(path) = std::env::var_os("NOTIFY_SOCKET") else { return false };
        let Ok(sock) = UnixDatagram::unbound() else { return false };
        let bytes = path.as_bytes();
        let sent = if let Some(name) = bytes.strip_prefix(b"@") {
            use std::os::linux::net::SocketAddrExt as _;
            std::os::unix::net::SocketAddr::from_abstract_name(name).and_then(|a| sock.send_to_addr(msg.as_bytes(), &a))
        } else {
            sock.send_to(msg.as_bytes(), &path)
        };
        sent.is_ok()
    }

    #[cfg(not(target_os = "linux"))]
    pub fn notify(_msg: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_mode_after_repeated_failed_starts_of_the_same_build() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for _ in 0..SAFE_AFTER {
            assert!(count_start(d, "1.0:10:1", false).is_none());
        }
        let s = count_start(d, "1.0:10:1", false).expect("safe mode");
        assert_eq!(s.failed_starts, SAFE_AFTER);
        assert!(s.reason.starts_with(&format!("Alfred did not stay up {SAFE_AFTER} times in a row, so it started without integrations")), "{}", s.reason);
        assert_eq!(s.i18n["reason"], "system.safe_mode.reason");
        assert_eq!((s.i18n["params"]["forced"].as_str(), s.i18n["params"]["n"].as_u64()), (Some("no"), Some(u64::from(SAFE_AFTER))));
        assert_eq!(SafeMode::reason_msg(true, 0).en(), "Started in safe mode on request (ALFRED_SAFE_MODE).");
        assert!(s.crash.is_none());
        // A different build (update or rollback) starts the count over.
        assert!(count_start(d, "0.9:12:2", false).is_none());
        // A start that lasted resets it.
        for _ in 0..SAFE_AFTER {
            count_start(d, "0.9:12:2", false);
        }
        reset(d);
        assert!(count_start(d, "0.9:12:2", false).is_none());
        // Forced safe mode does not need failures.
        assert!(count_start(d, "0.9:12:2", true).unwrap().forced);
    }

    #[test]
    fn heartbeat_age_is_monotonic() {
        BEAT.store(mono_s(), Ordering::SeqCst);
        assert!(beat_age() <= 1);
        // A beat "in the future" (cannot happen on a monotonic clock) is not a stall.
        BEAT.store(mono_s() + 3600, Ordering::SeqCst);
        assert_eq!(beat_age(), 0);
    }

    #[test]
    fn crash_note_belongs_to_the_current_run_of_failures() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write_crash(d, "Panic in thread main: boom");
        assert!(recent_crash(d, now_s()).unwrap().contains("boom"));
        assert!(recent_crash(d, now_s() + 3600).is_none());
        for _ in 0..SAFE_AFTER {
            count_start(d, "b", false);
        }
        assert!(count_start(d, "b", false).unwrap().crash.unwrap().contains("boom"));
    }
}
