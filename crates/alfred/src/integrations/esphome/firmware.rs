//! Alfred's own firmware for boards it knows (`firmware/esphome/shared/`): which versions there
//! are, the files, and the `update` entity that installs a newer one over Wi-Fi.
//!
//! Where it comes from: the signed release manifest (`release.json`, key `firmware`), and
//! `<config>/firmware/` for builds made at home (`scripts/build-firmware.sh`). Files are used only if
//! size and SHA-256 match the manifest. Nothing installs by itself.
//!
//! A board that runs it says so in its project name (`alfred.<firmware id>`). New firmware stays only
//! if Alfred connects to it; otherwise the board goes back to the old one, and [`Slot`] says so.

use super::{ota, Shared};
use crate::core::firmware::{self as updates, feat, Firmware};
use crate::core::{Context, EntityOwner, Hub, ServiceCall};
use crate::i18n::Msg;
use crate::update::Asset;
use anyhow::{anyhow, bail, ensure, Context as _, Result};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Biggest file handed out: the whole flash of a big board.
const MAX_IMAGE: u64 = 16 * 1024 * 1024;
/// A list this old is fetched again.
const KEEP: Duration = Duration::from_secs(6 * 3600);
/// After a failed fetch.
const RETRY: Duration = Duration::from_secs(10 * 60);
/// The board tries for 15 minutes to reach Alfred, restarts into the old firmware, connects.
const COME_BACK: Duration = Duration::from_secs(25 * 60);
const PROJECT: &str = "alfred.";

/// One firmware for one kind of board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Build {
    pub version: String,
    /// `esp32`, `esp32s3`, `esp32c3`, `esp32c6`.
    pub chip: String,
    /// For an update over Wi-Fi.
    pub ota: Asset,
    /// For an empty board, over USB: written from address 0.
    pub factory: Asset,
}

pub type Catalog = BTreeMap<String, Build>;

#[derive(Debug, Clone)]
struct Listed {
    build: Build,
    /// Made at home: the folder. Else from the release.
    dir: Option<PathBuf>,
}

/// The releases' part of the list, kept for a while.
static RELEASED: tokio::sync::Mutex<Option<(Instant, Duration, Catalog)>> = tokio::sync::Mutex::const_new(None);

async fn released() -> Catalog {
    if !crate::update::settings().configured() {
        return Catalog::new();
    }
    let mut kept = RELEASED.lock().await;
    if let Some((_, _, c)) = kept.as_ref().filter(|(at, keep, _)| at.elapsed() < *keep) {
        return c.clone();
    }
    let (keep, list) = match crate::update::released_firmware().await {
        Ok(c) => (KEEP, c),
        Err(e) => {
            tracing::info!("esphome: list of firmware: {e:#}");
            (RETRY, kept.take().map(|(_, _, c)| c).unwrap_or_default())
        }
    };
    *kept = Some((Instant::now(), keep, list.clone()));
    list
}

/// `<config>/firmware/firmware.json`.
fn homemade(config: &Path) -> (PathBuf, Catalog) {
    let dir = config.join("firmware");
    let list = match std::fs::read(dir.join("firmware.json")) {
        Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
            tracing::warn!("esphome: {}: {e}", dir.join("firmware.json").display());
            Catalog::new()
        }),
        Err(_) => Catalog::new(),
    };
    (dir, list)
}

async fn listed(config: &Path) -> BTreeMap<String, Listed> {
    let mut all: BTreeMap<String, Listed> = released().await.into_iter().map(|(id, build)| (id, Listed { build, dir: None })).collect();
    let (dir, own) = homemade(config);
    for (id, build) in own {
        if !all.get(&id).is_some_and(|l| crate::update::newer(&l.build.version, &build.version)) {
            all.insert(id, Listed { build, dir: Some(dir.clone()) });
        }
    }
    all
}

/// Everything that can be installed now, the newest of each.
pub async fn catalog(hub: &Hub) -> Catalog {
    listed(&hub.config_dir).await.into_iter().map(|(id, l)| (id, l.build)).collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Ota,
    Factory,
}

/// A checked file and its version.
pub async fn image(hub: &Hub, id: &str, kind: Kind) -> Result<(String, Vec<u8>)> {
    let l = listed(&hub.config_dir).await.remove(id).ok_or_else(|| anyhow!("there is no firmware '{id}'"))?;
    let a = if kind == Kind::Ota { &l.build.ota } else { &l.build.factory };
    ensure!(a.size > 0 && a.size <= MAX_IMAGE, "wrong size of {}", a.file);
    ensure!(!a.file.contains(['/', '\\']) && !a.file.contains(".."), "bad file name in the list of firmware");
    let data = match &l.dir {
        Some(d) => tokio::fs::read(d.join(&a.file)).await.with_context(|| format!("read {}", a.file))?,
        None => crate::update::fetch_asset(a).await?,
    };
    ensure!(data.len() as u64 == a.size, "{} is incomplete", a.file);
    ensure!(hex::encode(sha2::Sha256::digest(&data)).eq_ignore_ascii_case(&a.sha256), "{} is damaged", a.file);
    Ok((l.build.version, data))
}

/// The firmware id of a board that runs Alfred's own.
pub fn id_of(dev: &super::DeviceInfoResponse) -> Option<&str> {
    dev.project_name.strip_prefix(PROJECT).filter(|i| !i.is_empty())
}

/// A board's `update` entity.
#[derive(Default)]
pub(super) struct Slot {
    pub entity_id: String,
    friendly: String,
    id: String,
    installed: String,
    latest: Option<String>,
    /// While it installs: percent.
    progress: Option<u8>,
    /// Sent to the board; it has not come back yet.
    awaited: Option<String>,
}

impl Slot {
    fn firmware(&self) -> Firmware {
        let latest = self.latest.clone().filter(|l| crate::update::newer(l, &self.installed));
        Firmware {
            installed: Some(self.installed.clone()),
            latest: Some(latest.unwrap_or_else(|| self.installed.clone())),
            title: Some("Alfred".into()),
            release_summary: None,
            release_url: None,
            in_progress: self.progress.is_some(),
            percentage: self.progress.map(f64::from),
            features: feat::INSTALL | feat::PROGRESS,
        }
    }
    pub fn busy(&self) -> bool {
        self.progress.is_some()
    }
}

/// The entity's unique id.
pub(super) fn unique_id(mac: &str) -> String {
    format!("{mac}-alfred-firmware")
}

fn publish(sh: &Shared) {
    let (id, friendly, fw) = {
        let f = sh.firmware.lock();
        if f.entity_id.is_empty() {
            return;
        }
        (f.entity_id.clone(), f.friendly.clone(), f.firmware())
    };
    let friendly = sh.hub.states.get(&id).and_then(|s| s.attributes.get("friendly_name")?.as_str().map(str::to_owned)).unwrap_or(friendly);
    fw.publish(&sh.hub, &id, &friendly, Context::new());
}

/// After each connection: which version runs, whether an update worked, and is there a newer one.
pub(super) fn on_connected(sh: &Arc<Shared>, dev: &super::DeviceInfoResponse, mac: &str, device_id: &str) -> Option<super::AbortOnDrop> {
    let id = id_of(dev)?.to_owned();
    let hub = &sh.hub;
    let name = hub.registry.device(device_id).map_or_else(|| dev.friendly_name.clone(), |d| d.name);
    let friendly = format!("{name} Firmware");
    let owner: Arc<dyn EntityOwner> = Arc::new(super::EsphomeOwner(sh.me.clone()));
    let entity_id = hub.register_entity("esphome", Some(&unique_id(mac)), "update", &friendly, Some(device_id.to_owned()), None, Some(owner));
    let awaited = {
        let mut f = sh.firmware.lock();
        (f.entity_id, f.friendly, f.id, f.installed, f.progress) = (entity_id, friendly, id, dev.project_version.clone(), None);
        f.awaited.take()
    };
    if let Some(v) = awaited {
        if v == dev.project_version {
            tracing::info!("esphome {}: firmware {v} installed", sh.cfg.host);
        } else {
            tracing::warn!("esphome {}: firmware {v} did not work, the board went back to {}", sh.cfg.host, dev.project_version);
            hub.notify_msg(
                Msg::new("esphome.firmware.back.title").p("name", name.clone()),
                Msg::new("esphome.firmware.back.message").p("name", name).p("version", dev.project_version.clone()),
            );
        }
    }
    publish(sh);
    let me = sh.me.clone();
    Some(super::AbortOnDrop(tokio::spawn(async move {
        loop {
            let Some(sh) = me.upgrade() else { return };
            let id = sh.firmware.lock().id.clone();
            let latest = catalog(&sh.hub).await.remove(&id).map(|b| b.version);
            let changed = {
                let mut f = sh.firmware.lock();
                let new = f.latest != latest;
                f.latest = latest;
                new
            };
            if changed {
                publish(&sh);
            }
            drop(sh);
            tokio::time::sleep(RETRY).await;
        }
    })))
}

/// `update.install` / `update.skip` for the board's own entity.
pub(super) async fn handle(sh: &Arc<Shared>, call: &ServiceCall) -> Result<()> {
    let (entity, id) = {
        let f = sh.firmware.lock();
        (f.entity_id.clone(), f.id.clone())
    };
    if updates::skip(&sh.hub, &entity, &call.service, &call.context)? {
        return Ok(());
    }
    if call.service != "install" {
        bail!("unknown service update.{}", call.service);
    }
    updates::check_install(&sh.hub, &entity, &call.data)?;
    let psk = sh.cfg.psk.ok_or_else(|| anyhow!("the board has no key"))?;
    {
        let mut f = sh.firmware.lock();
        if f.busy() {
            bail!("an update is already being installed");
        }
        f.progress = Some(0);
    }
    publish(sh);
    let sh = sh.clone();
    tokio::spawn(async move {
        if let Err(e) = install(&sh, &id, &psk).await {
            tracing::warn!("esphome {}: update: {e:#}", sh.cfg.host);
            sh.firmware.lock().progress = None;
            publish(&sh);
            let name = sh.hub.states.get(&entity).map_or_else(|| sh.cfg.host.clone(), |s| s.name());
            sh.hub.notify_msg(
                Msg::new("esphome.firmware.failed.title").p("name", name),
                Msg::new("esphome.firmware.failed.message").p("error", format!("{e:#}")),
            );
        }
    });
    Ok(())
}

async fn install(sh: &Arc<Shared>, id: &str, psk: &[u8; 32]) -> Result<()> {
    let (version, image) = image(&sh.hub, id, Kind::Ota).await?;
    let shown = std::sync::atomic::AtomicU8::new(0);
    let me = sh.clone();
    ota::install(&sh.cfg.host, sh.ota_port, psk, &image, |p| {
        // Every state goes to the history and to all open apps: steps of 5 % are enough.
        if p >= shown.load(std::sync::atomic::Ordering::Relaxed).saturating_add(5) {
            shown.store(p, std::sync::atomic::Ordering::Relaxed);
            me.firmware.lock().progress = Some(p.min(99));
            publish(&me);
        }
    })
    .await?;
    sh.firmware.lock().awaited = Some(version.clone());
    let me = sh.me.clone();
    tokio::spawn(async move {
        tokio::time::sleep(COME_BACK).await;
        let Some(sh) = me.upgrade() else { return };
        // Back online clears it.
        let gone = sh.firmware.lock().awaited.as_ref() == Some(&version);
        if gone {
            sh.firmware.lock().progress = None;
            sh.mark_unavailable();
            sh.hub.notify_msg(Msg::new("esphome.firmware.gone.title"), Msg::new("esphome.firmware.gone.message").p("name", sh.cfg.host.clone()));
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(dir: &Path, version: &str, data: &[u8]) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("a.bin"), data).unwrap();
        let a = Asset { file: "a.bin".into(), sha256: hex::encode(sha2::Sha256::digest(data)), size: data.len() as u64 };
        let list: Catalog = [("b".to_owned(), Build { version: version.into(), chip: "esp32".into(), ota: a.clone(), factory: a })].into();
        std::fs::write(dir.join("firmware.json"), serde_json::to_vec(&list).unwrap()).unwrap();
    }

    #[tokio::test]
    async fn homemade_files_are_checked() {
        let (h, _d) = crate::testkit::hub();
        assert!(catalog(&h).await.is_empty());
        let dir = h.config_dir.join("firmware");
        put(&dir, "2", b"image");
        assert_eq!(catalog(&h).await["b"].version, "2");
        assert_eq!(image(&h, "b", Kind::Ota).await.unwrap(), ("2".to_owned(), b"image".to_vec()));
        assert!(image(&h, "c", Kind::Ota).await.is_err());
        std::fs::write(dir.join("a.bin"), b"imagE").unwrap();
        assert!(image(&h, "b", Kind::Factory).await.unwrap_err().to_string().contains("damaged"));
        std::fs::write(dir.join("a.bin"), b"im").unwrap();
        assert!(image(&h, "b", Kind::Factory).await.unwrap_err().to_string().contains("incomplete"));
        // A list cannot point outside its folder.
        let text = std::fs::read_to_string(dir.join("firmware.json")).unwrap().replace("a.bin", "../a.bin");
        std::fs::write(dir.join("firmware.json"), text).unwrap();
        assert!(image(&h, "b", Kind::Ota).await.unwrap_err().to_string().contains("bad file name"));
    }

    #[test]
    fn only_a_newer_version_is_offered() {
        let s = |installed: &str, latest: Option<&str>| {
            Slot { installed: installed.into(), latest: latest.map(str::to_owned), ..Default::default() }.firmware().state(None)
        };
        assert_eq!((s("1", Some("2")), s("2", Some("1")), s("2", Some("2")), s("1", None)), ("on", "off", "off", "off"));
        assert_eq!(s("9", Some("10")), "on");
    }
}
