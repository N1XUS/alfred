//! Plugin store: browse plugin indexes ("registries") and install from them.
//!
//! A registry is a JSON document `{ "plugins": [Entry, …] }` served over HTTPS
//! (see docs/registry.md). Entries install from a git repo (optionally pinned to
//! a tag/branch) or from a `.tar.gz` archive whose sha256 must match. A built-in
//! "bundled" registry ships the example plugins inside the binary so the store is
//! useful offline.

use super::{Manifest, PluginInfo, PluginManager};
use anyhow::{anyhow, bail, Context as _, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const BUNDLED: &str = "bundled";
const K_REGISTRIES: &str = "plugins/registries";
const CACHE_TTL: Duration = Duration::from_secs(600);
const MAX_INDEX: usize = 2 * 1024 * 1024;
const MAX_ARCHIVE: usize = 64 * 1024 * 1024;
/// Limits on what a plugin archive may expand to (zip-bomb protection).
pub const MAX_UNPACKED: u64 = 256 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 20_000;

/// Unpack a .tar.gz with caps on total extracted bytes and entry count. Entries are
/// extracted with `unpack_in` (rejects absolute paths and `..`).
pub fn unpack_limited(gz: &[u8], dst: &std::path::Path, max_bytes: u64, max_entries: usize) -> Result<()> {
    use std::io::Read as _;
    // Hard stop on decompressed stream size too (headers/padding included).
    let reader = flate2::read::GzDecoder::new(gz).take(max_bytes.saturating_add(max_bytes / 8 + 1024 * 1024));
    let mut ar = tar::Archive::new(reader);
    let mut total: u64 = 0;
    for (n, entry) in ar.entries()?.enumerate() {
        if n >= max_entries {
            bail!("archive has more than {max_entries} entries");
        }
        let mut entry = entry?;
        total = total.saturating_add(entry.header().size()?);
        if total > max_bytes {
            bail!("archive expands to more than {} MiB", max_bytes / (1024 * 1024));
        }
        entry.unpack_in(dst)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Entry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default, rename = "ref")]
    pub git_ref: Option<String>,
    #[serde(default)]
    pub archive_url: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub arch: Option<Vec<String>>,
    #[serde(default)]
    pub registry: String,
}

#[derive(Deserialize)]
struct Index {
    #[serde(default)]
    plugins: Vec<Entry>,
}

#[cfg(feature = "embed-ui")]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../plugins/examples"]
#[include = "openweather/*"]
#[include = "ping-presence/*"]
#[include = "virtual-thermostat/*"]
struct BundledFiles;

#[cfg(feature = "embed-ui")]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../sdk"]
#[include = "python/alfred_plugin.py"]
#[include = "node/alfred-plugin.mjs"]
struct SdkFiles;

/// (folder, manifest) for each bundled plugin.
fn bundled() -> Vec<(String, Manifest)> {
    #[cfg(feature = "embed-ui")]
    {
        let mut out = vec![];
        for f in BundledFiles::iter() {
            if let Some(dir) = f.strip_suffix("/plugin.toml") {
                if let Some(file) = BundledFiles::get(&f) {
                    if let Ok(m) = toml::from_str::<Manifest>(&String::from_utf8_lossy(&file.data)) {
                        out.push((dir.to_owned(), m));
                    }
                }
            }
        }
        out.sort_by(|a, b| a.1.name.cmp(&b.1.name));
        out
    }
    #[cfg(not(feature = "embed-ui"))]
    {
        vec![]
    }
}

fn bundled_entries() -> Vec<Entry> {
    bundled()
        .into_iter()
        .map(|(_, m)| {
            let rt = m.command.first().map(String::as_str).unwrap_or("");
            let mut tags = vec!["example".to_owned()];
            if rt.starts_with("python") {
                tags.push("python".into());
            } else if rt == "node" {
                tags.push("node".into());
            }
            Entry {
                id: m.id,
                name: m.name,
                description: m.description,
                author: Some(m.author).filter(|a| !a.is_empty()),
                version: m.version,
                homepage: Some(m.homepage).filter(|h| !h.is_empty()),
                tags,
                registry: BUNDLED.into(),
                ..Default::default()
            }
        })
        .collect()
}

/// Only https, or http to this machine (local testing).
pub fn check_url(u: &str) -> Result<url::Url> {
    let url = url::Url::parse(u).with_context(|| format!("invalid URL {u}"))?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    match url.scheme() {
        "https" => Ok(url),
        "http" if local => Ok(url),
        _ => bail!("{u}: registry and archive URLs must use https"),
    }
}

/// A registry on this machine (local testing): it and its entries may use local addresses.
/// Any other registry, its archives and repos: public addresses only (SSRF guard, #49).
fn local_registry(u: &str) -> bool {
    url::Url::parse(u).is_ok_and(|u| matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
}

/// Repo URL for `git clone`: same scheme policy, literal addresses checked (git resolves
/// names itself, so a name pointing at the LAN is not caught here).
fn check_repo(repo: &str, allow_local: bool) -> Result<()> {
    check_url(repo)?;
    crate::net_guard::check_str(repo, allow_local)
}

async fn fetch_limited(url: &str, max: usize, allow_local: bool) -> Result<Vec<u8>> {
    let url = check_url(url)?;
    crate::net_guard::check_url(&url, allow_local)?;
    // Every redirect hop must pass the same https-only check and the address guard.
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            attempt.error("too many redirects")
        } else if let Err(e) = check_url(attempt.url().as_str()).and_then(|u| crate::net_guard::check_url(&u, allow_local)) {
            attempt.error(e.to_string())
        } else {
            attempt.follow()
        }
    });
    let client = crate::net_guard::builder(allow_local).timeout(Duration::from_secs(60)).redirect(policy).build()?;
    let mut resp = client
        .get(url.clone())
        .header("user-agent", concat!("alfred/", env!("CARGO_PKG_VERSION")))
        .send()
        .await
        .map_err(|e| anyhow!("{}", crate::integrations::rest::error_chain(&e)))?
        .error_for_status()?;
    if resp.content_length().is_some_and(|l| l as usize > max) {
        bail!("{url}: response too large");
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        buf.extend_from_slice(&chunk);
        if buf.len() > max {
            bail!("{url}: response too large");
        }
    }
    Ok(buf)
}

/// Compare dotted versions numerically ("1.10.0" > "1.9.2"); falls back to string order.
pub fn newer(a: &str, b: &str) -> bool {
    let p = |s: &str| s.trim_start_matches('v').split(['.', '-', '+']).map(|x| x.parse::<u64>().ok()).collect::<Vec<_>>();
    let (x, y) = (p(a), p(b));
    if x.iter().chain(y.iter()).all(Option::is_some) {
        x > y
    } else {
        a > b
    }
}

/// Cached registry fetch: (fetched at, entries, raw source documents).
type Cache = Option<(Instant, Vec<Entry>, Vec<Value>)>;

pub struct Registry {
    plugins: Arc<PluginManager>,
    cache: Mutex<Cache>,
}

impl Registry {
    pub fn new(plugins: Arc<PluginManager>) -> Arc<Self> {
        Arc::new(Self { plugins, cache: Mutex::new(None) })
    }

    pub fn registries(&self) -> Vec<String> {
        self.plugins.hub().storage.get::<Vec<String>>(K_REGISTRIES).ok().flatten().unwrap_or_default()
    }

    pub fn set_registries(&self, urls: Vec<String>) -> Result<Vec<String>> {
        let mut clean = vec![];
        for u in urls.into_iter().map(|u| u.trim().to_owned()).filter(|u| !u.is_empty()) {
            check_url(&u)?;
            if !clean.contains(&u) {
                clean.push(u);
            }
        }
        self.plugins.hub().storage.set(K_REGISTRIES, &clean)?;
        *self.cache.lock() = None;
        Ok(clean)
    }

    /// Cached entries only, never fetching (stale cache is fine; bundled when empty).
    fn cached_entries(&self) -> (Vec<Entry>, Vec<Value>) {
        match self.cache.lock().as_ref() {
            Some((_, e, errs)) => (e.clone(), errs.clone()),
            None => (bundled_entries(), vec![]),
        }
    }

    async fn entries(&self, refresh: bool) -> (Vec<Entry>, Vec<Value>) {
        if !refresh {
            if let Some((at, e, errs)) = self.cache.lock().as_ref() {
                if at.elapsed() < CACHE_TTL {
                    return (e.clone(), errs.clone());
                }
            }
        }
        let mut all = bundled_entries();
        let mut errors = vec![];
        let fetches = self.registries().into_iter().map(|u| async move {
            let r = async {
                let bytes = fetch_limited(&u, MAX_INDEX, local_registry(&u)).await?;
                let idx: Index = serde_json::from_slice(&bytes).context("invalid registry JSON")?;
                Ok::<_, anyhow::Error>(idx.plugins)
            }
            .await;
            (u, r)
        });
        for (u, r) in futures::future::join_all(fetches).await {
            match r {
                Ok(list) => {
                    for mut e in list {
                        // Same id rules as plugin.toml; skip junk rather than failing the whole index.
                        if e.id.is_empty()
                            || !e.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                            || (e.repo.is_none() && e.archive_url.is_none())
                        {
                            continue;
                        }
                        e.registry = u.clone();
                        all.push(e);
                    }
                }
                Err(e) => errors.push(json!({ "registry": u, "error": format!("{e:#}") })),
            }
        }
        *self.cache.lock() = Some((Instant::now(), all.clone(), errors.clone()));
        (all, errors)
    }

    /// Store listing with install/update status.
    pub async fn listing(&self, refresh: bool) -> Value {
        let (entries, errors) = self.entries(refresh).await;
        self.render_listing(entries, errors)
    }

    /// Listing for non-admins: never triggers registry fetches.
    pub fn listing_cached(&self) -> Value {
        let (entries, errors) = self.cached_entries();
        self.render_listing(entries, errors)
    }

    fn render_listing(&self, entries: Vec<Entry>, errors: Vec<Value>) -> Value {
        let installed: std::collections::HashMap<String, PluginInfo> = self.plugins.list().into_iter().map(|p| (p.id.clone(), p)).collect();
        let plugins: Vec<Value> = entries
            .iter()
            .map(|e| {
                let inst = installed.get(&e.id);
                let mut v = json!(e);
                v["installed"] = json!(inst.is_some());
                v["installed_version"] = json!(inst.map(|p| p.version.clone()));
                v["update_available"] = json!(inst.is_some_and(|p| !e.version.is_empty() && newer(&e.version, &p.version)));
                v
            })
            .collect();
        json!({ "registries": self.registries(), "plugins": plugins, "errors": errors })
    }

    pub async fn install(&self, id: &str, registry: Option<&str>) -> Result<PluginInfo> {
        let (entries, _) = self.entries(false).await;
        let e = entries
            .into_iter()
            .filter(|e| e.id == id && registry.is_none_or(|r| r == e.registry))
            .max_by(|a, b| if newer(&a.version, &b.version) { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Less })
            .ok_or_else(|| anyhow!("plugin {id} not found in any registry"))?;
        if let Some(arch) = &e.arch {
            if !arch.is_empty() && !arch.iter().any(|a| a == std::env::consts::ARCH) {
                bail!("{} does not support this machine ({})", e.name, std::env::consts::ARCH);
            }
        }
        let tmp = self.plugins.plugin_dir().join(format!(".store-{}", ulid::Ulid::new()));
        let result = self.install_entry(&e, &tmp).await;
        let _ = std::fs::remove_dir_all(&tmp);
        let info = result?;
        if info.id != e.id {
            let _ = self.plugins.remove(&info.id).await;
            bail!("registry entry {} installed a plugin with id {}; removed", e.id, info.id);
        }
        Ok(info)
    }

    async fn install_entry(&self, e: &Entry, tmp: &std::path::Path) -> Result<PluginInfo> {
        if e.registry == BUNDLED {
            let (dir, _) = bundled().into_iter().find(|(_, m)| m.id == e.id).ok_or_else(|| anyhow!("bundled plugin missing"))?;
            write_bundled(&dir, tmp)?;
            return self.plugins.install(&tmp.to_string_lossy()).await;
        }
        if let Some(a) = &e.archive_url {
            let want = e.sha256.as_deref().map(str::to_lowercase).ok_or_else(|| anyhow!("archive entries must include sha256"))?;
            let bytes = fetch_limited(a, MAX_ARCHIVE, local_registry(&e.registry)).await?;
            let got = hex::encode(Sha256::digest(&bytes));
            if got != want {
                bail!("checksum mismatch for {}: expected {want}, got {got}", e.id);
            }
            std::fs::create_dir_all(tmp)?;
            let t2 = tmp.to_owned();
            tokio::task::spawn_blocking(move || unpack_limited(&bytes, &t2, MAX_UNPACKED, MAX_ENTRIES)).await?.context("unpacking archive")?;
            // Accept plugin.toml at the root or inside a single top-level folder.
            let root = if tmp.join("plugin.toml").exists() {
                tmp.to_owned()
            } else {
                let dirs: Vec<_> = std::fs::read_dir(tmp)?.filter_map(|d| d.ok()).filter(|d| d.path().join("plugin.toml").exists()).collect();
                match dirs.as_slice() {
                    [one] => one.path(),
                    _ => bail!("archive has no plugin.toml"),
                }
            };
            return self.plugins.install(&root.to_string_lossy()).await;
        }
        if let Some(repo) = &e.repo {
            check_repo(repo, local_registry(&e.registry))?;
            return self.plugins.install_git(repo, e.git_ref.as_deref()).await;
        }
        bail!("entry {} has no repo or archive_url", e.id)
    }
}

#[cfg(feature = "embed-ui")]
fn write_bundled(dir: &str, to: &std::path::Path) -> Result<()> {
    for f in BundledFiles::iter() {
        if let Some(rel) = f.strip_prefix(&format!("{dir}/")) {
            let p = to.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&p, BundledFiles::get(&f).map(|x| x.data.into_owned()).unwrap_or_default())?;
        }
    }
    // Ship the SDK next to the plugin so it runs outside the source tree.
    for f in SdkFiles::iter() {
        let name = f.rsplit('/').next().unwrap_or(&f).to_owned();
        std::fs::write(to.join(name), SdkFiles::get(&f).map(|x| x.data.into_owned()).unwrap_or_default())?;
    }
    Ok(())
}

#[cfg(not(feature = "embed-ui"))]
fn write_bundled(_dir: &str, _to: &std::path::Path) -> Result<()> {
    bail!("bundled plugins are not included in this build")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert!(newer("1.10.0", "1.9.2"));
        assert!(!newer("1.0.0", "1.0.0"));
        assert!(newer("v2", "1.9"));
    }

    /// SSRF guard (#49): registries, archives and repos on public addresses only; a registry
    /// on this machine (local testing) may point at local addresses.
    #[tokio::test]
    async fn fetches_are_guarded() {
        for (u, key) in [
            ("https://192.168.1.2/index.json", "net.error.local_blocked"),
            ("https://[fd00::1]/a.tgz", "net.error.local_blocked"),
            ("https://169.254.169.254/x", "net.error.never"),
        ] {
            let e = fetch_limited(u, 1024, false).await.unwrap_err();
            assert_eq!(crate::i18n::msg_of(&e).map(|m| m.key), Some(key), "{u}: {e:#}");
        }
        let e = fetch_limited("http://169.254.169.254/x", 1024, true).await.unwrap_err();
        assert!(format!("{e:#}").contains("must use https") || crate::i18n::msg_of(&e).is_some_and(|m| m.key == "net.error.never"), "{e:#}");
        let e = fetch_limited("https://169.254.169.254/x", 1024, true).await.unwrap_err();
        assert_eq!(crate::i18n::msg_of(&e).map(|m| m.key), Some("net.error.never"), "{e:#}");
        assert!(local_registry("http://127.0.0.1:9000/i.json") && local_registry("http://localhost/i.json"));
        assert!(!local_registry("https://example.com/i.json") && !local_registry("https://192.168.1.2/i.json"));
        assert!(check_repo("https://10.0.0.5/x/y.git", false).is_err());
        assert!(check_repo("https://github.com/x/y", false).is_ok());
    }

    #[test]
    fn url_policy() {
        assert!(check_url("https://example.com/index.json").is_ok());
        assert!(check_url("http://127.0.0.1:9000/i.json").is_ok());
        assert!(check_url("http://example.com/i.json").is_err());
        assert!(check_url("file:///etc/passwd").is_err());
    }

    fn tgz(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        for (name, data) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, name, &data[..]).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn unpack_caps_size_and_entries() {
        let d = tempfile::tempdir().unwrap();
        let ok = tgz(&[("p/plugin.toml", b"id='x'".to_vec())]);
        unpack_limited(&ok, d.path(), 1024, 10).unwrap();
        assert!(d.path().join("p/plugin.toml").exists());
        let big = tgz(&[("a", vec![0u8; 4096])]);
        assert!(unpack_limited(&big, d.path(), 1024, 10).unwrap_err().to_string().contains("expands"));
        let many: Vec<(String, Vec<u8>)> = (0..5).map(|i| (format!("f{i}"), vec![])).collect();
        let many_ref: Vec<(&str, Vec<u8>)> = many.iter().map(|(n, v)| (n.as_str(), v.clone())).collect();
        assert!(unpack_limited(&tgz(&many_ref), d.path(), 1024, 3).unwrap_err().to_string().contains("entries"));
    }

    #[cfg(feature = "embed-ui")]
    #[test]
    fn bundled_examples_present() {
        let ids: Vec<String> = bundled_entries().into_iter().map(|e| e.id).collect();
        assert!(ids.contains(&"openweather".to_owned()), "{ids:?}");
        let d = tempfile::tempdir().unwrap();
        write_bundled("openweather", d.path()).unwrap();
        assert!(d.path().join("plugin.toml").exists());
        assert!(d.path().join("alfred_plugin.py").exists(), "sdk shipped alongside");
    }
}
