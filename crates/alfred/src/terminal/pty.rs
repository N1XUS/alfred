//! A shell on a pseudo-terminal (Linux, macOS dev builds), on plain libc calls.
//!
//! - The shell leads its own session, gets five environment variables and no file
//!   descriptor of the hub but its terminal; on Linux it also loses the hub's ambient
//!   capabilities (it needs none, and without them the kernel refuses it a look at the
//!   hub's own memory and environment in `/proc`).
//! - Reads and writes are async and never buffer: a caller that stops reading stops the
//!   programs writing to the terminal.
//! - [`Shell::terminate`] ends every process of the session, background jobs included
//!   (job control gives each its own process group), and reaps the shell.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::unix::AsyncFd;

/// The shell's search path (never the hub's own).
pub const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
const TERM: &str = "xterm-256color";
const LANG: &str = if cfg!(target_os = "macos") { "en_US.UTF-8" } else { "C.UTF-8" };
/// How long programs get to finish after the hang-up before they are killed.
const HANGUP_GRACE: Duration = Duration::from_millis(400);

/// Terminal size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    /// A usable size whatever the client asked for.
    pub fn clamped(cols: u16, rows: u16) -> Self {
        Size { cols: cols.clamp(2, 1000), rows: rows.clamp(1, 500) }
    }

    fn winsize(self) -> libc::winsize {
        libc::winsize { ws_row: self.rows, ws_col: self.cols, ws_xpixel: 0, ws_ypixel: 0 }
    }
}

/// The first of `$SHELL`, /bin/bash and /bin/sh that exists and can run. A service
/// account's `nologin` is not a shell.
pub fn pick_shell(env_shell: Option<&OsStr>) -> Option<PathBuf> {
    env_shell.map(PathBuf::from).into_iter().chain(["/bin/bash".into(), "/bin/sh".into()]).find(|p| usable_shell(p))
}

fn usable_shell(p: &Path) -> bool {
    let placeholder = p.file_name().is_none_or(|n| n == "nologin" || n == "false" || n == "true");
    p.is_absolute() && !placeholder && std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// A running shell. Dropping it without [`Shell::terminate`] still kills the session.
pub struct Shell {
    pub pty: Pty,
    pub proc: Proc,
}

/// The hub's end of the terminal.
pub struct Pty {
    master: AsyncFd<OwnedFd>,
}

/// The shell process and everything it started.
pub struct Proc {
    child: tokio::process::Child,
    /// Session id = the shell's pid.
    sid: i32,
    ended: bool,
}

fn cvt(r: libc::c_int) -> io::Result<libc::c_int> {
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

impl Shell {
    /// Start `shell` in `home` on a new terminal.
    pub fn spawn(shell: &Path, home: &Path, size: Size) -> io::Result<Shell> {
        let (master, slave) = open_pty(size)?;
        let mut cmd = tokio::process::Command::new(shell);
        cmd.env_clear()
            .env("TERM", TERM)
            .env("HOME", home)
            .env("PATH", PATH)
            .env("LANG", LANG)
            .env("SHELL", shell)
            .current_dir(home)
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave))
            .kill_on_drop(true);
        let max_fd = max_fd();
        // SAFETY: `child_setup` only makes async-signal-safe system calls and does not
        // allocate, as required between fork and exec in a multi-threaded process.
        unsafe { cmd.pre_exec(move || child_setup(max_fd)) };
        let child = cmd.spawn()?;
        // SAFETY: the `AsyncFd` owns the descriptor, which stays the same until it is dropped.
        let master = unsafe { AsyncFd::register(master) }.map_err(io::Error::from)?;
        let sid = child.id().ok_or_else(|| io::Error::other("the shell ended at once"))? as i32;
        Ok(Shell { pty: Pty { master }, proc: Proc { child, sid, ended: false } })
    }

    pub fn pid(&self) -> i32 {
        self.proc.sid
    }

    /// Hang up, then kill what is left of the session, and reap the shell.
    pub async fn terminate(self) {
        let Shell { pty, mut proc } = self;
        // Programs that left the session (`setsid`) but are still below the shell: their
        // parent link is gone once the shell dies, so they are remembered by pid.
        let mut strays = HashSet::new();
        let pids = live_members(proc.sid, &mut strays);
        // Closing the terminal first: on macOS a program cannot even exit while output
        // nobody reads is left in it.
        drop(pty);
        for pid in pids {
            kill(pid, libc::SIGHUP);
            kill(pid, libc::SIGCONT);
        }
        proc.finish(strays).await;
    }
}

/// Highest file descriptor number to look at when closing the hub's descriptors.
fn max_fd() -> i32 {
    // SAFETY: plain out-parameter call on a local struct.
    let mut r: libc::rlimit = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) } == 0;
    if ok {
        r.rlim_cur.min(1 << 20) as i32
    } else {
        65_536
    }
}

/// Runs in the child between fork and exec: own session with the terminal as its
/// controlling terminal, default signal handling, and every descriptor above stderr closed
/// by the exec. (Marked close-on-exec rather than closed: the standard library still reports
/// a failed exec through one of them.)
fn child_setup(max_fd: i32) -> io::Result<()> {
    // SAFETY: system calls on integers only.
    unsafe {
        cvt(libc::setsid())?;
        // Ignored signals survive an exec: a hub started in the background (`alfred run &`) would
        // pass on an ignored Ctrl-C. KILL and STOP refuse, which is fine.
        for sig in 1..32 {
            libc::signal(sig, libc::SIG_DFL);
        }
        cvt(libc::ioctl(0, libc::TIOCSCTTY as _, 0))?;
        #[cfg(target_os = "linux")]
        {
            // Fails on kernels without ambient capabilities (nothing to drop there).
            libc::prctl(libc::PR_CAP_AMBIENT, libc::PR_CAP_AMBIENT_CLEAR_ALL, 0, 0, 0);
            const CLOSE_RANGE_CLOEXEC: libc::c_uint = 4;
            if libc::syscall(libc::SYS_close_range, 3 as libc::c_uint, libc::c_uint::MAX, CLOSE_RANGE_CLOEXEC) == 0 {
                return Ok(());
            }
        }
        for fd in 3..max_fd {
            // Not open: EBADF, fine.
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    Ok(())
}

/// A new pseudo-terminal: (master, non-blocking; slave). Both close-on-exec.
fn open_pty(size: Size) -> io::Result<(OwnedFd, OwnedFd)> {
    let cloexec = if cfg!(target_os = "linux") { libc::O_CLOEXEC } else { 0 };
    // SAFETY: each call gets a valid descriptor / buffer; the raw descriptors are owned
    // by `OwnedFd` as soon as they exist.
    unsafe {
        let master = OwnedFd::from_raw_fd(cvt(libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | cloexec))?);
        let m = master.as_raw_fd();
        cvt(libc::fcntl(m, libc::F_SETFD, libc::FD_CLOEXEC))?;
        cvt(libc::grantpt(m))?;
        cvt(libc::unlockpt(m))?;
        let name = slave_name(m)?;
        let slave = OwnedFd::from_raw_fd(cvt(libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC))?);
        cvt(libc::ioctl(slave.as_raw_fd(), libc::TIOCSWINSZ as _, &size.winsize()))?;
        let flags = cvt(libc::fcntl(m, libc::F_GETFL))?;
        cvt(libc::fcntl(m, libc::F_SETFL, flags | libc::O_NONBLOCK))?;
        Ok((master, slave))
    }
}

#[cfg(target_os = "linux")]
fn slave_name(master: i32) -> io::Result<std::ffi::CString> {
    let mut buf = [0u8; 64];
    // SAFETY: the buffer is valid for its length; the result is NUL-terminated on success.
    let r = unsafe { libc::ptsname_r(master, buf.as_mut_ptr().cast(), buf.len()) };
    if r != 0 {
        return Err(io::Error::from_raw_os_error(r));
    }
    Ok(std::ffi::CStr::from_bytes_until_nul(&buf).map_err(io::Error::other)?.to_owned())
}

#[cfg(target_os = "macos")]
fn slave_name(master: i32) -> io::Result<std::ffi::CString> {
    /// `ptsname` returns a static buffer; nothing else in the hub calls it.
    static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _g = LOCK.lock();
    // SAFETY: non-null results point to a NUL-terminated static string, copied under the lock.
    unsafe {
        let p = libc::ptsname(master);
        if p.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(std::ffi::CStr::from_ptr(p).to_owned())
    }
}

impl Pty {
    /// Next output (cancel-safe). `Ok(0)`: every program on the terminal has ended.
    pub async fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let mut ready = self.master.readable().await?;
            let r = ready.try_io(|fd| {
                // SAFETY: the buffer is valid for its length.
                let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
                usize::try_from(n).map_err(|_| io::Error::last_os_error())
            });
            match r {
                // Linux reports the last close of the slave as EIO.
                Ok(Err(e)) if e.raw_os_error() == Some(libc::EIO) => return Ok(0),
                Ok(Err(e)) if e.kind() == io::ErrorKind::Interrupted => {}
                Ok(r) => return r,
                Err(_would_block) => {}
            }
        }
    }

    /// Type `data`; waits while the programs on the terminal do not read their input.
    pub async fn write_all(&self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let mut ready = self.master.writable().await?;
            let r = ready.try_io(|fd| {
                // SAFETY: the buffer is valid for its length.
                let n = unsafe { libc::write(fd.as_raw_fd(), data.as_ptr().cast(), data.len()) };
                usize::try_from(n).map_err(|_| io::Error::last_os_error())
            });
            match r {
                Ok(Ok(n)) => data = &data[n..],
                Ok(Err(e)) if e.kind() == io::ErrorKind::Interrupted => {}
                Ok(Err(e)) => return Err(e),
                Err(_would_block) => {}
            }
        }
        Ok(())
    }

    pub fn resize(&self, size: Size) -> io::Result<()> {
        // SAFETY: valid descriptor and struct.
        cvt(unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ as _, &size.winsize()) }).map(|_| ())
    }
}

impl Proc {
    /// Resolves when the shell itself has ended (background jobs may still run).
    pub async fn wait(&mut self) {
        let _ = self.child.wait().await;
    }

    /// After the hang-up: a moment to end, then SIGKILL until nothing is left, then reap.
    async fn finish(&mut self, mut strays: HashSet<i32>) {
        let until = tokio::time::Instant::now() + HANGUP_GRACE;
        while tokio::time::Instant::now() < until && !live_members(self.sid, &mut strays).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for _ in 0..100 {
            let left = live_members(self.sid, &mut strays);
            if left.is_empty() {
                break;
            }
            for pid in left {
                kill(pid, libc::SIGKILL);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The shell is dead but not reaped until here, so its pid could not be reused above.
        if tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await.is_err() {
            tracing::warn!("terminal: the shell (pid {}) did not end", self.sid);
        }
        self.ended = true;
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        // `terminate` was cut short (hub runtime stopping, a panic): no waiting here;
        // tokio reaps the shell (`kill_on_drop`).
        if !self.ended {
            for pid in live_members(self.sid, &mut HashSet::new()) {
                kill(pid, libc::SIGKILL);
            }
        }
    }
}

fn kill(pid: i32, sig: i32) {
    if pid > 1 {
        // SAFETY: no memory involved.
        unsafe { libc::kill(pid, sig) };
    }
}

struct ProcInfo {
    pid: i32,
    ppid: i32,
    sid: i32,
    zombie: bool,
}

/// Running processes of session `sid`, plus those below the shell that started their own
/// session (kept in `strays`).
fn live_members(sid: i32, strays: &mut HashSet<i32>) -> Vec<i32> {
    let all = processes();
    let mut tree: HashSet<i32> = [sid].into();
    loop {
        let before = tree.len();
        for p in &all {
            if tree.contains(&p.ppid) || p.sid == sid || strays.contains(&p.pid) {
                tree.insert(p.pid);
            }
        }
        if tree.len() == before {
            break;
        }
    }
    strays.extend(all.iter().filter(|p| p.sid != sid && tree.contains(&p.pid)).map(|p| p.pid));
    strays.retain(|s| all.iter().any(|p| p.pid == *s));
    all.into_iter().filter(|p| tree.contains(&p.pid) && !p.zombie).map(|p| p.pid).collect()
}

#[cfg(target_os = "linux")]
fn processes() -> Vec<ProcInfo> {
    let Ok(dir) = std::fs::read_dir("/proc") else { return vec![] };
    dir.flatten()
        .filter_map(|e| {
            let pid: i32 = e.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read(e.path().join("stat")).ok()?;
            let stat = String::from_utf8_lossy(&stat);
            // `pid (name) state ppid pgrp session …`; the name may hold spaces and parentheses.
            let mut f = stat.rsplit_once(')')?.1.split_ascii_whitespace();
            let state = f.next()?;
            let ppid = f.next()?.parse().ok()?;
            let sid = f.nth(1)?.parse().ok()?;
            Some(ProcInfo { pid, ppid, sid, zombie: matches!(state, "Z" | "X") })
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn processes() -> Vec<ProcInfo> {
    // SAFETY: buffers are passed with their real sizes; a short result is skipped.
    unsafe {
        let n = libc::proc_listallpids(std::ptr::null_mut(), 0).max(0) as usize + 64;
        let mut pids = vec![0i32; n];
        let n = libc::proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * 4) as i32).max(0) as usize;
        pids.truncate(n);
        pids.into_iter()
            .filter_map(|pid| {
                let mut i: libc::proc_bsdinfo = std::mem::zeroed();
                let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
                if libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut i).cast(), size) != size {
                    return None;
                }
                Some(ProcInfo { pid, ppid: i.pbi_ppid as i32, sid: libc::getsid(pid), zombie: i.pbi_status == libc::SZOMB })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run `script` as the shell and collect everything it prints.
    async fn run(script: &str) -> String {
        let dir = tempfile::tempdir().unwrap();
        let sh = dir.path().join("sh");
        std::fs::write(&sh, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let s = Shell::spawn(&sh, dir.path(), Size::clamped(100, 30)).unwrap();
        let mut out = vec![];
        let mut buf = [0u8; 4096];
        while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(10), s.pty.read(&mut buf)).await {
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        s.terminate().await;
        String::from_utf8_lossy(&out).replace('\r', "")
    }

    #[tokio::test]
    async fn environment_is_only_the_five_variables() {
        // Cargo sets plenty of variables for the test process; none may get through.
        assert!(std::env::vars().any(|(k, _)| k.starts_with("CARGO")));
        let out = run("/usr/bin/env").await;
        let mut names: Vec<&str> = out.lines().filter_map(|l| l.split_once('=')).map(|(k, _)| k).collect();
        names.sort();
        // The shell adds its own bookkeeping.
        names.retain(|n| !matches!(*n, "PWD" | "OLDPWD" | "SHLVL" | "_"));
        assert_eq!(names, ["HOME", "LANG", "PATH", "SHELL", "TERM"], "{out}");
    }

    #[tokio::test]
    async fn inherited_descriptors_are_closed() {
        // Descriptors the hub "forgot" to mark close-on-exec, at numbers nothing else uses.
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let leaky: Vec<OwnedFd> = [&a, &b]
            .iter()
            // SAFETY: valid descriptors; the duplicates are owned right away.
            .map(|s| unsafe { OwnedFd::from_raw_fd(cvt(libc::fcntl(s.as_raw_fd(), libc::F_DUPFD, 120)).unwrap()) })
            .collect();
        let out = run("ls /dev/fd").await;
        let open: Vec<i32> = out.split_whitespace().filter_map(|f| f.parse().ok()).collect();
        assert!(open.contains(&0) && open.contains(&2), "{out}");
        assert!(!leaky.iter().any(|f| open.contains(&f.as_raw_fd())) && open.iter().all(|f| *f < 10), "{out}");
    }

    #[tokio::test]
    async fn size_is_set_and_follows_resize() {
        let sh = pick_shell(Some(OsStr::new("/bin/sh"))).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = Shell::spawn(&sh, dir.path(), Size::clamped(91, 27)).unwrap();
        let mut seen = String::new();
        let mut buf = [0u8; 4096];
        s.pty.write_all(b"stty size\n").await.unwrap();
        let mut resized = false;
        while !(resized && seen.contains("44 133")) {
            let n = tokio::time::timeout(Duration::from_secs(10), s.pty.read(&mut buf)).await.expect(&seen).unwrap();
            assert!(n > 0, "{seen}");
            seen.push_str(&String::from_utf8_lossy(&buf[..n]));
            if !resized && seen.contains("27 91") {
                resized = true;
                s.pty.resize(Size::clamped(133, 44)).unwrap();
                s.pty.write_all(b"stty size\n").await.unwrap();
            }
        }
        s.terminate().await;
    }

    #[tokio::test]
    async fn terminate_kills_background_jobs_and_those_ignoring_hangup() {
        let sh = pick_shell(None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = Shell::spawn(&sh, dir.path(), Size::clamped(80, 24)).unwrap();
        // A job in its own process group, and one that ignores the hang-up.
        s.pty.write_all(b"sleep 600 & (trap '' HUP TERM; sleep 601; sleep 602) & seq 1 100000\n").await.unwrap();
        let mut strays = HashSet::new();
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while live_members(s.pid(), &mut strays).len() < 4 {
            assert!(std::time::Instant::now() < until, "jobs did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (sid, pids) = (s.pid(), live_members(s.pid(), &mut strays));
        s.terminate().await;
        // Dead at once; init may take a moment to reap the orphans among them.
        let until = std::time::Instant::now() + Duration::from_secs(2);
        for p in &pids {
            // SAFETY: signal 0 only checks.
            while unsafe { libc::kill(*p, 0) } == 0 && !processes().iter().any(|x| x.pid == *p && x.zombie && x.pid != sid) {
                assert!(std::time::Instant::now() < until, "{p} of {pids:?} survived");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        // Reaped: not even a zombie is left of the shell.
        assert!(!processes().iter().any(|p| p.pid == sid));
    }

    #[tokio::test]
    async fn dropping_the_shell_kills_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let s = Shell::spawn(Path::new("/bin/sh"), dir.path(), Size::clamped(80, 24)).unwrap();
        // Closing the terminal alone would not end this one. (The last `:` keeps dash from
        // replacing the subshell with `sleep`, which would leave two processes instead of three.)
        s.pty.write_all(b"(trap '' HUP TERM; sleep 603; :) &\n").await.unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while live_members(s.pid(), &mut HashSet::new()).len() < 3 {
            assert!(std::time::Instant::now() < until, "job did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let pids = live_members(s.pid(), &mut HashSet::new());
        drop(s);
        while processes().iter().any(|p| pids.contains(&p.pid) && !p.zombie) {
            assert!(std::time::Instant::now() < until, "still running");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[test]
    fn shell_choice_skips_nologin_and_missing_ones() {
        assert_eq!(pick_shell(Some(OsStr::new("/bin/sh"))), Some("/bin/sh".into()));
        let fallback = pick_shell(None).unwrap();
        for bad in ["/usr/sbin/nologin", "/sbin/nologin", "/usr/bin/false", "/no/such/shell", "bin/sh", "", "/etc/hosts", "/bin"] {
            assert_eq!(pick_shell(Some(OsStr::new(bad))).as_ref(), Some(&fallback), "{bad}");
        }
    }
}
