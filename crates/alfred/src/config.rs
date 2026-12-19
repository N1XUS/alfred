//! Static configuration (`alfred.toml` in the config dir). Everything else
//! (location, integrations, automations...) lives in the database and is
//! edited from the UI.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FileConfig {
    pub http: HttpConfig,
    pub recorder: RecorderFileConfig,
    /// tracing filter, e.g. "info,alfred=debug"
    pub log: String,
    /// Serve the UI from this directory instead of the embedded copy.
    pub ui_dir: Option<String>,
    /// Shared LAN discovery (zeroconf / SSDP / passive Tuya).
    pub discovery: crate::discovery::DiscoveryConfig,
    /// Blueprint import from URLs.
    pub blueprints: BlueprintsConfig,
    /// Voice assistant (Wyoming STT/TTS, TTS cache, closed-vocabulary grammar).
    pub voice: VoiceFileConfig,
    /// Signed release feed for one-tap updates (default: baked into release builds).
    pub update: crate::update::Settings,
    /// `false`: the owner's browser shell (Settings › System › Terminal) can never be turned
    /// on from the UI. `true` only allows the owner to turn it on (docs/terminal.md).
    pub terminal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct VoiceFileConfig {
    /// Base URL media players / ESPHome satellites use to fetch TTS audio
    /// (e.g. `http://192.168.1.10:8123`). Default: this host's LAN IP + http port.
    pub internal_url: Option<String>,
    /// TTS WAV cache size cap (MiB).
    pub tts_cache_mb: u64,
    /// Lifetime of `/api/tts_proxy/<token>.wav` URLs (seconds).
    pub tts_url_ttl_secs: u64,
    /// Where the closed-vocabulary sentence files (`<lang>.yaml`) are written;
    /// point wyoming-vosk's `--sentences-dir` here. Default: `<config dir>/voice/sentences`.
    pub sentences_dir: Option<String>,
}

impl Default for VoiceFileConfig {
    fn default() -> Self {
        Self { internal_url: None, tts_cache_mb: 50, tts_url_ttl_secs: 900, sentences_dir: None }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BlueprintsConfig {
    /// Allow importing blueprints from private / loopback / link-local addresses
    /// (off by default: URL import must not reach into the LAN).
    pub allow_private_hosts: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HttpConfig {
    pub bind: String,
    pub port: u16,
    /// Reverse proxies whose X-Forwarded-For is trusted (IPs).
    pub trusted_proxies: Vec<String>,
    /// Extra CORS origins (e.g. a separately hosted UI).
    pub cors_origins: Vec<String>,
    /// HTTPS port with the hub's own local CA (0 = off). See docs/https.md.
    pub https_port: u16,
    /// Extra names / private IPs for the HTTPS certificate (e.g. "alfred.lan"); local names only.
    pub https_hosts: Vec<String>,
    /// Cloudflare Tunnel origin: a second listener on 127.0.0.1 only, for cloudflared
    /// (service `http://localhost:<port>`); `CF-Connecting-IP` is trusted only there (0 = off).
    pub tunnel_port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecorderFileConfig {
    pub keep_days: u32,
    pub flush_interval_secs: u64,
    pub exclude: Vec<String>,
    /// Days of 5-minute (short-term) statistics to keep; hourly statistics are kept forever.
    pub short_term_keep_days: u32,
}

impl Default for FileConfig {
    fn default() -> Self {
        Self {
            http: HttpConfig::default(),
            recorder: RecorderFileConfig::default(),
            log: "info".into(),
            ui_dir: None,
            discovery: Default::default(),
            blueprints: Default::default(),
            voice: Default::default(),
            update: Default::default(),
            terminal: true,
        }
    }
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0".into(),
            port: 8123,
            trusted_proxies: vec!["127.0.0.1".into(), "::1".into()],
            cors_origins: vec![],
            https_port: 8443,
            https_hosts: vec![],
            tunnel_port: 8124,
        }
    }
}

impl Default for RecorderFileConfig {
    fn default() -> Self {
        Self { keep_days: 10, flush_interval_secs: 5, exclude: vec!["sensor.time".into(), "sensor.date".into()], short_term_keep_days: 10 }
    }
}

pub const DEFAULT_TOML: &str = r#"# Alfred configuration. Most settings live in the UI; this file holds
# what must be known before the hub starts.

log = "info"

# Uncomment to rule out the owner's browser shell (Settings > System > Terminal) for
# good. Without this line it is still off until the owner turns it on.
# terminal = false

[http]
bind = "0.0.0.0"
port = 8123
# IPs of reverse proxies whose X-Forwarded-For header is trusted.
trusted_proxies = ["127.0.0.1", "::1"]
cors_origins = []

[recorder]
# Days of history to keep. Lower this on small SD cards.
keep_days = 10
# Seconds between history writes (batching spares SD cards).
flush_interval_secs = 5
exclude = ["sensor.time", "sensor.date"]
# Days of 5-minute statistics to keep (hourly statistics are kept forever).
short_term_keep_days = 10

[discovery]
# Find devices on the LAN and list them under Integrations → Discovered.
# Nothing is ever added without a click.
enabled = true
mdns = true
ssdp = true
# Passive Tuya broadcast listener (UDP 6666/6667); never sends probes.
tuya = true
# Seconds between SSDP searches; 0 = only listen for announcements.
ssdp_search_interval_secs = 600
"#;

impl FileConfig {
    /// Load `alfred.toml`, writing a commented default on first run.
    pub fn load(dir: &Path) -> Result<Self> {
        let p = dir.join("alfred.toml");
        if !p.exists() {
            std::fs::write(&p, DEFAULT_TOML).with_context(|| format!("writing {}", p.display()))?;
        }
        let raw = std::fs::read_to_string(&p)?;
        toml::from_str(&raw).with_context(|| format!("parsing {}", p.display()))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn default_toml_parses() {
        let c: super::FileConfig = toml::from_str(super::DEFAULT_TOML).unwrap();
        assert_eq!(c.http.port, 8123);
        assert_eq!(c.recorder.keep_days, 10);
        assert_eq!(c.recorder.short_term_keep_days, 10);
        assert_eq!(c.discovery, crate::discovery::DiscoveryConfig::default());
    }
}
