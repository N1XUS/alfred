//! No-sudo updates. The hub (running as the unprivileged `alfred` user) only
//! stages a new binary at `<config>/update/alfred`; the root helper installed
//! by `scripts/install.sh` (`alfred-update.path` → `apply-update.sh`) checks
//! it, installs it, restarts the service and rolls back when the new build
//! does not answer `/api/health`. The helper writes its result to
//! [`STATUS_FILE`].
//!
//! Signed releases (one-tap updates): `scripts/release.sh` publishes `release.json` (version, notes and
//! the sha256 / size of each `alfred-linux-<arch>.tar.gz`) and `release.json.sig`, an Ed25519 signature
//! of its exact bytes made with the release key (`alfred release-keygen` / `alfred release-sign`). The
//! public key and the feed URL are baked into release builds (`ALFRED_RELEASE_PUBKEY`,
//! `ALFRED_RELEASE_FEED`). The feed can be overridden in `alfred.toml` `[update]`; the key only by a
//! root-owned [`KEY_OVERRIDE`] file (the hub can write `alfred.toml`, so it must not choose which
//! builds it trusts). The hub checks the feed once a day and on request, only accepts a correctly
//! signed manifest with a higher version (no downgrades), streams its own architecture's archive to a
//! temp file (64 MiB cap, sha256 on the way; never whole in memory), checks size and sha256 against
//! the manifest, extracts the binary and stages it like an upload; the helper then installs it and
//! rolls back a build that does not start.
//!
//! The root helper does not trust the hub: next to the binary the hub stages its proof, either
//! `alfred.sig` (the release signature of the binary, [`upload_statement`] format; release archives
//! carry it) or `alfred.unsigned` (the owner allowed unsigned builds). The helper checks the signature
//! itself before anything runs the new binary, runs its `--version` in a sandbox, and refreshes the
//! systemd units and itself from a signed build only ([`HOST_FILES`], `alfred host-file <name>`).

use crate::i18n::Msg;
use anyhow::{anyhow, bail, ensure, Context as _, Result};
use base64::Engine as _;
use ed25519_dalek::{Signature, Signer as _, SigningKey, Verifier as _, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest as _;
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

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
    check_head(&data[..data.len().min(64)], data.len() as u64)
}

/// [`check_binary`] from the first 64 bytes and the total size.
fn check_head(data: &[u8], len: u64) -> Result<()> {
    if len > MAX_BYTES as u64 {
        return Err(crate::i18n::error(Msg::new("update.error.too_large").p("mb", MAX_BYTES / 1024 / 1024)));
    }
    if data.len() < 64 || &data[..4] != b"\x7fELF" {
        return Err(crate::i18n::error(Msg::new("update.error.not_executable")));
    }
    let little = data[5] == 1;
    let machine = if little { u16::from_le_bytes([data[18], data[19]]) } else { u16::from_be_bytes([data[18], data[19]]) };
    if let Some(own) = own_machine() {
        if machine != own {
            return Err(crate::i18n::error(Msg::new("update.error.wrong_cpu").p("machine", machine).p("own", own)));
        }
    }
    Ok(())
}

/// `{helper_installed, staged, last, version, release}`: whether no-sudo updates are set up, a build waits,
/// the helper's last result, and the signed release feed (configured, last check, newer version).
pub fn status(config_dir: &Path) -> Value {
    let last = std::fs::read_to_string(STATUS_FILE).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let st = settings();
    let check = CHECK.get().and_then(|c| c.lock().clone());
    let last = last.map(with_helper_i18n);
    json!({
        "helper_installed": Path::new(HELPER_UNIT).exists(),
        "staged": dir(config_dir).join("alfred").exists(),
        "last": last,
        "version": VERSION,
        "release": {
            "configured": st.configured(),
            "feed": st.feed,
            "arch": arch(),
            "check": check,
        },
    })
}

/// The update helper writes fixed English messages (scripts/apply-update.sh); add their key.
fn helper_msg(message: &str) -> Option<Msg> {
    let key = match message {
        "could not read the staged binary" => "update.helper.unreadable",
        "not a Linux executable" => "update.helper.not_executable",
        "binary does not run on this device (wrong architecture?)" => "update.helper.wrong_arch",
        "this build is already installed" => "update.helper.unchanged",
        "not signed with the Alfred release key" => "update.helper.unsigned",
        "release signature does not match" => "update.helper.bad_signature",
        "cannot check release signatures on this device" => "update.helper.no_verifier",
        "new build did not start; previous build restored" => "update.helper.rolled_back",
        "new build did not start and the previous build is not answering either" => "update.helper.failed_both",
        _ => return None,
    };
    Some(Msg::new(key))
}

fn with_helper_i18n(mut last: Value) -> Value {
    if let Some(m) = last.get("message").and_then(Value::as_str).and_then(helper_msg) {
        last["i18n"] = crate::i18n::fields(&[("message", &m)]);
    }
    last
}

/// Root-owned files the update helper keeps in step with the installed build: (name, contents). Built
/// in, so a signed binary vouches for them; the helper reads them with `alfred host-file <name>` from a
/// build whose signature it checked, and never from an unsigned one.
pub const HOST_FILES: &[(&str, &str)] = &[
    ("alfred.service", include_str!("../../../deploy/hub/alfred.service")),
    ("alfred-update.path", include_str!("../../../deploy/hub/alfred-update.path")),
    ("alfred-update.service", include_str!("../../../deploy/hub/alfred-update.service")),
    ("apply-update.sh", include_str!("../../../scripts/apply-update.sh")),
];

/// One of [`HOST_FILES`] by name.
pub fn host_file(name: &str) -> Option<&'static str> {
    HOST_FILES.iter().find(|(n, _)| *n == name).map(|(_, body)| *body)
}

// ---------------------------------------------------------------- signed releases

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Manifest and signature file names in the release feed.
pub const MANIFEST: &str = "release.json";
pub const SIGNATURE: &str = "release.json.sig";
const MAX_MANIFEST: usize = 64 * 1024;
/// A compressed hub archive is smaller than the binary.
const MAX_ARCHIVE: usize = MAX_BYTES;

/// Release feed settings (`alfred.toml` `[update]`, else the values baked into release builds).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Base URL holding `release.json` + `release.json.sig` and the archives
    /// (e.g. `https://github.com/<owner>/<repo>/releases/latest/download`).
    pub feed: Option<String>,
    /// Ed25519 release public key (base64, 32 bytes): baked into release builds, or the root-owned
    /// [`KEY_OVERRIDE`] file. A `public_key` in `alfred.toml` is ignored (see [`configure`]).
    pub public_key: Option<String>,
    /// Check the feed once a day.
    pub check: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let baked = |v: Option<&str>| v.map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
        Self { feed: baked(option_env!("ALFRED_RELEASE_FEED")), public_key: baked(option_env!("ALFRED_RELEASE_PUBKEY")), check: true }
    }
}

impl Settings {
    pub fn configured(&self) -> bool {
        self.feed.is_some() && self.public_key.is_some()
    }
}

static SETTINGS: OnceLock<Settings> = OnceLock::new();
/// Result of the last feed check (in memory).
static CHECK: OnceLock<parking_lot::Mutex<Option<Check>>> = OnceLock::new();

/// Root-owned release key override (one line, base64). Only used when the file and its folder belong
/// to root and nobody else can write them: the hub user must never pick the key it is checked with.
pub const KEY_OVERRIDE: &str = "/etc/alfred/release-key.pub";

/// Set the feed settings once at startup (`s` from `alfred.toml`; missing fields fall back to the
/// baked-in values). The release key comes from [`KEY_OVERRIDE`] or the build, never from `s`.
pub fn configure(s: Settings) {
    let _ = SETTINGS.set(resolve(s, Path::new(KEY_OVERRIDE), &owner_and_mode));
}

/// Owner uid and permission bits of a path (followed if it is a link).
pub type OwnerMode = dyn Fn(&Path) -> std::io::Result<(u32, u32)>;

#[cfg(unix)]
fn owner_and_mode(p: &Path) -> std::io::Result<(u32, u32)> {
    use std::os::unix::fs::MetadataExt as _;
    let m = std::fs::metadata(p)?;
    Ok((m.uid(), m.mode()))
}

#[cfg(not(unix))]
fn owner_and_mode(p: &Path) -> std::io::Result<(u32, u32)> {
    std::fs::metadata(p).map(|_| (u32::MAX, 0o777))
}

/// [`configure`] with the override path and the owner check as parameters (tests).
fn resolve(s: Settings, key_file: &Path, meta: &OwnerMode) -> Settings {
    let d = Settings::default();
    if s.public_key.is_some() {
        tracing::warn!("update: the release key in alfred.toml [update] is ignored; an override belongs in {KEY_OVERRIDE} (owned by root)");
    }
    let public_key = key_override(key_file, meta).or(d.public_key);
    Settings { feed: s.feed.or(d.feed), public_key, check: s.check }
}

/// The key in `path` when root owns it and its folder and neither is writable by group or others.
fn key_override(path: &Path, meta: &OwnerMode) -> Option<String> {
    let trusted = |p: &Path| matches!(meta(p), Ok((0, mode)) if mode & 0o022 == 0);
    match meta(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!("update: ignoring {}: {e}", path.display());
            return None;
        }
        Ok(_) => {}
    }
    if !trusted(path) || !path.parent().is_some_and(trusted) {
        tracing::warn!("update: ignoring {}: it and its folder must belong to root and be writable by root only", path.display());
        return None;
    }
    let key = std::fs::read_to_string(path).ok()?.trim().to_owned();
    if b64().decode(&key).map(|k| k.len()) != Ok(32) {
        tracing::warn!("update: ignoring {}: not an Ed25519 public key (base64)", path.display());
        return None;
    }
    Some(key)
}

pub fn settings() -> Settings {
    SETTINGS.get().cloned().unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    pub file: String,
    pub sha256: String,
    pub size: u64,
}

/// `release.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub published: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    /// By architecture: `armv7`, `aarch64`, `x86_64`.
    pub assets: BTreeMap<String, Asset>,
    /// ESP32 boards' firmware by id (`integrations::esphome::firmware`).
    #[serde(default)]
    pub firmware: crate::integrations::esphome::firmware::Catalog,
}

/// The last feed check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub at: chrono::DateTime<chrono::Utc>,
    /// A newer signed release for this device.
    pub available: Option<Available>,
    pub error: Option<String>,
    /// `{ "error": <key>, "params": … }` when the error is a hub message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub i18n: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Available {
    pub version: String,
    pub published: Option<String>,
    pub notes: Option<String>,
    pub size: u64,
}

/// Release asset architecture of this build.
pub fn arch() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "arm" => Some("armv7"),
        "aarch64" => Some("aarch64"),
        "x86_64" => Some("x86_64"),
        _ => None,
    }
}

/// `a` is a higher version than `b` (numeric dot parts; a pre-release suffix sorts below its release).
pub fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| {
        let v = v.trim().trim_start_matches('v');
        let (core, pre) = v.split_once('-').map_or((v, None), |(c, p)| (c, Some(p.to_owned())));
        let nums: Vec<u64> = core.split('.').map(|p| p.parse().unwrap_or(0)).collect();
        (nums, pre)
    };
    let (mut x, xp) = parse(a);
    let (mut y, yp) = parse(b);
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    match x.cmp(&y) {
        std::cmp::Ordering::Equal => matches!((xp, yp), (None, Some(_))),
        o => o == std::cmp::Ordering::Greater,
    }
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// A new release key pair: (secret, public), base64.
pub fn keygen() -> (String, String) {
    let mut seed = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut seed);
    let k = SigningKey::from_bytes(&seed);
    (b64().encode(k.to_bytes()), b64().encode(k.verifying_key().to_bytes()))
}

fn signing_key(secret: &str) -> Result<SigningKey> {
    let b: [u8; 32] = b64().decode(secret.trim()).ok().and_then(|v| v.try_into().ok()).ok_or_else(|| anyhow!("not an Alfred release secret key"))?;
    Ok(SigningKey::from_bytes(&b))
}

/// The public key (base64) of a secret key.
pub fn public_of(secret: &str) -> Result<String> {
    Ok(b64().encode(signing_key(secret)?.verifying_key().to_bytes()))
}

/// Ed25519 signature of `data` (base64).
pub fn sign(secret: &str, data: &[u8]) -> Result<String> {
    Ok(b64().encode(signing_key(secret)?.sign(data).to_bytes()))
}

/// Check a base64 signature of `data` against a base64 public key.
pub fn verify(public_key: &str, data: &[u8], sig: &str) -> Result<()> {
    let pk: [u8; 32] = b64().decode(public_key.trim()).ok().and_then(|v| v.try_into().ok()).ok_or_else(|| anyhow!("the release public key is not valid"))?;
    let pk = VerifyingKey::from_bytes(&pk).map_err(|_| anyhow!("the release public key is not valid"))?;
    let sig: [u8; 64] = b64().decode(sig.trim()).ok().and_then(|v| v.try_into().ok()).ok_or_else(|| anyhow!("the release signature is malformed"))?;
    pk.verify(data, &Signature::from_bytes(&sig)).map_err(|_| anyhow!("the release signature does not match: not published with the Alfred release key"))
}

/// Parse a manifest after checking its signature.
pub fn verified_manifest(public_key: &str, data: &[u8], sig: &[u8]) -> Result<Manifest> {
    verify(public_key, data, std::str::from_utf8(sig).unwrap_or_default())?;
    serde_json::from_slice(data).context("release.json is not a valid manifest")
}

/// `feed` + `/name`; only https, except to this machine (local testing).
fn feed_url(feed: &str, name: &str) -> Result<String> {
    let u = reqwest::Url::parse(feed).context("update feed is not a URL")?;
    let local = matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]" | "::1"));
    ensure!(u.scheme() == "https" || (u.scheme() == "http" && local), "the update feed must use https");
    Ok(format!("{}/{name}", feed.trim_end_matches('/')))
}

/// Overall time allowed for one manifest / signature / package download.
const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

fn client() -> Result<reqwest::Client> {
    Ok(crate::integrations::public_http().clone())
}

/// GET with a size cap.
async fn fetch(c: &reqwest::Client, url: &str, max: usize) -> Result<Vec<u8>> {
    let mut r = c.get(url).timeout(DOWNLOAD_TIMEOUT).send().await.with_context(|| crate::i18n::MsgError(Msg::new("update.error.unreachable").p("url", url)))?;
    ensure!(r.status().is_success(), "{url}: HTTP {}", r.status());
    ensure!(r.content_length().is_none_or(|n| n as usize <= max), "{url} is too large");
    let mut out = Vec::new();
    while let Some(chunk) = r.chunk().await? {
        out.extend_from_slice(&chunk);
        ensure!(out.len() <= max, "{url} is too large");
    }
    Ok(out)
}

/// The signed manifest from the feed and this device's asset.
async fn latest(st: &Settings) -> Result<(Manifest, Option<Asset>)> {
    let (Some(feed), Some(pk)) = (st.feed.as_deref(), st.public_key.as_deref()) else { return Err(crate::i18n::error(Msg::new("update.error.no_feed"))) };
    let c = client()?;
    let data = fetch(&c, &feed_url(feed, MANIFEST)?, MAX_MANIFEST).await?;
    let sig = fetch(&c, &feed_url(feed, SIGNATURE)?, 1024).await?;
    let m = verified_manifest(pk, &data, &sig)?;
    let a = arch().and_then(|a| m.assets.get(a).cloned());
    Ok((m, a))
}

/// The ESP32 firmware listed in the newest signed release.
pub async fn released_firmware() -> Result<crate::integrations::esphome::firmware::Catalog> {
    Ok(latest(&settings()).await?.0.firmware)
}

/// A release file named in the signed manifest (at most its signed size; the caller checks the hash).
pub async fn fetch_asset(a: &Asset) -> Result<Vec<u8>> {
    let st = settings();
    let feed = st.feed.as_deref().ok_or_else(|| crate::i18n::error(Msg::new("update.error.no_feed")))?;
    fetch(&client()?, &feed_url(feed, &a.file)?, usize::try_from(a.size)?).await
}

/// Check the feed now; remembers and returns the result.
pub async fn check() -> Check {
    let st = settings();
    let now = chrono::Utc::now();
    let c = match latest(&st).await {
        Ok((m, a)) => {
            let available = match a {
                Some(a) if newer(&m.version, VERSION) => Some(Available { version: m.version, published: m.published, notes: m.notes, size: a.size }),
                _ => None,
            };
            Check { at: now, available, error: None, i18n: None }
        }
        Err(e) => {
            tracing::info!("update: check failed: {e:#}");
            Check { at: now, available: None, error: Some(format!("{e:#}")), i18n: crate::i18n::msg_of(&e).map(|m| crate::i18n::fields(&[("error", m)])) }
        }
    };
    *CHECK.get_or_init(Default::default).lock() = Some(c.clone());
    c
}

/// A newer release found by the last check.
pub fn available() -> Option<Available> {
    CHECK.get().and_then(|c| c.lock().as_ref().and_then(|c| c.available.clone()))
}

/// The `alfred` binary from a release archive (`alfred-<version>-linux-<arch>/alfred`).
pub fn extract_binary(archive: &[u8]) -> Result<Vec<u8>> {
    let mut t = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for e in t.entries().context("not a release archive")? {
        let mut e = e?;
        let path = e.path()?.into_owned();
        let top = path.components().count() == 2;
        if top && path.file_name().is_some_and(|n| n == "alfred") && e.header().entry_type().is_file() {
            ensure!(e.size() as usize <= MAX_BYTES, "the hub binary in the archive is too large");
            let mut out = Vec::with_capacity(e.size() as usize);
            e.by_ref().take(MAX_BYTES as u64 + 1).read_to_end(&mut out)?;
            return Ok(out);
        }
    }
    bail!("the release archive has no hub binary")
}

/// Download, verify and stage the newest signed release (the helper installs it and restarts the hub).
pub async fn install(config_dir: &Path) -> Result<String> {
    install_from(&settings(), config_dir, true).await
}

async fn install_from(st: &Settings, config_dir: &Path, need_helper: bool) -> Result<String> {
    install_with(st, config_dir, need_helper, MAX_ARCHIVE).await
}

/// [`install_from`] with the archive size cap as a parameter (tests use a small one).
async fn install_with(st: &Settings, config_dir: &Path, need_helper: bool, max: usize) -> Result<String> {
    let (m, a) = latest(st).await?;
    if !newer(&m.version, VERSION) {
        return Err(crate::i18n::error(Msg::new("update.error.up_to_date").p("version", VERSION).p("latest", m.version.clone())));
    }
    let a = a.ok_or_else(|| {
        crate::i18n::error(Msg::new("update.error.no_build").p("version", m.version.clone()).p("arch", arch().unwrap_or(std::env::consts::ARCH)))
    })?;
    ensure!(!a.file.contains('/') && !a.file.contains(".."), "bad asset name in the manifest");
    // Never more than the signed size: a feed that sends extra bytes is cut off early.
    let max = max.min(usize::try_from(a.size).unwrap_or(usize::MAX).saturating_add(1));
    let tmp = TempFile(dir(config_dir).join(format!("download-{}.part", ulid::Ulid::new())));
    let (len, sha) = fetch_to_file(&client()?, &feed_url(st.feed.as_deref().unwrap_or_default(), &a.file)?, &tmp.0, max).await?;
    if len != a.size {
        return Err(crate::i18n::error(Msg::new("update.error.size_mismatch").p("got", len).p("size", a.size)));
    }
    if !sha.eq_ignore_ascii_case(&a.sha256) {
        return Err(crate::i18n::error(Msg::new("update.error.checksum")));
    }
    let dir = config_dir.to_owned();
    let version = m.version.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        // The archive was checked against the signed manifest (size + sha256): unpack from disk.
        let bin = TempFile(tmp.0.with_extension("bin"));
        let sig = extract_binary_to(&tmp.0, &bin.0)?;
        stage_file_in(&dir, &bin.0, need_helper, &sig.map_or(Proof::None, Proof::Signature))
    })
    .await??;
    tracing::warn!("update: staged signed release {version}");
    Ok(version)
}

/// A temp file removed when dropped (download done, failed or cancelled).
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// GET `url` into `path` chunk by chunk (at most `max` bytes, SHA-256 computed on the way), so a
/// release archive never sits whole in memory (#52). Returns (length, hex sha256). Over the cap:
/// `update.error.too_large`. The caller removes `path` (see [`TempFile`]).
async fn fetch_to_file(c: &reqwest::Client, url: &str, path: &Path, max: usize) -> Result<(u64, String)> {
    use tokio::io::AsyncWriteExt as _;
    let too_large = || crate::i18n::error(Msg::new("update.error.too_large").p("mb", MAX_BYTES / 1024 / 1024));
    let mut r = c.get(url).timeout(DOWNLOAD_TIMEOUT).send().await.with_context(|| crate::i18n::MsgError(Msg::new("update.error.unreachable").p("url", url)))?;
    ensure!(r.status().is_success(), "{url}: HTTP {}", r.status());
    if r.content_length().is_some_and(|n| n > max as u64) {
        return Err(too_large());
    }
    if let Some(d) = path.parent() {
        tokio::fs::create_dir_all(d).await.with_context(|| format!("create {}", d.display()))?;
    }
    let mut f = tokio::fs::File::create(path).await.with_context(|| format!("write {}", path.display()))?;
    let mut hash = sha2::Sha256::new();
    let mut len = 0u64;
    while let Some(chunk) = r.chunk().await? {
        len += chunk.len() as u64;
        if len > max as u64 {
            return Err(too_large());
        }
        hash.update(&chunk);
        f.write_all(&chunk).await?;
    }
    f.sync_all().await?;
    Ok((len, hex::encode(hash.finalize())))
}

/// Check the feed a few minutes after start, then daily (when configured and on).
pub fn start_checker(hub: Arc<crate::core::Hub>) {
    let st = settings();
    if !st.configured() || !st.check {
        return;
    }
    let weak = Arc::downgrade(&hub);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(300)).await;
        loop {
            if weak.upgrade().is_none() {
                break;
            }
            let c = check().await;
            if let Some(a) = c.available {
                tracing::info!("update: Alfred {} is available", a.version);
            }
            tokio::time::sleep(std::time::Duration::from_secs(24 * 3600)).await;
        }
    });
}

// ---------------------------------------------------------------- manual uploads (#51)

/// Request header carrying the detached signature of an uploaded build (`<archive>.sig`).
pub const SIG_HEADER: &str = "x-alfred-signature";
const K_ALLOW_UNSIGNED: &str = "update/allow_unsigned";

/// What a detached upload signature signs: a domain tag and the file's SHA-256, so the hub can
/// hash while streaming and a `release.json` signature never passes for an archive's.
pub fn upload_statement(sha256_hex: &str) -> Vec<u8> {
    format!("alfred-upload-v1 sha256:{}", sha256_hex.to_ascii_lowercase()).into_bytes()
}

/// Detached signature (base64) of a build file for manual upload (`alfred release-sign --upload`).
pub fn sign_upload(secret: &str, data: &[u8]) -> Result<String> {
    sign(secret, &upload_statement(&hex::encode(sha2::Sha256::digest(data))))
}

/// Owner's developer switch: accept uploaded builds without a release signature (default off).
pub fn allow_unsigned(storage: &crate::core::storage::Storage) -> bool {
    storage.get(K_ALLOW_UNSIGNED).ok().flatten().unwrap_or(false)
}

pub fn set_allow_unsigned(storage: &crate::core::storage::Storage, on: bool) -> Result<()> {
    storage.set(K_ALLOW_UNSIGNED, &on)
}

/// Accept an uploaded build with this SHA-256: its detached signature must verify against the
/// release key; without one only when unsigned builds are allowed. `Ok(true)` = signed.
pub fn verify_upload(public_key: Option<&str>, sha256_hex: &str, sig: Option<&str>, allow_unsigned: bool) -> Result<bool> {
    match sig.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sig) => {
            let Some(pk) = public_key else { return Err(crate::i18n::error(Msg::new("update.error.no_key"))) };
            verify(pk, &upload_statement(sha256_hex), sig).map_err(|_| crate::i18n::error(Msg::new("update.error.bad_signature")))?;
            Ok(true)
        }
        None if allow_unsigned => Ok(false),
        None => Err(crate::i18n::error(Msg::new("update.error.unsigned"))),
    }
}

/// What the root update helper gets to trust a staged build with (staged next to it).
#[derive(Debug, Clone, PartialEq)]
pub enum Proof {
    /// Release signature of the binary itself ([`upload_statement`] of its sha256): `alfred.sig`.
    Signature(String),
    /// The owner allowed unsigned builds in Settings: `alfred.unsigned`. The helper installs such a
    /// build, but never refreshes the systemd units or itself from it.
    OwnerAllowedUnsigned,
    /// Nothing: the helper refuses the build.
    None,
}

/// Staged next to the binary: its release signature / the owner's "unsigned is fine".
pub const STAGED_SIG: &str = "alfred.sig";
pub const STAGED_UNSIGNED: &str = "alfred.unsigned";

/// Stage an uploaded build streamed to `src`: a release archive (`alfred-linux-<arch>.tar.gz`, the
/// binary and its `alfred.sig` are extracted) or a bare `alfred` binary. Call [`verify_upload`] first;
/// `upload_sig` is the signature it accepted (a bare binary's own release signature).
pub fn stage_upload(config_dir: &Path, src: &Path, upload_sig: Option<&str>, allow_unsigned: bool) -> Result<()> {
    stage_upload_in(config_dir, src, true, upload_sig, allow_unsigned)
}

fn stage_upload_in(config_dir: &Path, src: &Path, need_helper: bool, upload_sig: Option<&str>, allow_unsigned: bool) -> Result<()> {
    let proof = |sig: Option<String>| match sig {
        Some(s) => Proof::Signature(s),
        None if allow_unsigned => Proof::OwnerAllowedUnsigned,
        None => Proof::None,
    };
    let mut magic = [0u8; 2];
    let n = std::fs::File::open(src)?.read(&mut magic)?;
    if n < 2 || magic != [0x1f, 0x8b] {
        return stage_file_in(config_dir, src, need_helper, &proof(upload_sig.map(str::to_owned)));
    }
    let bin = src.with_extension("bin");
    let res = extract_binary_to(src, &bin).and_then(|sig| stage_file_in(config_dir, &bin, need_helper, &proof(sig)));
    let _ = std::fs::remove_file(&bin);
    res
}

/// [`extract_binary`] from a file into a file (streamed, never whole in RAM); also returns the
/// binary's release signature (`alfred.sig` next to it in the archive) when there is one.
fn extract_binary_to(archive: &Path, out: &Path) -> Result<Option<String>> {
    let mut t = tar::Archive::new(flate2::read::GzDecoder::new(std::io::BufReader::new(std::fs::File::open(archive)?)));
    let (mut found, mut sig) = (false, None);
    for e in t.entries().context("not a release archive")? {
        let mut e = e?;
        let path = e.path()?.into_owned();
        if path.components().count() != 2 || !e.header().entry_type().is_file() {
            continue;
        }
        if path.file_name().is_some_and(|n| n == "alfred") && !found {
            ensure!(e.size() <= MAX_BYTES as u64, "the hub binary in the archive is too large");
            let mut f = std::fs::File::create(out)?;
            std::io::copy(&mut e.by_ref().take(MAX_BYTES as u64 + 1), &mut f)?;
            f.sync_all()?;
            found = true;
        } else if path.file_name().is_some_and(|n| n == STAGED_SIG) && sig.is_none() && e.size() <= 1024 {
            let mut s = String::new();
            e.by_ref().take(1024).read_to_string(&mut s)?;
            sig = Some(s.trim().to_owned()).filter(|s| !s.is_empty());
        }
    }
    ensure!(found, "the release archive has no hub binary");
    Ok(sig)
}

/// Temp path for an uploaded build being received (in the update folder, so staging is a rename).
pub fn upload_temp(config_dir: &Path) -> PathBuf {
    dir(config_dir).join(format!("upload-{}.part", ulid::Ulid::new()))
}

/// Stage a hub binary at `src` (see [`upload_temp`]) with its [`Proof`]; moved, not copied. The proof
/// goes first: the helper starts when `alfred` appears.
fn stage_file_in(config_dir: &Path, src: &Path, need_helper: bool, proof: &Proof) -> Result<()> {
    let mut head = [0u8; 64];
    let mut f = std::fs::File::open(src)?;
    let len = f.metadata()?.len();
    let n = f.read(&mut head)?;
    check_head(&head[..n], len)?;
    if need_helper && !Path::new(HELPER_UNIT).exists() {
        return Err(crate::i18n::error(Msg::new("update.error.no_helper")));
    }
    let d = dir(config_dir);
    std::fs::create_dir_all(&d).with_context(|| format!("create {}", d.display()))?;
    for stale in [STAGED_SIG, STAGED_UNSIGNED] {
        match std::fs::remove_file(d.join(stale)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).context("stage the build"),
            _ => {}
        }
    }
    let put = |name: &str, body: &str| -> Result<()> {
        let tmp = d.join(format!(".{name}.part"));
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, d.join(name))?;
        Ok(())
    };
    match proof {
        Proof::Signature(sig) => put(STAGED_SIG, &format!("{}\n", sig.trim())).context("stage the build")?,
        Proof::OwnerAllowedUnsigned => put(STAGED_UNSIGNED, "allowed by the owner in Settings\n").context("stage the build")?,
        Proof::None => {}
    }
    std::fs::rename(src, d.join("alfred")).context("stage the build")?;
    tracing::warn!("update: staged a new hub build ({len} bytes); the update helper installs it and restarts the hub");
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
        let e = check_binary(&elf).unwrap_err();
        assert!(e.to_string().contains("another processor"));
        let m = crate::i18n::msg_of(&e).unwrap();
        assert_eq!((m.key, m.params["own"].as_u64()), ("update.error.wrong_cpu", Some(u64::from(own))));
        assert_eq!(crate::i18n::msg_of(&check_binary(b"#!/bin/sh\n").unwrap_err()).unwrap().key, "update.error.not_executable");
    }

    #[test]
    fn helper_messages_get_keys() {
        let v = with_helper_i18n(json!({ "state": "rolled_back", "message": "new build did not start; previous build restored" }));
        assert_eq!(v["i18n"]["message"], "update.helper.rolled_back");
        assert_eq!(Msg::new("update.helper.rolled_back").en(), "new build did not start; previous build restored");
        // A version (installing / installed) or an unknown text stays as it is.
        assert!(with_helper_i18n(json!({ "state": "installed", "message": "0.2.0" })).get("i18n").is_none());
    }

    fn fake_elf() -> Vec<u8> {
        let mut elf = vec![7u8; 4096];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[5] = 1;
        elf[18..20].copy_from_slice(&own_machine().unwrap_or(62).to_le_bytes());
        elf
    }

    fn archive(bin: &[u8]) -> Vec<u8> {
        archive_with(bin, None)
    }

    /// A release archive; `sig` = the binary's release signature (`alfred.sig`, as release.sh packs it).
    fn archive_with(bin: &[u8], sig: Option<&str>) -> Vec<u8> {
        let mut t = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        let sig = sig.map(|s| format!("{s}\n"));
        let mut files = vec![("alfred-9.0.0-linux-x/VERSION", b"9.0.0\n".as_slice()), ("alfred-9.0.0-linux-x/alfred", bin)];
        if let Some(s) = &sig {
            files.push(("alfred-9.0.0-linux-x/alfred.sig", s.as_bytes()));
        }
        for (path, data) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o755);
            h.set_cksum();
            t.append_data(&mut h, path, data).unwrap();
        }
        t.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn signatures_and_versions() {
        let (secret, public) = keygen();
        assert_eq!(public_of(&secret).unwrap(), public);
        let sig = sign(&secret, b"manifest").unwrap();
        verify(&public, b"manifest", &sig).unwrap();
        assert!(verify(&public, b"manifest!", &sig).unwrap_err().to_string().contains("does not match"));
        let (_, other) = keygen();
        assert!(verify(&other, b"manifest", &sig).is_err(), "another key");
        assert!(verify(&public, b"manifest", "junk").is_err());
        assert!(newer("0.2.0", "0.1.9") && newer("0.10.0", "0.9.0") && newer("v1.0", "0.9.9") && newer("1.0.0", "1.0.0-rc1"));
        assert!(!newer("0.1.0", "0.1.0") && !newer("0.1.0", "0.2.0") && !newer("1.0.0-rc1", "1.0.0"));
        assert!(feed_url("http://example.com/x", MANIFEST).is_err(), "plain http only to this machine");
        assert_eq!(feed_url("https://example.com/dl/", MANIFEST).unwrap(), "https://example.com/dl/release.json");
        assert!(feed_url("http://127.0.0.1:9/f", MANIFEST).is_ok());
        assert_eq!(extract_binary(&archive(b"bin")).unwrap(), b"bin");
    }

    #[test]
    fn stages_an_uploaded_file_by_moving_it() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = upload_temp(dir.path());
        std::fs::create_dir_all(tmp.parent().unwrap()).unwrap();
        std::fs::write(&tmp, b"#!/bin/sh\n").unwrap();
        assert_eq!(crate::i18n::msg_of(&stage_file_in(dir.path(), &tmp, false, &Proof::None).unwrap_err()).unwrap().key, "update.error.not_executable");
        std::fs::write(&tmp, fake_elf()).unwrap();
        stage_file_in(dir.path(), &tmp, false, &Proof::None).unwrap();
        assert!(!tmp.exists());
        assert_eq!(std::fs::read(dir.path().join("update/alfred")).unwrap(), fake_elf());
    }

    #[test]
    fn uploads_need_a_release_signature_unless_allowed() {
        // Throwaway key made here; the real release key is never read.
        let (secret, public) = keygen();
        let tarball = archive(&fake_elf());
        let sha = hex::encode(sha2::Sha256::digest(&tarball));
        let sig = sign_upload(&secret, &tarball).unwrap();
        assert!(verify_upload(Some(&public), &sha, Some(&sig), false).unwrap(), "signed");
        let key = |r: Result<bool>| crate::i18n::msg_of(&r.unwrap_err()).unwrap().key;
        // Another file, another key, a release.json signature, no signature, no key.
        assert_eq!(key(verify_upload(Some(&public), &hex::encode(sha2::Sha256::digest(b"x")), Some(&sig), true)), "update.error.bad_signature");
        let (evil, _) = keygen();
        assert_eq!(key(verify_upload(Some(&public), &sha, Some(&sign_upload(&evil, &tarball).unwrap()), true)), "update.error.bad_signature");
        assert_eq!(key(verify_upload(Some(&public), &sha, Some(&sign(&secret, &tarball).unwrap()), true)), "update.error.bad_signature");
        assert_eq!(key(verify_upload(Some(&public), &sha, None, false)), "update.error.unsigned");
        assert_eq!(key(verify_upload(Some(&public), &sha, Some(" "), false)), "update.error.unsigned");
        assert_eq!(key(verify_upload(None, &sha, Some(&sig), false)), "update.error.no_key");
        // The owner's developer switch lets an unsigned build through (not a bad signature).
        assert!(!verify_upload(Some(&public), &sha, None, true).unwrap());
        assert!(verify_upload(None, &sha, None, true).is_ok());
    }

    #[test]
    fn stages_an_uploaded_archive_or_binary() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("update/alfred");
        let put = |data: &[u8]| {
            let p = upload_temp(dir.path());
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, data).unwrap();
            p
        };
        let tmp = put(&archive(&fake_elf()));
        stage_upload_in(dir.path(), &tmp, false, None, false).unwrap();
        assert_eq!(std::fs::read(&staged).unwrap(), fake_elf());
        std::fs::remove_file(&staged).unwrap();
        let tmp = put(&fake_elf());
        stage_upload_in(dir.path(), &tmp, false, None, false).unwrap();
        assert_eq!(std::fs::read(&staged).unwrap(), fake_elf());
        std::fs::remove_file(&staged).unwrap();
        // An archive without a binary, or with a script: nothing staged, no leftovers but the upload.
        assert!(stage_upload_in(dir.path(), &put(&archive(b"#!/bin/sh\n")), false, None, false).is_err());
        assert!(!staged.exists());
        assert!(std::fs::read_dir(dir.path().join("update")).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".bin")));
    }

    /// The root helper gets the proof next to the binary: the release signature of the binary (from the
    /// archive, or a bare binary's accepted upload signature), or the owner's "unsigned is fine".
    #[test]
    fn stages_the_proof_for_the_root_helper() {
        let (secret, _) = keygen();
        let bin_sig = sign_upload(&secret, &fake_elf()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let up = dir.path().join("update");
        let put = |data: &[u8]| {
            let p = upload_temp(dir.path());
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, data).unwrap();
            p
        };
        let read = |n: &str| std::fs::read_to_string(up.join(n)).ok();

        // A signed release archive carries alfred.sig: staged as is, even with unsigned builds allowed.
        stage_upload_in(dir.path(), &put(&archive_with(&fake_elf(), Some(&bin_sig))), false, Some("archive-sig"), true).unwrap();
        assert_eq!(read(STAGED_SIG).as_deref().map(str::trim), Some(bin_sig.as_str()));
        assert_eq!(read(STAGED_UNSIGNED), None);
        assert_eq!(std::fs::read(up.join("alfred")).unwrap(), fake_elf());

        // A bare binary with its accepted signature; a leftover marker from before is gone.
        std::fs::write(up.join(STAGED_UNSIGNED), "old").unwrap();
        stage_upload_in(dir.path(), &put(&fake_elf()), false, Some(&bin_sig), false).unwrap();
        assert_eq!(read(STAGED_SIG).as_deref().map(str::trim), Some(bin_sig.as_str()));
        assert_eq!(read(STAGED_UNSIGNED), None);

        // Unsigned, allowed by the owner: the marker, no signature (the stale one is removed).
        stage_upload_in(dir.path(), &put(&fake_elf()), false, None, true).unwrap();
        assert_eq!(read(STAGED_SIG), None);
        assert!(read(STAGED_UNSIGNED).is_some());

        // An archive without alfred.sig (older release), unsigned not allowed: no proof at all.
        stage_upload_in(dir.path(), &put(&archive(&fake_elf())), false, Some("archive-sig"), false).unwrap();
        assert_eq!((read(STAGED_SIG), read(STAGED_UNSIGNED)), (None, None));
        // No half-written proof files left behind.
        assert!(std::fs::read_dir(&up).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with(".alfred")));
    }

    /// `alfred.toml` (written by the hub) cannot choose the release key; a root-owned file can.
    #[test]
    fn release_key_override_only_from_a_root_owned_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("release-key.pub");
        let (_, theirs) = keygen();
        let (_, ours) = keygen();
        std::fs::write(&file, format!("{ours}\n")).unwrap();
        let toml = Settings { feed: Some("https://example.com/f".into()), public_key: Some(theirs.clone()), check: true };
        let baked = Settings::default().public_key;
        // Simulated owner and mode: (uid, mode) of the file and of its folder.
        let with = |file_meta: (u32, u32), dir_meta: (u32, u32)| {
            let f = file.clone();
            let meta = move |p: &Path| -> std::io::Result<(u32, u32)> {
                if p == f {
                    Ok(file_meta)
                } else {
                    Ok(dir_meta)
                }
            };
            resolve(toml.clone(), &file, &meta)
        };
        // Root's file, root's folder, writable by root only: used. The alfred.toml key never is.
        let r = with((0, 0o100644), (0, 0o40755));
        assert_eq!(r.public_key.as_deref(), Some(ours.as_str()));
        assert_eq!(r.feed.as_deref(), Some("https://example.com/f"), "the feed may still come from alfred.toml");
        for (file_meta, dir_meta) in [
            ((999, 0o100644), (0, 0o40755)), // the hub user's file
            ((0, 0o100664), (0, 0o40755)),   // group-writable
            ((0, 0o100646), (0, 0o40755)),   // world-writable
            ((0, 0o100644), (999, 0o40755)), // in the hub user's folder
            ((0, 0o100644), (0, 0o40777)),   // in a folder anyone can write
        ] {
            assert_eq!(with(file_meta, dir_meta).public_key, baked, "{file_meta:?} {dir_meta:?}");
        }
        // No file: the baked-in key (none in test builds), not alfred.toml's.
        assert_eq!(resolve(toml.clone(), &dir.path().join("none"), &owner_and_mode).public_key, baked);
        // Not a key.
        std::fs::write(&file, "junk").unwrap();
        assert_eq!(with((0, 0o100644), (0, 0o40755)).public_key, baked);
        // The real check: a file the test user owns is not root's.
        #[cfg(unix)]
        if unsafe { libc::geteuid() } != 0 {
            std::fs::write(&file, &ours).unwrap();
            assert_eq!(resolve(toml, &file, &owner_and_mode).public_key, baked);
        }
    }

    /// The units the update helper installs from a signed build (deploy/hub/*). `systemd-analyze` is
    /// not available everywhere, so this pins the hardening the hub service must keep.
    #[test]
    fn shipped_units_keep_the_service_hardening() {
        let unit = host_file("alfred.service").unwrap();
        let directives: Vec<(&str, &str)> =
            unit.lines().map(str::trim).filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim())).collect();
        let get = |k: &str| directives.iter().filter(|(d, _)| *d == k).map(|(_, v)| *v).collect::<Vec<_>>().join(" ");
        // Ping uses unprivileged ICMP (or TCP): no raw sockets. Only low ports are allowed.
        assert_eq!(get("AmbientCapabilities"), "CAP_NET_BIND_SERVICE");
        assert_eq!(get("CapabilityBoundingSet"), "CAP_NET_BIND_SERVICE");
        assert!(directives.iter().all(|(_, v)| !v.contains("CAP_NET_RAW") && !v.contains("CAP_NET_ADMIN")));
        for (k, v) in [
            ("User", "alfred"),
            ("NoNewPrivileges", "true"),
            ("ProtectSystem", "strict"),
            ("ProtectHome", "true"),
            ("PrivateTmp", "true"),
            ("ProtectKernelTunables", "true"),
            ("ProtectKernelModules", "true"),
            ("ProtectKernelLogs", "true"),
            ("ProtectControlGroups", "true"),
            ("ProtectHostname", "true"),
            ("RestrictNamespaces", "true"),
            ("RestrictRealtime", "true"),
            ("RestrictSUIDSGID", "true"),
            ("LockPersonality", "true"),
            ("SystemCallArchitectures", "native"),
            ("SystemCallFilter", "@system-service"),
            ("SystemCallErrorNumber", "EPERM"),
            ("UMask", "0077"),
            ("RestrictAddressFamilies", "AF_UNIX AF_INET AF_INET6 AF_NETLINK AF_BLUETOOTH"),
        ] {
            assert_eq!(get(k), v, "{k}");
        }
        // Plugins with a JIT (node), serial / audio / camera devices: these stay off.
        for k in ["MemoryDenyWriteExecute", "PrivateDevices", "DeviceAllow", "ProtectClock"] {
            assert_eq!(get(k), "", "{k}");
        }
        let helper = host_file("alfred-update.service").unwrap();
        for d in ["NoNewPrivileges=yes", "ProtectSystem=strict", "ProtectHome=yes", "PrivateTmp=yes", "SystemCallFilter=@system-service"] {
            assert!(helper.lines().any(|l| l.trim() == d), "alfred-update.service: {d}");
        }
        assert!(host_file("apply-update.sh").unwrap().starts_with("#!/usr/bin/env bash"));
        assert!(host_file("alfred.service").unwrap().contains("[Service]") && host_file("nope").is_none());
    }

    /// A local feed: release.json (+ .sig) and the archive.
    async fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
        let mut app = axum::Router::new();
        for (name, body) in files {
            app = app.route(&format!("/{name}"), axum::routing::get(move || async move { body.clone() }));
        }
        crate::testkit::serve_url(app).await
    }

    fn manifest(version: &str, tarball: &[u8]) -> Vec<u8> {
        let mut assets = BTreeMap::new();
        assets.insert(
            arch().unwrap_or("x86_64").to_owned(),
            Asset { file: "alfred-linux.tar.gz".into(), sha256: hex::encode(sha2::Sha256::digest(tarball)), size: tarball.len() as u64 },
        );
        serde_json::to_vec(&Manifest { version: version.into(), published: None, notes: Some("Faster".into()), assets, firmware: Default::default() }).unwrap()
    }

    #[tokio::test]
    async fn installs_only_a_signed_newer_release_with_matching_checksum() {
        let (secret, public) = keygen();
        let tarball = archive(&fake_elf());
        let good = manifest("99.0.0", &tarball);
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("update/alfred");
        let st = |feed: String| Settings { feed: Some(feed), public_key: Some(public.clone()), check: true };

        // Signed, newer, matching: staged.
        let feed = serve(vec![
            ("release.json", good.clone()),
            ("release.json.sig", sign(&secret, &good).unwrap().into_bytes()),
            ("alfred-linux.tar.gz", tarball.clone()),
        ])
        .await;
        assert_eq!(install_from(&st(feed), dir.path(), false).await.unwrap(), "99.0.0");
        assert_eq!(std::fs::read(&staged).unwrap(), fake_elf());
        std::fs::remove_file(&staged).unwrap();

        // The binary's own signature in the archive goes to the root helper.
        let bin_sig = sign_upload(&secret, &fake_elf()).unwrap();
        let signed_tar = archive_with(&fake_elf(), Some(&bin_sig));
        let m = manifest("99.0.0", &signed_tar);
        let feed =
            serve(vec![("release.json", m.clone()), ("release.json.sig", sign(&secret, &m).unwrap().into_bytes()), ("alfred-linux.tar.gz", signed_tar)]).await;
        install_from(&st(feed), dir.path(), false).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("update").join(STAGED_SIG)).unwrap().trim(), bin_sig);
        assert!(!dir.path().join("update").join(STAGED_UNSIGNED).exists());
        std::fs::remove_file(&staged).unwrap();

        // Signed by someone else.
        let (evil, _) = keygen();
        let feed = serve(vec![
            ("release.json", good.clone()),
            ("release.json.sig", sign(&evil, &good).unwrap().into_bytes()),
            ("alfred-linux.tar.gz", tarball.clone()),
        ])
        .await;
        assert!(install_from(&st(feed), dir.path(), false).await.unwrap_err().to_string().contains("signature does not match"));

        // Correctly signed, but the archive was swapped.
        let other = archive(b"\x7fELF-not-the-same");
        let feed =
            serve(vec![("release.json", good.clone()), ("release.json.sig", sign(&secret, &good).unwrap().into_bytes()), ("alfred-linux.tar.gz", other)]).await;
        assert!(install_from(&st(feed), dir.path(), false).await.is_err());

        // An old signed release (downgrade / replay).
        let old = manifest("0.0.1", &tarball);
        let feed =
            serve(vec![("release.json", old.clone()), ("release.json.sig", sign(&secret, &old).unwrap().into_bytes()), ("alfred-linux.tar.gz", tarball)]).await;
        assert!(install_from(&st(feed), dir.path(), false).await.unwrap_err().to_string().contains("up to date"));
        assert!(!staged.exists());
    }

    /// Files left in `<config>/update/` besides a staged `alfred`.
    fn leftovers(config: &Path) -> Vec<String> {
        std::fs::read_dir(config.join("update"))
            .map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n != "alfred").collect())
            .unwrap_or_default()
    }

    /// The archive streams to a temp file (hashed on the way, capped), never whole in memory (#52).
    #[tokio::test]
    async fn online_install_streams_the_archive_to_disk() {
        let (secret, public) = keygen();
        let tarball = archive(&fake_elf());
        let good = manifest("99.0.0", &tarball);
        let sig = sign(&secret, &good).unwrap().into_bytes();
        let st = |feed: String| Settings { feed: Some(feed), public_key: Some(public.clone()), check: true };

        // Success: staged, the temp download is gone.
        let dir = tempfile::tempdir().unwrap();
        let feed = serve(vec![("release.json", good.clone()), ("release.json.sig", sig.clone()), ("alfred-linux.tar.gz", tarball.clone())]).await;
        assert_eq!(install_with(&st(feed.clone()), dir.path(), false, MAX_ARCHIVE).await.unwrap(), "99.0.0");
        assert_eq!(std::fs::read(dir.path().join("update/alfred")).unwrap(), fake_elf());
        assert_eq!(leftovers(dir.path()), Vec::<String>::new());

        // Over the cap (a chunked body with no length up front): translated error, temp removed.
        let dir = tempfile::tempdir().unwrap();
        let big: Vec<u8> = vec![0u8; 256 * 1024];
        let app = axum::Router::new()
            .route(
                "/release.json",
                axum::routing::get({
                    let g = good.clone();
                    move || async move { g.clone() }
                }),
            )
            .route(
                "/release.json.sig",
                axum::routing::get({
                    let s = sig.clone();
                    move || async move { s.clone() }
                }),
            )
            .route(
                "/alfred-linux.tar.gz",
                axum::routing::get(move || {
                    let big = big.clone();
                    async move {
                        axum::body::Body::from_stream(futures::stream::iter(big.chunks(8192).map(|c| Ok::<_, std::io::Error>(c.to_vec())).collect::<Vec<_>>()))
                    }
                }),
            );
        let feed2 = crate::testkit::serve_url(app).await;
        let e = install_with(&st(feed2), dir.path(), false, 64 * 1024).await.unwrap_err();
        assert_eq!(crate::i18n::msg_of(&e).map(|m| m.key), Some("update.error.too_large"), "{e:#}");
        assert_eq!(leftovers(dir.path()), Vec::<String>::new());
        assert!(!dir.path().join("update/alfred").exists());

        // Checksum mismatch (archive swapped): refused, temp removed.
        let dir = tempfile::tempdir().unwrap();
        let other = archive(b"\x7fELF-not-the-same");
        let feed3 = serve(vec![("release.json", good.clone()), ("release.json.sig", sig.clone()), ("alfred-linux.tar.gz", other)]).await;
        assert!(install_with(&st(feed3), dir.path(), false, MAX_ARCHIVE).await.is_err());
        assert_eq!(leftovers(dir.path()), Vec::<String>::new());
        assert!(!dir.path().join("update/alfred").exists());
    }
}
