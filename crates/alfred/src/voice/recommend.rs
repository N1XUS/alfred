//! "Set up voice" recommendation: detect the hub hardware and pick between
//! local closed-vocabulary STT (wyoming-vosk on the hub), full speech on
//! another machine (Wyoming whisper + piper) or both (local first, whisper
//! fallback). A small rules table, unit-tested below.

use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Hardware {
    pub arch: String,
    pub os: String,
    pub cpu_model: String,
    pub cores: usize,
    pub ram_mb: u64,
}

/// What exists on the LAN / is configured.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Services {
    /// A Wyoming service was discovered (mDNS) or is configured with open-vocabulary STT.
    pub remote_stt: bool,
    pub remote_tts: bool,
    pub local_closed_stt: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    Local,
    Remote,
    Both,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Recommendation {
    pub preset: Preset,
    pub reasons: Vec<String>,
}

fn low_power(hw: &Hardware) -> bool {
    hw.arch == "arm" || hw.arch == "armv7" || hw.arch.starts_with("armv6") || (hw.ram_mb > 0 && hw.ram_mb < 2048)
}

fn strong(hw: &Hardware) -> bool {
    hw.arch == "x86_64" || (hw.arch == "aarch64" && hw.ram_mb >= 4096)
}

/// The rules table.
pub fn recommend(hw: &Hardware, s: &Services) -> Recommendation {
    let mut reasons = vec![];
    let lp = low_power(hw);
    let preset = if lp && (s.remote_stt || s.remote_tts) {
        reasons.push(format!("{} with {} MB RAM: run closed-vocabulary STT (vosk) on the hub for instant commands", hw.arch, hw.ram_mb));
        reasons.push("a Wyoming speech server was found on the LAN: use it as fallback for free-form speech".into());
        Preset::Both
    } else if lp {
        reasons.push(format!("{} with {} MB RAM is too weak for Whisper; vosk in sentence mode handles device commands locally", hw.arch, hw.ram_mb));
        Preset::Local
    } else if s.remote_stt || s.remote_tts {
        reasons.push("a Wyoming speech server was found on the LAN".into());
        Preset::Remote
    } else if strong(hw) {
        reasons.push(format!("{} with {} MB RAM can run wyoming-faster-whisper + wyoming-piper itself (or on another machine)", hw.arch, hw.ram_mb));
        Preset::Remote
    } else {
        reasons.push("modest hardware: start with local commands, add a speech server later".into());
        Preset::Local
    };
    Recommendation { preset, reasons }
}

/// Detect the hub hardware (/proc on Linux, sysctl on macOS, std fallback).
pub fn detect() -> Hardware {
    let arch = match std::env::consts::ARCH {
        "arm" => "armv7".to_owned(),
        a => a.to_owned(),
    };
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let mut hw = Hardware { arch, os: std::env::consts::OS.into(), cpu_model: String::new(), cores, ram_mb: 0 };
    if let Ok(c) = std::fs::read_to_string("/proc/cpuinfo") {
        let (model, n) = parse_cpuinfo(&c);
        hw.cpu_model = model;
        if n > 0 {
            hw.cores = n;
        }
    }
    if let Ok(m) = std::fs::read_to_string("/proc/meminfo") {
        hw.ram_mb = parse_meminfo(&m);
    }
    #[cfg(target_os = "macos")]
    {
        let sysctl = |k: &str| std::process::Command::new("sysctl").args(["-n", k]).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
        if hw.cpu_model.is_empty() {
            hw.cpu_model = sysctl("machdep.cpu.brand_string").unwrap_or_default();
        }
        if hw.ram_mb == 0 {
            hw.ram_mb = sysctl("hw.memsize").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) / (1024 * 1024);
        }
    }
    if hw.ram_mb == 0 {
        // sysconf fallback (Unix).
        #[cfg(unix)]
        unsafe {
            let pages = libc::sysconf(libc::_SC_PHYS_PAGES);
            let size = libc::sysconf(libc::_SC_PAGESIZE);
            if pages > 0 && size > 0 {
                hw.ram_mb = (pages as u64 * size as u64) / (1024 * 1024);
            }
        }
    }
    hw
}

pub fn parse_cpuinfo(c: &str) -> (String, usize) {
    let mut model = String::new();
    let mut n = 0;
    for l in c.lines() {
        let Some((k, v)) = l.split_once(':') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "processor" => n += 1,
            "model name" | "Model" | "Hardware" | "cpu model" if model.is_empty() || k == "Model" => model = v.to_owned(),
            _ => {}
        }
    }
    (model, n)
}

pub fn parse_meminfo(m: &str) -> u64 {
    m.lines().find(|l| l.starts_with("MemTotal:")).and_then(|l| l.split_whitespace().nth(1)).and_then(|kb| kb.parse::<u64>().ok()).map(|kb| kb / 1024).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hw(arch: &str, ram: u64) -> Hardware {
        Hardware { arch: arch.into(), os: "linux".into(), cpu_model: String::new(), cores: 4, ram_mb: ram }
    }

    #[test]
    fn rules() {
        let none = Services::default();
        let lan = Services { remote_stt: true, remote_tts: true, local_closed_stt: false };
        assert_eq!(recommend(&hw("armv7", 1024), &none).preset, Preset::Local, "Pi 2");
        assert_eq!(recommend(&hw("x86_64", 8192), &none).preset, Preset::Remote, "x86 8 GB");
        assert_eq!(recommend(&hw("armv7", 1024), &lan).preset, Preset::Both, "Pi + whisper on LAN");
        assert_eq!(recommend(&hw("aarch64", 1024), &none).preset, Preset::Local, "Pi 3 1 GB");
        assert_eq!(recommend(&hw("aarch64", 8192), &none).preset, Preset::Remote, "Pi 5 8 GB");
        assert_eq!(recommend(&hw("aarch64", 8192), &lan).preset, Preset::Remote);
    }

    #[test]
    fn parses_proc() {
        let pi2 = "processor\t: 0\nmodel name\t: ARMv7 Processor rev 5 (v7l)\nprocessor\t: 1\nprocessor\t: 2\nprocessor\t: 3\nHardware\t: BCM2835\nModel\t\t: Raspberry Pi 2 Model B Rev 1.1\n";
        assert_eq!(parse_cpuinfo(pi2), ("Raspberry Pi 2 Model B Rev 1.1".into(), 4));
        assert_eq!(parse_meminfo("MemTotal:         949448 kB\nMemFree: 1 kB\n"), 927);
        let d = detect();
        assert!(d.cores >= 1 && !d.arch.is_empty());
    }
}
