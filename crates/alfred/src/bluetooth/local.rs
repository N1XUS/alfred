//! Local Bluetooth adapter scanner.
//!
//! Linux: the kernel management API on an `AF_BLUETOOTH` / `HCI_CHANNEL_CONTROL`
//! socket (the same interface bluetoothd itself uses; needs CAP_NET_ADMIN).
//! It coexists with BlueZ and also works without it (no D-Bus needed).
//! Passive scanning via an advertisement-patterns monitor built from the
//! integrations' matchers (kernel ≥ 5.10); active LE discovery otherwise.
//!
//! Other platforms: a stub scanner in state "unsupported" (CoreBluetooth is
//! out of scope; use an ESPHome Bluetooth proxy).

use super::{manager, Scanner};
use crate::integrations::SetupCtx;
use anyhow::{bail, Result};

pub const UNSUPPORTED: &str = "Local Bluetooth adapters need Linux (kernel Bluetooth management API); use an ESPHome Bluetooth proxy on this platform";

/// Without CAP_NET_ADMIN the kernel opens the management socket read-only: scanning is refused.
/// The installed service does not grant it (it would also let the hub change the network setup).
pub const NEEDS_NET_ADMIN: &str =
    "scanning with a local Bluetooth adapter needs the CAP_NET_ADMIN capability, which the Alfred service does not have by default; \
     use an ESPHome Bluetooth proxy, or allow it for this hub (docs/security.md, \"Local Bluetooth adapters\")";

/// A failed management command (`what` failed with mgmt status `st`) as an error text.
pub fn status_error(what: &str, st: u8) -> String {
    // mgmt::STATUS_PERMISSION_DENIED (that module is Linux-only).
    if st == 0x14 {
        format!("{what}: {NEEDS_NET_ADMIN}")
    } else {
        format!("{what} (mgmt status 0x{st:02x})")
    }
}

fn adapter_index(adapter: &str) -> Result<u16> {
    let n = adapter.trim().strip_prefix("hci").unwrap_or(adapter.trim());
    match n.parse::<u16>() {
        Ok(i) if i < 64 => Ok(i),
        _ => bail!("adapter must look like hci0"),
    }
}

pub fn setup(ctx: &mut SetupCtx, adapter: &str, mode: &str) -> Result<()> {
    let index = adapter_index(adapter)?;
    let id = format!("hci{index}");
    let mgr = manager(&ctx.hub);
    let mut s = Scanner::new(&id, &format!("hci{index} (local adapter)"), "local");
    s.connectable = false;
    mgr.register_scanner(s);
    let guard = ScannerGuard(mgr.clone(), id.clone());
    #[cfg(target_os = "linux")]
    {
        let mode = mode.to_owned();
        ctx.spawn(async move {
            let _g = guard;
            linux::run(mgr, index, id, mode).await;
        });
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = mode;
        tracing::warn!("bluetooth: {UNSUPPORTED}");
        mgr.update_scanner(&id, |s| {
            s.state = "unsupported";
            s.error = Some(UNSUPPORTED.into());
        });
        ctx.spawn(async move {
            let _g = guard;
            std::future::pending::<()>().await;
        });
    }
    Ok(())
}

/// Removes the scanner when the entry unloads.
struct ScannerGuard(std::sync::Arc<super::Manager>, String);

impl Drop for ScannerGuard {
    fn drop(&mut self) {
        self.0.remove_scanner(&self.1);
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::super::mgmt::{self, Event};
    use super::super::Manager;
    use anyhow::{anyhow, bail, Result};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::unix::AsyncFd;

    const AF_BLUETOOTH: libc::c_int = 31;
    const BTPROTO_HCI: libc::c_int = 1;
    const HCI_CHANNEL_CONTROL: u16 = 3;
    const HCI_DEV_NONE: u16 = 0xffff;

    #[repr(C)]
    struct SockaddrHci {
        family: libc::sa_family_t,
        dev: u16,
        channel: u16,
    }

    struct Sock {
        fd: AsyncFd<OwnedFd>,
        index: u16,
        /// Cleanup on drop: monitor handle, discovery started by us.
        monitor: Option<u16>,
        discovering: bool,
    }

    impl Drop for Sock {
        fn drop(&mut self) {
            if let Some(h) = self.monitor {
                self.write_now(&mgmt::command(mgmt::OP_REMOVE_ADV_MONITOR, self.index, &h.to_le_bytes()));
            }
            if self.discovering {
                self.write_now(&mgmt::command(mgmt::OP_STOP_DISCOVERY, self.index, &[mgmt::ADDR_TYPE_LE]));
            }
        }
    }

    impl Sock {
        fn open(index: u16) -> Result<Self> {
            // SAFETY: plain socket(2)/bind(2) calls with a correctly sized sockaddr.
            let fd = unsafe { libc::socket(AF_BLUETOOTH, libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, BTPROTO_HCI) };
            if fd < 0 {
                bail!("socket(AF_BLUETOOTH): {} (kernel without Bluetooth support?)", std::io::Error::last_os_error());
            }
            // SAFETY: fd is a fresh, owned descriptor.
            let owned = unsafe { OwnedFd::from_raw_fd(fd) };
            let addr = SockaddrHci { family: AF_BLUETOOTH as libc::sa_family_t, dev: HCI_DEV_NONE, channel: HCI_CHANNEL_CONTROL };
            // SAFETY: addr outlives the call; length matches the struct.
            let r = unsafe { libc::bind(owned.as_raw_fd(), (&addr as *const SockaddrHci).cast(), std::mem::size_of::<SockaddrHci>() as libc::socklen_t) };
            if r < 0 {
                let e = std::io::Error::last_os_error();
                if e.raw_os_error() == Some(libc::EPERM) {
                    bail!("permission denied opening the Bluetooth management socket: {}", super::NEEDS_NET_ADMIN);
                }
                bail!("bind(HCI_CHANNEL_CONTROL): {e}");
            }
            // SAFETY: `owned` is an open OwnedFd moved into the AsyncFd; OwnedFd always returns
            // the same descriptor and keeps it open until the AsyncFd drops it.
            let fd = unsafe { AsyncFd::register(owned) }.map_err(std::io::Error::from)?;
            Ok(Self { fd, index, monitor: None, discovering: false })
        }

        fn write_now(&self, msg: &[u8]) -> bool {
            // SAFETY: valid fd and buffer.
            unsafe { libc::write(self.fd.get_ref().as_raw_fd(), msg.as_ptr().cast(), msg.len()) == msg.len() as isize }
        }

        async fn send(&self, op: u16, params: &[u8]) -> Result<()> {
            let msg = mgmt::command(op, self.index, params);
            loop {
                let mut g = self.fd.writable().await?;
                match g.try_io(|fd| {
                    // SAFETY: valid fd and buffer.
                    let n = unsafe { libc::write(fd.get_ref().as_raw_fd(), msg.as_ptr().cast(), msg.len()) };
                    if n < 0 {
                        Err(std::io::Error::last_os_error())
                    } else {
                        Ok(n)
                    }
                }) {
                    Ok(r) => return r.map(|_| ()).map_err(|e| anyhow!("mgmt write: {e}")),
                    Err(_would_block) => continue,
                }
            }
        }

        async fn recv(&self, buf: &mut [u8]) -> Result<usize> {
            loop {
                let mut g = self.fd.readable().await?;
                match g.try_io(|fd| {
                    // SAFETY: valid fd and buffer.
                    let n = unsafe { libc::read(fd.get_ref().as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
                    if n < 0 {
                        Err(std::io::Error::last_os_error())
                    } else {
                        Ok(n as usize)
                    }
                }) {
                    Ok(r) => return r.map_err(|e| anyhow!("mgmt read: {e}")),
                    Err(_would_block) => continue,
                }
            }
        }

        /// Next event for our controller (or a global one).
        async fn next(&self, buf: &mut [u8]) -> Result<Event> {
            loop {
                let n = self.recv(buf).await?;
                if let Some((idx, ev)) = mgmt::parse_event(&buf[..n]) {
                    if idx == self.index || idx == mgmt::INDEX_NONE {
                        return Ok(ev);
                    }
                }
            }
        }
    }

    struct Ctx {
        mgr: Arc<Manager>,
        id: String,
    }

    impl Ctx {
        fn handle(&self, ev: &Event) {
            if let Event::DeviceFound(f) = ev {
                // 127 = RSSI unavailable; BR/EDR results are not BLE advertisements.
                if f.address_type != 0 && f.rssi != 127 {
                    self.mgr.ingest(f.to_advertisement(&self.id));
                }
            }
        }

        /// Send a command and wait for its completion, feeding device-found events meanwhile.
        async fn cmd(&self, s: &Sock, buf: &mut [u8], op: u16, params: &[u8]) -> Result<(u8, Vec<u8>)> {
            s.send(op, params).await?;
            let fut = async {
                loop {
                    match s.next(buf).await? {
                        Event::CmdComplete { op: o, status, params } if o == op => return Ok::<_, anyhow::Error>((status, params)),
                        Event::CmdStatus { op: o, status } if o == op && status != 0 => return Ok((status, vec![])),
                        ev => self.handle(&ev),
                    }
                }
            };
            tokio::time::timeout(Duration::from_secs(5), fut).await.map_err(|_| anyhow!("timeout waiting for mgmt command 0x{op:04x}"))?
        }
    }

    pub async fn run(mgr: Arc<Manager>, index: u16, id: String, mode: String) {
        let mut backoff = 5u64;
        loop {
            let res = session(&mgr, index, &id, &mode).await;
            if let Err(e) = res {
                tracing::warn!("bluetooth {id}: {e:#}");
                mgr.update_scanner(&id, |s| {
                    s.state = "failed";
                    s.error = Some(format!("{e:#}"));
                });
            }
            tokio::time::sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(300);
        }
    }

    async fn session(mgr: &Arc<Manager>, index: u16, id: &str, mode: &str) -> Result<()> {
        let mut s = Sock::open(index)?;
        let c = Ctx { mgr: mgr.clone(), id: id.to_owned() };
        let mut buf = vec![0u8; 4096];
        let (st, info) = c.cmd(&s, &mut buf, mgmt::OP_READ_INFO, &[]).await?;
        if st != 0 {
            bail!("{}", super::status_error(&format!("controller hci{index} not available"), st));
        }
        let (addr, settings, name) = mgmt::parse_info(&info).ok_or_else(|| anyhow!("bad controller info"))?;
        tracing::info!("bluetooth {id}: controller {addr} ({name})");
        if settings & mgmt::SETTING_LE == 0 {
            let (st, _) = c.cmd(&s, &mut buf, mgmt::OP_SET_LE, &[1]).await?;
            if st != 0 {
                bail!("{}", super::status_error(&format!("could not enable LE on hci{index}"), st));
            }
        }
        if settings & mgmt::SETTING_POWERED == 0 {
            let (st, _) = c.cmd(&s, &mut buf, mgmt::OP_SET_POWERED, &[1]).await?;
            if st != 0 {
                bail!("{}", super::status_error(&format!("could not power on hci{index} (rfkill?)"), st));
            }
        }
        mgr.update_scanner(id, |sc| {
            sc.address = Some(addr.clone());
            sc.error = None;
        });

        // Passive: advertisement monitor with the integrations' patterns.
        let mut passive = false;
        if mode != "active" {
            let matchers: Vec<_> = super::super::devices::integrations().iter().flat_map(|i| i.discovery().bluetooth).collect();
            let mut pats = mgmt::patterns(&matchers);
            let (st, feat) = c.cmd(&s, &mut buf, mgmt::OP_READ_ADV_MONITOR_FEATURES, &[]).await?;
            if st == 0 && feat.len() >= 11 {
                let max = feat[10] as usize;
                if max > 0 {
                    pats.truncate(max);
                }
                let (st, r) = c.cmd(&s, &mut buf, mgmt::OP_ADD_ADV_PATTERNS_MONITOR, &mgmt::monitor_params(&pats)).await?;
                if st == 0 && r.len() >= 2 {
                    s.monitor = Some(u16::from_le_bytes([r[0], r[1]]));
                    passive = true;
                } else {
                    tracing::info!("bluetooth {id}: advertisement monitor rejected (status 0x{st:02x}), falling back to active scanning");
                }
            }
            if !passive && mode == "passive" {
                bail!("passive scanning (advertisement monitor) is not supported by this kernel/controller; use mode auto or active");
            }
        }
        mgr.update_scanner(id, |sc| {
            sc.mode = Some(if passive { "passive" } else { "active" });
            sc.state = "scanning";
            sc.features = if passive { vec!["passive_scan"] } else { vec!["active_scan"] };
        });
        tracing::info!("bluetooth {id}: scanning ({})", if passive { "passive" } else { "active" });

        // Active: keep LE discovery running (the kernel stops it every ~10 s).
        let mut restart: Option<tokio::time::Instant> = (!passive).then(tokio::time::Instant::now);
        loop {
            let ev = match restart {
                Some(at) => tokio::select! {
                    ev = s.next(&mut buf) => Some(ev?),
                    _ = tokio::time::sleep_until(at) => None,
                },
                None => Some(s.next(&mut buf).await?),
            };
            match ev {
                None => {
                    s.send(mgmt::OP_START_DISCOVERY, &[mgmt::ADDR_TYPE_LE]).await?;
                    restart = None;
                }
                Some(Event::CmdComplete { op: mgmt::OP_START_DISCOVERY, status, .. }) => match status {
                    0 => s.discovering = true,
                    // Read-only socket (no CAP_NET_ADMIN): retrying would scan nothing, silently.
                    mgmt::STATUS_PERMISSION_DENIED => bail!("{}", super::status_error("could not start scanning", status)),
                    // Someone else (bluetoothd) is discovering: their results reach us too.
                    mgmt::STATUS_BUSY => restart = Some(tokio::time::Instant::now() + Duration::from_secs(10)),
                    st => {
                        tracing::debug!("bluetooth {id}: start discovery status 0x{st:02x}");
                        restart = Some(tokio::time::Instant::now() + Duration::from_secs(10));
                    }
                },
                Some(Event::Discovering { active: false }) if !passive => {
                    s.discovering = false;
                    restart = Some(tokio::time::Instant::now() + Duration::from_millis(500));
                }
                Some(Event::IndexRemoved) => bail!("adapter hci{index} removed"),
                Some(ev) => c.handle(&ev),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    /// A refused command says what is missing instead of a bare status code (and scanning stops
    /// rather than retrying a read-only socket forever).
    #[test]
    fn permission_denied_names_the_missing_capability() {
        let e = super::status_error("could not start scanning", super::super::mgmt::STATUS_PERMISSION_DENIED);
        assert!(e.contains("CAP_NET_ADMIN") && e.contains("ESPHome"), "{e}");
        assert_eq!(super::status_error("could not power on hci0", 0x0a), "could not power on hci0 (mgmt status 0x0a)");
    }
}
