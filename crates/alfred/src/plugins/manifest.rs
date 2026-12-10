//! `plugin.toml`: v1 (single options form) and v2 (`api = "2"`: config
//! entries, setup flows, entity v2 fields, diagnostics). See docs/plugins.md.

use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

/// Newest plugin protocol major this hub speaks.
pub const PLUGIN_API: u32 = 2;
/// Oldest plugin protocol major still accepted (v1 manifests load forever).
pub const PLUGIN_API_MIN: u32 = 1;

/// `iot_class` values (shown in the UI as a privacy hint).
pub const IOT_CLASSES: &[&str] = &["local_push", "local_polling", "cloud_push", "cloud_polling", "calculated"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub homepage: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub command_by_arch: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub config_schema: Option<Value>,
    /// `[discovery]`: zeroconf / SSDP matchers for the shared watchers
    /// (`mdns = [{ type = "_foo._tcp" }]`, `ssdp = [{ st = "urn:..." }]`).
    #[serde(default)]
    pub discovery: crate::discovery::Matchers,
    /// Protocol major (`api = "2"` or `api = 2`); absent = 1.
    #[serde(default = "api_v1", deserialize_with = "de_api")]
    pub api: u32,
    /// Minimum hub version (`"0.40"`, `"1.2.3"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_hub: Option<String>,
    /// Integration domain its config entries live under (default: `id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// v2: config entries (many instances) instead of one options form.
    #[serde(default)]
    pub multi_entry: bool,
    /// v2: the plugin answers `flow_start` / `flow_step` (else the hub shows
    /// one form from `config_schema`).
    #[serde(default)]
    pub config_flow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iot_class: Option<String>,
}

fn api_v1() -> u32 {
    1
}

fn de_api<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let v = Value::deserialize(d)?;
    let major = match &v {
        Value::Number(n) => n.as_u64().map(|n| n as u32),
        // "2" or "2.1": only the major counts.
        Value::String(s) => s.trim().split('.').next().and_then(|m| m.parse().ok()),
        _ => None,
    };
    major.ok_or_else(|| serde::de::Error::custom(format!("api must be a version like \"2\", got {v}")))
}

fn valid_slug(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// `"0.40"` / `"1.2.3-beta"` → `[0, 40, 0]`; `None` when not a version.
pub fn parse_version(v: &str) -> Option<[u64; 3]> {
    let core = v.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut out = [0u64; 3];
    let mut n = 0;
    for (i, part) in core.split('.').enumerate() {
        if i >= 3 {
            return None;
        }
        out[i] = part.parse().ok()?;
        n += 1;
    }
    (n > 0).then_some(out)
}

impl Manifest {
    pub fn load(dir: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(dir.join("plugin.toml")).with_context(|| format!("reading {}/plugin.toml", dir.display()))?;
        let m: Manifest = toml::from_str(&raw).context("parsing plugin.toml")?;
        m.validate()?;
        Ok(m)
    }

    /// Shape checks (independent of the running hub).
    pub fn validate(&self) -> Result<()> {
        if !valid_slug(&self.id) {
            bail!("plugin id '{}' must match [a-z0-9_]+", self.id);
        }
        if self.command.is_empty() {
            bail!("plugin.toml: 'command' is required");
        }
        if let Some(d) = &self.domain {
            if !valid_slug(d) {
                bail!("plugin.toml: domain '{d}' must match [a-z0-9_]+");
            }
        }
        if let Some(c) = &self.iot_class {
            if !IOT_CLASSES.contains(&c.as_str()) {
                bail!("plugin.toml: iot_class '{c}' must be one of {}", IOT_CLASSES.join(", "));
            }
        }
        if let Some(v) = &self.min_hub {
            if parse_version(v).is_none() {
                bail!("plugin.toml: min_hub '{v}' is not a version (e.g. \"0.40\")");
            }
        }
        if self.api < 2 && (self.multi_entry || self.config_flow || self.domain.is_some()) {
            bail!("plugin.toml: multi_entry / config_flow / domain need api = \"2\"");
        }
        if self.config_flow && !self.multi_entry {
            bail!("plugin.toml: config_flow needs multi_entry = true (flows create config entries)");
        }
        Ok(())
    }

    /// Can this hub run the plugin? The error says what to update.
    pub fn check_compat(&self, hub_version: &str) -> Result<()> {
        if self.api > PLUGIN_API || self.api < PLUGIN_API_MIN {
            bail!(
                "plugin '{}' speaks plugin API {}; this hub supports API {PLUGIN_API_MIN}–{PLUGIN_API}. {}",
                self.id,
                self.api,
                if self.api > PLUGIN_API { "Update Alfred to run it." } else { "Ask the author for an update." }
            );
        }
        if let Some(min) = &self.min_hub {
            let (need, have) = (parse_version(min).unwrap_or_default(), parse_version(hub_version).unwrap_or_default());
            if have < need {
                bail!("plugin '{}' needs Alfred {min} or newer (this hub is {hub_version}). Update Alfred to run it.", self.id);
            }
        }
        if self.multi_entry && crate::integrations::builtin_domains().contains(self.domain()) {
            bail!("plugin '{}' uses domain '{}', which belongs to a built-in integration (native integrations win); pick another domain", self.id, self.domain());
        }
        Ok(())
    }

    /// Domain of the plugin's config entries.
    pub fn domain(&self) -> &str {
        self.domain.as_deref().unwrap_or(&self.id)
    }

    /// Per-arch prebuilt binary when present, else `command`.
    pub(super) fn resolve_command(&self, dir: &Path) -> Vec<String> {
        if let Some(c) = self.command_by_arch.get(std::env::consts::ARCH) {
            if let Some(first) = c.first() {
                let p = dir.join(first);
                if !first.starts_with("./") || p.exists() {
                    return c.clone();
                }
            }
        }
        self.command.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<Manifest> {
        let m: Manifest = toml::from_str(s)?;
        m.validate()?;
        Ok(m)
    }

    const V1: &str = "id = \"a\"\nname = \"A\"\ncommand = [\"x\"]\n";

    #[test]
    fn v1_manifest_still_loads() {
        let m = parse(V1).unwrap();
        assert_eq!((m.api, m.multi_entry, m.domain()), (1, false, "a"));
        assert!(m.check_compat("0.1.0").is_ok());
    }

    #[test]
    fn api_accepts_string_or_number() {
        assert_eq!(parse(&format!("{V1}api = \"2\"\n")).unwrap().api, 2);
        assert_eq!(parse(&format!("{V1}api = 2\n")).unwrap().api, 2);
        assert_eq!(parse(&format!("{V1}api = \"2.1\"\n")).unwrap().api, 2);
        assert!(parse(&format!("{V1}api = \"two\"\n")).is_err());
    }

    #[test]
    fn incompatible_api_and_hub_version_are_refused_clearly() {
        let m = parse(&format!("{V1}api = \"3\"\n")).unwrap();
        let e = m.check_compat("0.1.0").unwrap_err().to_string();
        assert!(e.contains("plugin API 3") && e.contains("Update Alfred"), "{e}");
        let m = parse(&format!("{V1}api = \"0\"\n")).unwrap();
        assert!(m.check_compat("0.1.0").unwrap_err().to_string().contains("Ask the author"));
        let m = parse(&format!("{V1}api = \"2\"\nmin_hub = \"0.40\"\n")).unwrap();
        let e = m.check_compat("0.1.0").unwrap_err().to_string();
        assert!(e.contains("needs Alfred 0.40") && e.contains("0.1.0"), "{e}");
        assert!(m.check_compat("0.40.0").is_ok());
        assert!(m.check_compat("1.0.0").is_ok());
        assert!(parse(&format!("{V1}min_hub = \"soon\"\n")).is_err());
    }

    #[test]
    fn v2_keys_need_api_2_and_valid_values() {
        assert!(parse(&format!("{V1}multi_entry = true\n")).unwrap_err().to_string().contains("api = \"2\""));
        assert!(parse(&format!("{V1}api = \"2\"\nconfig_flow = true\n")).unwrap_err().to_string().contains("multi_entry"));
        assert!(parse(&format!("{V1}api = \"2\"\niot_class = \"magic\"\n")).is_err());
        assert!(parse(&format!("{V1}api = \"2\"\ndomain = \"Bad-Domain\"\n")).is_err());
        let m = parse(&format!("{V1}api = \"2\"\nmulti_entry = true\nconfig_flow = true\ndomain = \"acme\"\niot_class = \"local_push\"\n")).unwrap();
        assert_eq!(m.domain(), "acme");
        assert!(m.check_compat("0.1.0").is_ok());
    }

    #[test]
    fn native_domains_win() {
        let m = parse(&format!("{V1}api = \"2\"\nmulti_entry = true\ndomain = \"hue\"\n")).unwrap();
        assert!(m.check_compat("0.1.0").unwrap_err().to_string().contains("native integrations win"));
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("0.40"), Some([0, 40, 0]));
        assert_eq!(parse_version("v1.2.3-beta.1"), Some([1, 2, 3]));
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version(""), None);
    }
}
