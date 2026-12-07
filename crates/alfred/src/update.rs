//! No-sudo updates. The hub (running as the unprivileged `alfred` user) only
//! stages a new binary at `<config>/update/alfred`; the root helper installed
//! by `scripts/install.sh` (`alfred-update.path` → `apply-update.sh`) checks
//! it, installs it, restarts the service and rolls back when the new build
//! does not answer `/api/health`. The helper writes its result to
//! [`STATUS_FILE`].

use anyhow::{bail, Context as _, Result};
use serde_json::{json, Value};
use std::io::Write as _;
use std::path::{Path, PathBuf};

pub const HELPER_UNIT: &str = "/etc/systemd/system/alfred-update.path";
pub const STATUS_FILE: &str = "/usr/local/lib/alfred/update-status.json";
pub const MAX_BYTES: usize = 64 * 1024 * 1024;

fn dir(config_dir: &Path) -> PathBuf {
    config_dir.join("update")
}

/// ELF `e_machine` this hub runs on (a build for another CPU is refused before staging).
fn own_machine() -> Option<u16> {
    match std::env::consts::ARCH {
        "arm" => Some(40),
        "aarch64" => Some(183),
        "x86_64" => Some(62),
        "x86" => Some(3),
        "riscv64" => Some(243),
        _ => None,
    }
}

/// Basic checks of an uploaded hub binary: Linux ELF executable for this CPU.
pub fn check_binary(data: &[u8]) -> Result<()> {
    if data.len() > MAX_BYTES {
        bail!("file is too large for a hub build ({} MB max)", MAX_BYTES / 1024 / 1024);
    }
    if data.len() < 64 || &data[..4] != b"\x7fELF" {
        bail!("not a Linux executable: upload the `alfred` binary built for this device (scripts/build-pi.sh)");
    }
    let little = data[5] == 1;
    let machine = if little { u16::from_le_bytes([data[18], data[19]]) } else { u16::from_be_bytes([data[18], data[19]]) };
    if let Some(own) = own_machine() {
        if machine != own {
            bail!("this build is for another processor (ELF machine {machine}, this hub needs {own})");
        }
    }
    Ok(())
}

/// `{helper_installed, staged, last}`: whether no-sudo updates are set up, a build waits, and the helper's last result.
pub fn status(config_dir: &Path) -> Value {
    let last = std::fs::read_to_string(STATUS_FILE).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
    json!({
        "helper_installed": Path::new(HELPER_UNIT).exists(),
        "staged": dir(config_dir).join("alfred").exists(),
        "last": last,
        "version": env!("CARGO_PKG_VERSION"),
    })
}

/// Write the binary next to the trigger name and rename it in place (the helper only sees complete files).
pub fn stage(config_dir: &Path, data: &[u8]) -> Result<()> {
    check_binary(data)?;
    if !Path::new(HELPER_UNIT).exists() {
        bail!("updates from the app are not set up on this device yet: run `sudo ./scripts/install.sh ./alfred` once on the device (see README: Raspberry Pi)");
    }
    let d = dir(config_dir);
    std::fs::create_dir_all(&d).with_context(|| format!("create {}", d.display()))?;
    let part = d.join("alfred.part");
    {
        let mut f = std::fs::File::create(&part).with_context(|| format!("write {}", part.display()))?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&part, d.join("alfred")).context("stage the build")?;
    tracing::warn!("update: staged a new hub build ({} bytes); the update helper installs it and restarts the hub", data.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_elf_and_cpu() {
        assert!(check_binary(b"#!/bin/sh\necho hi\n").is_err());
        let mut elf = vec![0u8; 128];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[5] = 1;
        let own = own_machine().unwrap_or(62);
        elf[18..20].copy_from_slice(&own.to_le_bytes());
        assert!(check_binary(&elf).is_ok());
        elf[18..20].copy_from_slice(&(own ^ 1).to_le_bytes());
        assert!(check_binary(&elf).unwrap_err().to_string().contains("another processor"));
    }
}
