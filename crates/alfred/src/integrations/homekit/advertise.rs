//! `_hap._tcp` mDNS advertisement (one shared mdns-sd responder for all bridges).

use base64::Engine;
use mdns_sd::{ServiceDaemon, ServiceInfo};
use sha2::{Digest, Sha512};

const SERVICE: &str = "_hap._tcp.local.";

#[derive(Clone, PartialEq)]
pub struct Txt {
    pub name: String,
    pub pairing_id: String,
    pub config_num: u32,
    pub paired: bool,
    pub category: u8,
    pub setup_id: String,
    pub port: u16,
}

impl Txt {
    /// TXT record keys (HAP spec §6.4).
    pub fn properties(&self) -> Vec<(String, String)> {
        let mut h = Sha512::new();
        h.update(self.setup_id.as_bytes());
        h.update(self.pairing_id.as_bytes());
        let sh = base64::engine::general_purpose::STANDARD.encode(&h.finalize()[..4]);
        vec![
            ("c#".into(), self.config_num.to_string()),
            ("ff".into(), "0".into()),
            ("id".into(), self.pairing_id.clone()),
            ("md".into(), self.name.clone()),
            ("pv".into(), "1.1".into()),
            ("s#".into(), "1".into()),
            ("sf".into(), if self.paired { "0" } else { "1" }.into()),
            ("ci".into(), self.category.to_string()),
            ("sh".into(), sh),
        ]
    }

    /// Unique instance name: `<name> <last 4 hex of the pairing id>` (as HA does).
    pub fn instance(&self) -> String {
        let suffix: String = self.pairing_id.replace(':', "").chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        let base: String = self.name.chars().filter(|c| *c != '.').take(55).collect();
        format!("{} {suffix}", base.trim())
    }

    fn host(&self) -> String {
        format!("alfred-hk-{}.local.", self.pairing_id.replace(':', "").to_lowercase())
    }
}

fn daemon() -> Option<ServiceDaemon> {
    static D: once_cell::sync::OnceCell<Option<ServiceDaemon>> = once_cell::sync::OnceCell::new();
    D.get_or_init(|| match ServiceDaemon::new() {
        Ok(d) => Some(d),
        Err(e) => {
            tracing::warn!("homekit: mdns responder unavailable: {e}");
            None
        }
    })
    .clone()
}

/// Live registration; unregistered (goodbye) on drop.
pub struct Advert {
    daemon: ServiceDaemon,
    fullname: String,
    txt: Txt,
}

impl Advert {
    pub fn start(txt: Txt) -> Option<Self> {
        let daemon = daemon()?;
        let mut a = Self { daemon, fullname: String::new(), txt };
        a.register();
        Some(a)
    }

    fn register(&mut self) {
        let info = match ServiceInfo::new(SERVICE, &self.txt.instance(), &self.txt.host(), "", self.txt.port, &self.txt.properties()[..]) {
            Ok(i) => i.enable_addr_auto(),
            Err(e) => {
                tracing::warn!("homekit: mdns record: {e}");
                return;
            }
        };
        self.fullname = info.get_fullname().to_owned();
        if let Err(e) = self.daemon.register(info) {
            tracing::warn!("homekit: mdns register: {e}");
        }
    }

    /// Re-announce with new TXT values (same instance name → record update).
    pub fn update(&mut self, txt: Txt) {
        if txt != self.txt {
            self.txt = txt;
            self.register();
        }
    }
}

impl Drop for Advert {
    fn drop(&mut self) {
        if !self.fullname.is_empty() {
            let _ = self.daemon.unregister(&self.fullname);
        }
    }
}
