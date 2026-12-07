//! System monitor: CPU, memory, disk, load, uptime, CPU temperature and
//! Alfred's own memory use. Linux via /proc + /sys; other Unix best effort.

use super::{Integration, SetupCtx};
use crate::core::registry::Device;
use crate::core::{Attributes, Context};
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct SystemMonitor;

const POLL: Duration = Duration::from_secs(30);
const TEMP_PATH: &str = "/sys/class/thermal/thermal_zone0/temp";

/// Cumulative CPU jiffies: (busy, total).
pub fn parse_proc_stat(s: &str) -> Option<(u64, u64)> {
    let line = s.lines().find(|l| l.starts_with("cpu "))?;
    let v: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    if v.len() < 4 {
        return None;
    }
    let total: u64 = v.iter().take(8).sum();
    // idle + iowait
    let idle = v[3] + v.get(4).copied().unwrap_or(0);
    Some((total.saturating_sub(idle), total))
}

pub fn cpu_percent(prev: (u64, u64), cur: (u64, u64)) -> Option<f64> {
    let dt = cur.1.checked_sub(prev.1)?;
    let db = cur.0.checked_sub(prev.0)?;
    (dt > 0).then(|| (db as f64 / dt as f64 * 100.0).clamp(0.0, 100.0))
}

/// Memory used % from /proc/meminfo.
pub fn parse_meminfo(s: &str) -> Option<f64> {
    let get = |k: &str| s.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok());
    let total = get("MemTotal:")?;
    let avail = get("MemAvailable:").or_else(|| Some(get("MemFree:")? + get("Buffers:").unwrap_or(0.0) + get("Cached:").unwrap_or(0.0)))?;
    (total > 0.0).then(|| ((total - avail) / total * 100.0).clamp(0.0, 100.0))
}

/// VmRSS in MiB from /proc/self/status.
pub fn parse_vm_rss(s: &str) -> Option<f64> {
    let kb: f64 = s.lines().find(|l| l.starts_with("VmRSS:"))?.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024.0)
}

fn disk_used_percent(path: &Path) -> Option<f64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: valid NUL-terminated path and a properly sized out struct.
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return None;
        }
        let frsize = st.f_frsize as f64;
        let total = st.f_blocks as f64 * frsize;
        let free = st.f_bfree as f64 * frsize;
        let avail = st.f_bavail as f64 * frsize;
        let used = total - free;
        // Same as `df`: used / (used + available to non-root).
        let denom = used + avail;
        (denom > 0.0).then(|| (used / denom * 100.0).clamp(0.0, 100.0))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn load_avg() -> Option<[f64; 3]> {
    #[cfg(unix)]
    {
        let mut l = [0f64; 3];
        // SAFETY: buffer of 3 doubles as documented.
        let n = unsafe { libc::getloadavg(l.as_mut_ptr(), 3) };
        (n == 3).then_some(l)
    }
    #[cfg(not(unix))]
    None
}

fn uptime_secs() -> Option<f64> {
    if let Ok(s) = std::fs::read_to_string("/proc/uptime") {
        return s.split_whitespace().next()?.parse().ok();
    }
    #[cfg(target_os = "macos")]
    {
        let mut tv: libc::timeval = unsafe { std::mem::zeroed() };
        let mut size = std::mem::size_of::<libc::timeval>();
        let name = c"kern.boottime";
        // SAFETY: out buffer matches the sysctl's documented type.
        let rc = unsafe { libc::sysctlbyname(name.as_ptr(), (&mut tv as *mut libc::timeval).cast(), &mut size, std::ptr::null_mut(), 0) };
        if rc == 0 {
            let boot = tv.tv_sec as f64;
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
            return Some(now - boot);
        }
    }
    None
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Sample {
    cpu: Option<(u64, u64)>,
    mem: Option<f64>,
    disk: Option<f64>,
    load: Option<[f64; 3]>,
    uptime: Option<f64>,
    temp: Option<f64>,
    rss: Option<f64>,
}

fn sample(config_dir: &Path) -> Sample {
    let read = |p: &str| std::fs::read_to_string(p).ok();
    Sample {
        cpu: read("/proc/stat").as_deref().and_then(parse_proc_stat),
        mem: read("/proc/meminfo").as_deref().and_then(parse_meminfo),
        disk: disk_used_percent(config_dir),
        load: load_avg(),
        uptime: uptime_secs(),
        temp: read(TEMP_PATH).and_then(|s| s.trim().parse::<f64>().ok()).map(|m| m / 1000.0),
        rss: read("/proc/self/status").as_deref().and_then(parse_vm_rss),
    }
}

fn round(v: f64, digits: i32) -> f64 {
    let f = 10f64.powi(digits);
    (v * f).round() / f
}

struct Metric {
    key: &'static str,
    name: &'static str,
    unit: &'static str,
    icon: &'static str,
    device_class: Option<&'static str>,
}

const METRICS: &[Metric] = &[
    Metric { key: "cpu", name: "Processor use", unit: "%", icon: "cpu-64-bit", device_class: None },
    Metric { key: "memory", name: "Memory use", unit: "%", icon: "memory", device_class: None },
    Metric { key: "disk", name: "Disk use", unit: "%", icon: "harddisk", device_class: None },
    Metric { key: "load_1m", name: "Load (1m)", unit: "", icon: "gauge", device_class: None },
    Metric { key: "load_5m", name: "Load (5m)", unit: "", icon: "gauge", device_class: None },
    Metric { key: "load_15m", name: "Load (15m)", unit: "", icon: "gauge", device_class: None },
    Metric { key: "uptime", name: "Uptime", unit: "h", icon: "clock-outline", device_class: Some("duration") },
    Metric { key: "cpu_temperature", name: "Processor temperature", unit: "°C", icon: "thermometer", device_class: Some("temperature") },
    Metric { key: "alfred_memory", name: "Alfred memory", unit: "MiB", icon: "memory", device_class: Some("data_size") },
];

#[async_trait]
impl Integration for SystemMonitor {
    fn domain(&self) -> &'static str {
        "system_monitor"
    }
    fn name(&self) -> &'static str {
        "System Monitor"
    }
    fn description(&self) -> &'static str {
        "CPU, memory, disk, load, uptime and temperature of the machine running Alfred"
    }
    fn single_instance(&self) -> bool {
        true
    }
    fn auto_setup(&self) -> bool {
        true
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let hub = ctx.hub.clone();
        let dir: PathBuf = hub.config_dir.clone();
        let first = {
            let d = dir.clone();
            tokio::task::spawn_blocking(move || sample(&d)).await.unwrap_or_default()
        };
        let device = Device { id: "system_monitor_host".into(), name: "Alfred host".into(), manufacturer: Some(std::env::consts::OS.into()), model: Some(std::env::consts::ARCH.into()), ..Default::default() };
        let mut ids: Vec<(&'static Metric, String)> = vec![];
        for m in METRICS {
            // Only offer the temperature sensor where the hardware reports one.
            if m.key == "cpu_temperature" && first.temp.is_none() {
                continue;
            }
            let id = ctx.add_entity(m.key, "sensor", m.name, Some(device.clone()), None, None);
            ids.push((m, id));
        }
        let publish = move |prev: &Sample, cur: &Sample| {
            for (m, id) in &ids {
                let value = match m.key {
                    "cpu" => prev.cpu.zip(cur.cpu).and_then(|(p, c)| cpu_percent(p, c)).map(|v| round(v, 1)),
                    "memory" => cur.mem.map(|v| round(v, 1)),
                    "disk" => cur.disk.map(|v| round(v, 1)),
                    "load_1m" => cur.load.map(|l| round(l[0], 2)),
                    "load_5m" => cur.load.map(|l| round(l[1], 2)),
                    "load_15m" => cur.load.map(|l| round(l[2], 2)),
                    "uptime" => cur.uptime.map(|s| round(s / 3600.0, 1)),
                    "cpu_temperature" => cur.temp.map(|v| round(v, 1)),
                    "alfred_memory" => cur.rss.map(|v| round(v, 1)),
                    _ => None,
                };
                let mut a = Attributes::new();
                a.insert("friendly_name".into(), json!(m.name));
                a.insert("icon".into(), json!(m.icon));
                a.insert("state_class".into(), json!("measurement"));
                if !m.unit.is_empty() {
                    a.insert("unit_of_measurement".into(), json!(m.unit));
                }
                if let Some(dc) = m.device_class {
                    a.insert("device_class".into(), Value::String(dc.into()));
                }
                let st = value.map(super::demo::fmt_num).unwrap_or_else(|| crate::core::STATE_UNAVAILABLE.into());
                hub.set_state(id, &st, a, Context::new());
            }
        };
        publish(&first, &first);
        ctx.spawn(async move {
            let mut prev = first;
            let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + POLL, POLL);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let d = dir.clone();
                let Ok(cur) = tokio::task::spawn_blocking(move || sample(&d)).await else { continue };
                publish(&prev, &cur);
                prev = cur;
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_files() {
        let a = parse_proc_stat("cpu  100 0 100 700 100 0 0 0 0 0\ncpu0 1 2 3 4\n").unwrap();
        assert_eq!(a, (200, 1000));
        let b = parse_proc_stat("cpu  200 0 200 1300 100 0 0 0 0 0\n").unwrap();
        assert_eq!(cpu_percent(a, b), Some(25.0));
        assert_eq!(cpu_percent(b, a), None);
        assert_eq!(parse_proc_stat("garbage"), None);
        let mem = "MemTotal:        1000000 kB\nMemFree:          100000 kB\nMemAvailable:     250000 kB\n";
        assert_eq!(parse_meminfo(mem), Some(75.0));
        assert_eq!(parse_meminfo("MemTotal: 1000 kB\nMemFree: 500 kB\nCached: 100 kB\n"), Some(40.0));
        assert_eq!(parse_vm_rss("Name:\talfred\nVmRSS:\t   20480 kB\n"), Some(20.0));
    }

    #[test]
    fn live_sample_is_sane() {
        let s = sample(Path::new("/"));
        #[cfg(unix)]
        {
            let d = s.disk.expect("statvfs works on unix");
            assert!((0.0..=100.0).contains(&d));
            assert!(s.load.is_some());
            assert!(s.uptime.unwrap() > 0.0);
        }
        #[cfg(target_os = "linux")]
        assert!(s.rss.unwrap() > 0.0 && s.cpu.is_some() && s.mem.is_some());
    }
}
