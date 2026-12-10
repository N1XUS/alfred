//! Raspberry Pi GPIO plugin for Alfred.
//!
//! Outputs become `switch` entities, inputs become `binary_sensor` entities
//! (polled). Uses the Linux sysfs GPIO interface (`/sys/class/gpio`) — pure
//! Rust, no C deps, cross-compiles to `armv7-unknown-linux-gnueabihf`.
//! With `simulate: true` (or when sysfs is missing) pins live in memory, so the
//! plugin can be developed and tested on any machine.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use alfred_plugin::{Device, EntityConfig, Plugin, RpcError, ServiceDesc, INVALID_PARAMS};
use anyhow::{bail, Context};
use serde::Deserialize;
use serde_json::json;

const SYSFS: &str = "/sys/class/gpio";

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Output,
    Input,
}

#[derive(Debug, Clone, Deserialize)]
struct PinCfg {
    pin: u32,
    mode: Mode,
    name: Option<String>,
    #[serde(default)]
    invert: bool,
    device_class: Option<String>,
    initial: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Config {
    #[serde(default)]
    pins: Vec<PinCfg>,
    #[serde(default = "default_poll")]
    poll_interval_ms: u64,
    chip_base: Option<u32>,
    #[serde(default)]
    simulate: bool,
}

fn default_poll() -> u64 {
    100
}

/// GPIO access. Values are raw electrical levels (true = high).
enum Backend {
    Sysfs { base: u32 },
    Sim(Mutex<HashMap<u32, bool>>),
}

impl Backend {
    fn gpio_dir(base: u32, pin: u32) -> PathBuf {
        Path::new(SYSFS).join(format!("gpio{}", base + pin))
    }

    fn setup(&self, pin: u32, mode: Mode, initial_high: bool) -> anyhow::Result<()> {
        match self {
            Backend::Sim(m) => {
                m.lock().unwrap().entry(pin).or_insert(initial_high);
                Ok(())
            }
            Backend::Sysfs { base } => {
                let dir = Self::gpio_dir(*base, pin);
                if !dir.exists() {
                    fs::write(Path::new(SYSFS).join("export"), (base + pin).to_string())
                        .with_context(|| format!("export gpio {}", base + pin))?;
                }
                // udev may need a moment to fix permissions after export.
                let direction = match (mode, initial_high) {
                    (Mode::Input, _) => "in",
                    (Mode::Output, true) => "high", // set direction + level glitch-free
                    (Mode::Output, false) => "low",
                };
                let mut last = None;
                for _ in 0..20 {
                    match fs::write(dir.join("direction"), direction) {
                        Ok(()) => return Ok(()),
                        Err(e) => last = Some(e),
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(last.unwrap()).with_context(|| format!("set direction of {}", dir.display()))
            }
        }
    }

    fn read(&self, pin: u32) -> anyhow::Result<bool> {
        match self {
            Backend::Sim(m) => Ok(*m.lock().unwrap().get(&pin).unwrap_or(&false)),
            Backend::Sysfs { base } => {
                let v = fs::read_to_string(Self::gpio_dir(*base, pin).join("value"))?;
                Ok(v.trim() == "1")
            }
        }
    }

    fn write(&self, pin: u32, high: bool) -> anyhow::Result<()> {
        match self {
            Backend::Sim(m) => {
                m.lock().unwrap().insert(pin, high);
                Ok(())
            }
            Backend::Sysfs { base } => {
                fs::write(
                    Self::gpio_dir(*base, pin).join("value"),
                    if high { "1" } else { "0" },
                )?;
                Ok(())
            }
        }
    }

    fn release(&self, pin: u32) {
        if let Backend::Sysfs { base } = self {
            let _ = fs::write(Path::new(SYSFS).join("unexport"), (base + pin).to_string());
        }
    }
}

/// Find the GPIO number offset of the SoC's main GPIO controller.
/// Kernels >= 6.6 put the Pi header pins at 512+ instead of 0.
fn detect_base() -> u32 {
    let Ok(rd) = fs::read_dir(SYSFS) else {
        return 0;
    };
    let mut best: Option<u32> = None;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with("gpiochip") {
            continue;
        }
        let label = fs::read_to_string(e.path().join("label")).unwrap_or_default();
        let base: Option<u32> = fs::read_to_string(e.path().join("base"))
            .ok()
            .and_then(|b| b.trim().parse().ok());
        if let Some(b) = base {
            if label.contains("pinctrl-bcm") || label.contains("pinctrl-rp1") {
                return b;
            }
            best = Some(best.map_or(b, |x: u32| x.min(b)));
        }
    }
    best.unwrap_or(0)
}

struct PinState {
    cfg: PinCfg,
}

#[derive(Default)]
struct App {
    backend: OnceLock<Backend>,
    /// entity_id -> pin
    pins: Mutex<HashMap<String, PinState>>,
}

impl App {
    fn backend(&self) -> anyhow::Result<&Backend> {
        self.backend
            .get()
            .context("GPIO backend not initialized yet")
    }

    fn pin_for(&self, entity_id: &str) -> Option<PinCfg> {
        self.pins
            .lock()
            .unwrap()
            .get(entity_id)
            .map(|p| p.cfg.clone())
    }
}

fn on_off(b: bool) -> &'static str {
    if b {
        "on"
    } else {
        "off"
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let plugin = Plugin::new();
    let app = Arc::new(App::default());

    // switch.turn_on / turn_off / toggle for our output pins.
    plugin.on_service("switch", "*", {
        let (p, app) = (plugin.clone(), app.clone());
        move |call| {
            let (p, app) = (p.clone(), app.clone());
            async move {
                let backend = app.backend()?;
                for id in &call.entity_ids {
                    let Some(cfg) = app.pin_for(id).filter(|c| c.mode == Mode::Output) else {
                        return Err(RpcError::new(
                            INVALID_PARAMS,
                            format!("{id} is not a GPIO output"),
                        )
                        .into());
                    };
                    let logical_on = match call.service.as_str() {
                        "turn_on" => true,
                        "turn_off" => false,
                        "toggle" => backend.read(cfg.pin)? == cfg.invert,
                        s => {
                            return Err(RpcError::new(
                                INVALID_PARAMS,
                                format!("unsupported service switch.{s}"),
                            )
                            .into())
                        }
                    };
                    backend.write(cfg.pin, logical_on != cfg.invert)?;
                    p.set_state(id, on_off(logical_on), json!({})).await?;
                }
                Ok(json!({}))
            }
        }
    });

    // Test hook: drive an input pin in simulate mode.
    plugin.on_service_with(
        ServiceDesc::new("rpi_gpio", "simulate_input")
            .description("Simulation mode only: set the raw level of an input pin")
            .fields(
                json!({ "pin": { "description": "BCM pin", "required": true },
                            "value": { "description": "true = high", "required": true } }),
            ),
        true,
        {
            let app = app.clone();
            move |call| {
                let app = app.clone();
                async move {
                    let backend = app.backend()?;
                    let Backend::Sim(_) = backend else {
                        return Err(RpcError::new(
                            INVALID_PARAMS,
                            "only available with simulate: true",
                        )
                        .into());
                    };
                    let pin: u32 = call
                        .get("pin")
                        .ok_or_else(|| RpcError::new(INVALID_PARAMS, "pin required"))?;
                    let value: bool = call.get("value").unwrap_or(true);
                    backend.write(pin, value)?;
                    Ok(json!({ "pin": pin, "value": value }))
                }
            }
        },
    );

    plugin.on_shutdown({
        let app = app.clone();
        move || {
            let app = app.clone();
            async move {
                if let Some(b) = app.backend.get() {
                    for p in app.pins.lock().unwrap().values() {
                        b.release(p.cfg.pin);
                    }
                }
            }
        }
    });

    plugin
        .run(move |p, _config| async move {
            let cfg: Config = p.config_as().context("invalid config")?;
            let backend = if cfg.simulate || !Path::new(SYSFS).exists() {
                if !cfg.simulate {
                    p.warn(format!(
                        "{SYSFS} not found — falling back to simulated pins"
                    ));
                }
                Backend::Sim(Mutex::new(HashMap::new()))
            } else {
                let base = cfg.chip_base.unwrap_or_else(detect_base);
                p.info(format!("using sysfs GPIO, base offset {base}"));
                Backend::Sysfs { base }
            };
            let _ = app.backend.set(backend);
            let backend = app.backend()?;

            let device = Device {
                id: "rpi_gpio".into(),
                name: "Raspberry Pi GPIO".into(),
                manufacturer: Some("Raspberry Pi".into()),
                model: Some("GPIO header".into()),
                sw_version: Some(env!("CARGO_PKG_VERSION").into()),
                ..Default::default()
            };

            let mut seen = std::collections::HashSet::new();
            for pc in &cfg.pins {
                if !seen.insert(pc.pin) {
                    bail!("pin {} configured twice", pc.pin);
                }
                let initial_on = pc.initial.as_deref() == Some("on");
                backend.setup(pc.pin, pc.mode, initial_on != pc.invert)?;
                let name = pc
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("GPIO {}", pc.pin));
                let logical = backend.read(pc.pin)? != pc.invert;
                let mut ec = match pc.mode {
                    Mode::Output => EntityConfig::new("switch", format!("gpio_{}", pc.pin), name)
                        .icon("electric-switch"),
                    Mode::Input => {
                        EntityConfig::new("binary_sensor", format!("gpio_{}", pc.pin), name)
                    }
                };
                ec = ec
                    .device(device.clone())
                    .attr("pin", pc.pin)
                    .attr("invert", pc.invert)
                    .state(on_off(logical));
                if let (Mode::Input, Some(dc)) = (pc.mode, &pc.device_class) {
                    ec = ec.attr("device_class", dc.as_str());
                }
                let ent = p.register_entity(ec).await?;
                app.pins
                    .lock()
                    .unwrap()
                    .insert(ent.entity_id.clone(), PinState { cfg: pc.clone() });
            }

            // Poll inputs; publish only on change.
            let inputs: Vec<(String, PinCfg)> = app
                .pins
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, s)| s.cfg.mode == Mode::Input)
                .map(|(id, s)| (id.clone(), s.cfg.clone()))
                .collect();
            if !inputs.is_empty() {
                let (p, app) = (p.clone(), app.clone());
                let every = Duration::from_millis(cfg.poll_interval_ms.max(10));
                tokio::spawn(async move {
                    let mut last: HashMap<u32, bool> = HashMap::new();
                    let mut tick = tokio::time::interval(every);
                    loop {
                        tick.tick().await;
                        let Ok(backend) = app.backend() else { continue };
                        for (id, pc) in &inputs {
                            match backend.read(pc.pin) {
                                Ok(raw) => {
                                    let on = raw != pc.invert;
                                    if last.insert(pc.pin, on) != Some(on) {
                                        let _ = p.set_state(id, on_off(on), json!({})).await;
                                    }
                                }
                                Err(e) => p.warn(format!("read pin {}: {e}", pc.pin)),
                            }
                        }
                    }
                });
            }
            p.info(format!("{} pins configured", cfg.pins.len()));
            Ok(())
        })
        .await
}
