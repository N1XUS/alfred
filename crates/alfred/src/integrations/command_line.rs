//! Command line: switches and sensors backed by shell commands.

use super::{FnOwner, Integration, Meta, SetupCtx};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

pub struct CommandLine;

/// Output of a finished command.
#[derive(Debug, Clone, PartialEq)]
pub struct CmdOutput {
    pub code: Option<i32>,
    pub stdout: String,
}

/// Run `cmd` through `sh -c` with a timeout; the child is killed on timeout.
pub async fn run_command(cmd: &str, timeout: Duration) -> Result<CmdOutput> {
    let mut c = tokio::process::Command::new("sh");
    // Nothing of the hub's environment (API keys, tokens) or its capabilities.
    let home = std::env::var_os("HOME").map_or_else(|| std::path::PathBuf::from("/"), std::path::PathBuf::from);
    crate::plugins::contain_child(&mut c, &home);
    c.arg("-c").arg(cmd).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
    // Own process group so a timeout kills the whole pipeline, not just `sh`.
    #[cfg(unix)]
    c.process_group(0);
    let child = c.spawn().map_err(|e| anyhow!("spawning command: {e}"))?;
    let pid = child.id();
    let res = tokio::time::timeout(timeout, child.wait_with_output()).await;
    #[cfg(unix)]
    if res.is_err() {
        if let Some(pid) = pid.and_then(|p| i32::try_from(p).ok()) {
            // SAFETY: plain syscall; negative pid targets the process group we created.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
    match res {
        Ok(Ok(out)) => {
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                tracing::debug!("command `{cmd}` exited with {:?}: {}", out.status.code(), err.trim());
            }
            // Cap output so a chatty command cannot bloat state/memory.
            let mut stdout = String::from_utf8_lossy(&out.stdout[..out.stdout.len().min(64 * 1024)]).into_owned();
            stdout.truncate(stdout.trim_end().len());
            Ok(CmdOutput { code: out.status.code(), stdout })
        }
        Ok(Err(e)) => bail!("command failed: {e}"),
        Err(_) => bail!("command timed out after {}s", timeout.as_secs()),
    }
}

fn render_value(hub: &Arc<Hub>, template: Option<&str>, value: &str) -> Result<String> {
    match template {
        Some(t) => {
            let mut vars = Map::new();
            vars.insert("value".into(), json!(value));
            if let Ok(j) = serde_json::from_str::<Value>(value) {
                vars.insert("value_json".into(), j);
            }
            crate::template::render(hub, t, &vars)
        }
        None => Ok(value.to_owned()),
    }
}

/// Switch state from a state command result.
pub fn switch_state(hub: &Arc<Hub>, template: Option<&str>, out: &CmdOutput) -> Result<bool> {
    match template {
        Some(t) => Ok(crate::template::truthy(&render_value(hub, Some(t), &out.stdout)?)),
        None => Ok(out.code == Some(0)),
    }
}

const META: Meta = Meta::new("command_line", "Command line", "Switches and sensors that run shell commands on the Alfred host");

#[async_trait]
impl Integration for CommandLine {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["kind", "name"],
            "properties": {
                "kind": { "type": "string", "title": "Kind", "enum": ["switch", "sensor"], "default": "sensor" },
                "name": { "type": "string", "title": "Name" },
                "command": { "type": "string", "title": "Command (sensor)", "examples": ["cat /sys/class/thermal/thermal_zone0/temp"] },
                "command_on": { "type": "string", "title": "Command to turn on (switch)" },
                "command_off": { "type": "string", "title": "Command to turn off (switch)" },
                "command_state": { "type": "string", "title": "Command to query state (switch, optional; exit code 0 = on)" },
                "value_template": { "type": "string", "title": "Value template (uses value / value_json)", "format": "template" },
                "unit": { "type": "string", "title": "Unit of measurement (sensor)" },
                "device_class": { "type": "string", "title": "Device class" },
                "icon": { "type": "string", "title": "Icon" },
                "interval": { "type": "integer", "title": "Poll interval (seconds)", "default": 60, "minimum": 5 },
                "timeout": { "type": "integer", "title": "Command timeout (seconds)", "default": 15, "minimum": 1 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let kind = ctx.opt_str("kind").unwrap_or_else(|| "sensor".into());
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let interval = Duration::from_secs(ctx.opt_f64("interval").unwrap_or(60.0).max(5.0) as u64);
        let timeout = Duration::from_secs(ctx.opt_f64("timeout").unwrap_or(15.0).clamp(1.0, 3600.0) as u64);
        let template = ctx.opt_str("value_template");
        let mut base = Attributes::new();
        base.insert("friendly_name".into(), json!(name));
        for (opt, attr) in [("unit", "unit_of_measurement"), ("device_class", "device_class"), ("icon", "icon")] {
            if let Some(v) = ctx.opt_str(opt) {
                base.insert(attr.into(), json!(v));
            }
        }
        let hub = ctx.hub.clone();
        match kind.as_str() {
            "sensor" => {
                let cmd = ctx.opt_str("command").ok_or_else(|| anyhow!("command is required for a sensor"))?;
                if base.contains_key("unit_of_measurement") {
                    base.insert("state_class".into(), json!("measurement"));
                }
                let id = ctx.add_entity("sensor", "sensor", &name, None, None, None);
                ctx.spawn(async move {
                    let mut tick = tokio::time::interval(interval);
                    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    loop {
                        tick.tick().await;
                        let st = match run_command(&cmd, timeout).await.and_then(|o| render_value(&hub, template.as_deref(), &o.stdout)) {
                            Ok(v) => v.trim().to_owned(),
                            Err(e) => {
                                tracing::warn!("command_line sensor {id}: {e:#}");
                                crate::core::STATE_UNAVAILABLE.to_owned()
                            }
                        };
                        hub.set_state(&id, &st, base.clone(), Context::new());
                    }
                });
            }
            "switch" => {
                let on = ctx.opt_str("command_on").ok_or_else(|| anyhow!("command_on is required for a switch"))?;
                let off = ctx.opt_str("command_off").ok_or_else(|| anyhow!("command_off is required for a switch"))?;
                let state_cmd = ctx.opt_str("command_state");
                let optimistic = state_cmd.is_none();
                base.insert("assumed_state".into(), json!(optimistic));
                let attrs = base.clone();
                let owner: Arc<dyn EntityOwner> = Arc::new(FnOwner {
                    name: format!("command_line:{}", ctx.entry.entry_id),
                    f: move |hub: Arc<Hub>, call: ServiceCall| {
                        let (on, off, attrs) = (on.clone(), off.clone(), attrs.clone());
                        async move {
                            let turn_on = match call.service.as_str() {
                                "turn_on" => true,
                                "turn_off" => false,
                                s => bail!("switch.{s} not supported"),
                            };
                            let out = run_command(if turn_on { &on } else { &off }, timeout).await?;
                            if out.code != Some(0) {
                                bail!("command exited with code {:?}", out.code);
                            }
                            if optimistic {
                                for id in &call.entity_ids {
                                    hub.set_state(id, if turn_on { "on" } else { "off" }, attrs.clone(), call.context.clone());
                                }
                            }
                            Ok(Value::Null)
                        }
                    },
                });
                let id = ctx.add_entity("switch", "switch", &name, None, None, Some(owner));
                match state_cmd {
                    None => {
                        let st = hub.states.get(&id).map(|s| s.state).filter(|s| s == "on" || s == "off").unwrap_or_else(|| "off".into());
                        hub.set_state(&id, &st, base, Context::new());
                    }
                    Some(cmd) => ctx.spawn(async move {
                        let mut tick = tokio::time::interval(interval);
                        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                        loop {
                            tick.tick().await;
                            let st = match run_command(&cmd, timeout).await.and_then(|o| switch_state(&hub, template.as_deref(), &o)) {
                                Ok(true) => "on",
                                Ok(false) => "off",
                                Err(e) => {
                                    tracing::warn!("command_line switch {id}: {e:#}");
                                    crate::core::STATE_UNAVAILABLE
                                }
                            };
                            hub.set_state(&id, st, base.clone(), Context::new());
                        }
                    }),
                }
            }
            other => bail!("unknown kind '{other}'"),
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::core::storage::Storage;

    #[tokio::test]
    async fn runs_commands_with_timeout() {
        let out = run_command("echo hello; echo  ", Duration::from_secs(5)).await.unwrap();
        assert_eq!(out, CmdOutput { code: Some(0), stdout: "hello".into() });
        assert_eq!(run_command("exit 3", Duration::from_secs(5)).await.unwrap().code, Some(3));
        let t = std::time::Instant::now();
        let err = run_command("sleep 5", Duration::from_millis(200)).await.unwrap_err();
        assert!(err.to_string().contains("timed out"));
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    /// A command-line entity's command never sees the hub's environment (API keys from
    /// /etc/alfred/env); PATH and HOME are there.
    #[tokio::test]
    async fn commands_do_not_inherit_the_hubs_environment() {
        // Cargo sets this for test runs: a stand-in for a secret in the hub's environment.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let out = run_command("env", Duration::from_secs(5)).await.unwrap().stdout;
        assert!(!out.contains("CARGO_MANIFEST_DIR"), "{out}");
        assert!(out.lines().any(|l| l.starts_with("PATH=")) && out.lines().any(|l| l.starts_with("HOME=")), "{out}");
    }

    #[tokio::test]
    async fn switch_state_from_exit_code_or_template() {
        let (s, d) = Storage::temp();
        let h = Hub::new(s, d.path().to_owned()).unwrap();
        assert!(switch_state(&h, None, &CmdOutput { code: Some(0), stdout: String::new() }).unwrap());
        assert!(!switch_state(&h, None, &CmdOutput { code: Some(1), stdout: String::new() }).unwrap());
        let tpl = Some("{{ value_json.power == 'ON' }}");
        assert!(switch_state(&h, tpl, &CmdOutput { code: Some(1), stdout: r#"{"power":"ON"}"#.into() }).unwrap());
        assert!(!switch_state(&h, tpl, &CmdOutput { code: Some(0), stdout: r#"{"power":"OFF"}"#.into() }).unwrap());
    }
}
