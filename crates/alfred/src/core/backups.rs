//! Backups: archive the database + config files into `.backups/`, on demand or on
//! a schedule, with retention, optional encryption and an optional off-device copy
//! (a mounted folder and/or a WebDAV server such as a NAS or Nextcloud).
//!
//! Archive: `alfred-backup-YYYYMMDD-HHMMSS.tar.gz` holding a consistent snapshot
//! of `alfred.redb` plus the non-hidden files of the config dir.
//!
//! Encrypted archive (`.tar.gz.enc`): `ALFREDENC1` ‖ salt(16) ‖ nonce prefix(19),
//! then chunks of `len:u32be ‖ ciphertext`. Key = Argon2id(password, salt).
//! XChaCha20-Poly1305, nonce = prefix ‖ chunk counter:u32be ‖ last-flag:u8, so
//! reordering, dropping or truncating chunks fails authentication.

use super::Hub;
use crate::i18n::Msg;
use anyhow::{anyhow, bail, ensure, Context as _, Result};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use chrono::{DateTime, Datelike, NaiveTime, TimeZone, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const K_CONFIG: &str = "backups/config";
const K_STATUS: &str = "backups/status";
const K_REMOTE: &str = "backups/webdav_sent";
const MAGIC: &[u8] = b"ALFREDENC1";
const CHUNK: usize = 1 << 20;
const MAX_KEEP: u32 = 100;
pub const ENTITY: &str = "sensor.backup_last";
/// File the hub restores from before opening the database on the next start.
pub const PENDING: &str = ".restore-pending.tar.gz";

static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Every {
    Daily,
    Weekly,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebDav {
    pub url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    /// SSRF guard (#49): the URL may be a local network address (NAS on the LAN, this machine).
    #[serde(default)]
    pub allow_local: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "daily")]
    pub every: Every,
    /// Local time, "HH:MM".
    #[serde(default = "default_at")]
    pub at: String,
    /// 0 = Monday … 6 = Sunday (weekly only).
    #[serde(default)]
    pub weekday: u32,
    #[serde(default = "default_keep")]
    pub keep: u32,
    /// Encrypt archives with this password. Never returned by the API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// Also copy each archive into this folder (e.g. a mounted NAS share).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webdav: Option<WebDav>,
    /// When the schedule was last switched on; occurrences before it are not "missed".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<DateTime<Utc>>,
}

fn daily() -> Every {
    Every::Daily
}
fn default_at() -> String {
    "03:30".into()
}
fn default_keep() -> u32 {
    7
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            every: Every::Daily,
            at: default_at(),
            weekday: 0,
            keep: default_keep(),
            password: None,
            copy_to: None,
            webdav: None,
            since: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    pub last_attempt: Option<DateTime<Utc>>,
    pub last_ok: Option<DateTime<Utc>>,
    pub last_name: Option<String>,
    pub last_size: Option<u64>,
    pub last_error: Option<String>,
    /// Copy/upload problems of the last backup (the local archive is still fine).
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub failures: u32,
    pub retry_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Info {
    pub name: String,
    pub size_bytes: u64,
    pub encrypted: bool,
    pub created: Option<DateTime<Utc>>,
}

pub fn dir(hub: &Hub) -> PathBuf {
    hub.config_dir.join(".backups")
}

pub fn config(hub: &Hub) -> Config {
    hub.storage.get(K_CONFIG).ok().flatten().unwrap_or_default()
}

pub fn status(hub: &Hub) -> Status {
    hub.storage.get(K_STATUS).ok().flatten().unwrap_or_default()
}

/// Config as the API/AI see it: secrets replaced by flags, plus next run.
pub fn public_config(hub: &Hub) -> Value {
    let c = config(hub);
    let mut v = serde_json::to_value(&c).unwrap_or_default();
    let o = v.as_object_mut().expect("object");
    o.remove("password");
    o.remove("since");
    o.insert("encrypted".into(), json!(c.password.is_some()));
    if let Some(w) = &c.webdav {
        o.insert("webdav".into(), json!({ "url": w.url, "username": w.username, "has_password": !w.password.is_empty(), "allow_local": w.allow_local }));
    }
    o.insert("next".into(), json!(next_run(&c, hub.core_config().tz(), Utc::now())));
    v
}

/// Same scheme, host and port (default ports filled in).
fn same_origin(a: &str, b: &str) -> bool {
    match (reqwest::Url::parse(a), reqwest::Url::parse(b)) {
        (Ok(a), Ok(b)) => a.scheme() == b.scheme() && a.host_str() == b.host_str() && a.port_or_known_default() == b.port_or_known_default(),
        _ => false,
    }
}

/// Apply a partial update. `password` / `webdav.password`: string sets, null clears,
/// absent keeps (for the same server and user only).
pub fn update_config(hub: &Hub, patch: &Value) -> Result<Config> {
    let old = config(hub);
    let mut v = serde_json::to_value(&old)?;
    let o = v.as_object_mut().expect("object");
    let Some(p) = patch.as_object() else { bail!("expected an object") };
    for (k, val) in p {
        match k.as_str() {
            "enabled" | "every" | "at" | "weekday" | "keep" | "copy_to" | "password" => {
                o.insert(k.clone(), val.clone());
            }
            "webdav" => {
                if val.is_null() {
                    o.remove("webdav");
                    continue;
                }
                let mut w = val.clone();
                if w.get("allow_local").is_none() {
                    w["allow_local"] = json!(old.webdav.as_ref().is_some_and(|p| p.allow_local));
                }
                if w.get("password").is_none() {
                    // The saved password goes only to the server it was saved for: a new
                    // address (scheme, host, port) or user needs it entered again.
                    if let Some(prev) = old.webdav.as_ref().filter(|p| {
                        same_origin(&p.url, w.get("url").and_then(Value::as_str).unwrap_or_default())
                            && w.get("username").and_then(Value::as_str).is_none_or(|u| u == p.username)
                    }) {
                        w["password"] = json!(prev.password);
                    }
                } else if w["password"].is_null() {
                    w["password"] = json!("");
                }
                o.insert(k.clone(), w);
            }
            _ => bail!("unknown backup setting '{k}'"),
        }
    }
    let mut c: Config = serde_json::from_value(v).context("invalid backup settings")?;
    parse_at(&c.at)?;
    ensure!(c.weekday < 7, "weekday must be 0 (Monday) … 6 (Sunday)");
    ensure!((1..=MAX_KEEP).contains(&c.keep), "keep must be 1…{MAX_KEEP}");
    if c.password.as_deref() == Some("") {
        c.password = None;
    }
    if let Some(pw) = &c.password {
        ensure!(pw.chars().count() >= 8, "encryption password must have at least 8 characters");
    }
    if c.copy_to.as_deref().is_some_and(|s| s.trim().is_empty()) {
        c.copy_to = None;
    }
    if let Some(f) = &c.copy_to {
        if !Path::new(f).is_absolute() {
            return Err(crate::i18n::error(Msg::new("backups.error.folder_absolute")));
        }
    }
    if let Some(w) = &c.webdav {
        if !(w.url.starts_with("http://") || w.url.starts_with("https://")) {
            return Err(crate::i18n::error(Msg::new("backups.error.webdav_url")));
        }
        crate::net_guard::check_str(&w.url, w.allow_local)?;
    }
    if c.enabled && (!old.enabled || old.at != c.at || old.every != c.every || old.weekday != c.weekday) {
        c.since = Some(Utc::now());
    }
    hub.storage.set(K_CONFIG, &c)?;
    Ok(c)
}

fn parse_at(at: &str) -> Result<NaiveTime> {
    NaiveTime::parse_from_str(at, "%H:%M").with_context(|| format!("invalid time '{at}', expected HH:MM"))
}

/// Latest scheduled occurrence at or before `now`.
fn last_occurrence(c: &Config, tz: chrono_tz::Tz, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let t = parse_at(&c.at).ok()?;
    let today = now.with_timezone(&tz).date_naive();
    (0..8).map(|d| today - chrono::Duration::days(d)).filter(|d| c.every == Every::Daily || d.weekday().num_days_from_monday() == c.weekday).find_map(|d| {
        let at = tz.from_local_datetime(&d.and_time(t)).earliest()?.with_timezone(&Utc);
        (at <= now).then_some(at)
    })
}

pub fn next_run(c: &Config, tz: chrono_tz::Tz, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if !c.enabled {
        return None;
    }
    let t = parse_at(&c.at).ok()?;
    let today = now.with_timezone(&tz).date_naive();
    (0..9).map(|d| today + chrono::Duration::days(d)).filter(|d| c.every == Every::Daily || d.weekday().num_days_from_monday() == c.weekday).find_map(|d| {
        let at = tz.from_local_datetime(&d.and_time(t)).earliest()?.with_timezone(&Utc);
        (at > now).then_some(at)
    })
}

/// Whether a scheduled backup should run now: a missed/current occurrence not yet
/// attempted (also after the hub was off), or a pending retry after a failure.
pub fn due(c: &Config, st: &Status, tz: chrono_tz::Tz, now: DateTime<Utc>) -> bool {
    if !c.enabled {
        return false;
    }
    if st.retry_at.is_some_and(|r| r <= now) {
        return true;
    }
    let Some(occ) = last_occurrence(c, tz, now) else { return false };
    let since = c.since.unwrap_or(DateTime::<Utc>::MIN_UTC);
    occ > since && st.last_attempt.is_none_or(|a| a < occ)
}

pub fn valid_name(name: &str) -> bool {
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^alfred-backup-[A-Za-z0-9-]{1,64}\.tar\.gz(\.enc)?$").expect("regex"));
    RE.is_match(name)
}

pub fn path_of(hub: &Hub, name: &str) -> Result<PathBuf> {
    ensure!(valid_name(name), "invalid backup name");
    let p = dir(hub).join(name);
    ensure!(p.is_file(), "backup not found");
    Ok(p)
}

fn created_from_name(name: &str) -> Option<DateTime<Utc>> {
    let stamp = name.strip_prefix("alfred-backup-")?.get(..15)?;
    chrono::NaiveDateTime::parse_from_str(stamp, "%Y%m%d-%H%M%S").ok().map(|n| n.and_utc())
}

fn list_in(dir: &Path) -> Vec<Info> {
    let mut v: Vec<Info> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    let meta = e.metadata().ok()?;
                    (valid_name(&name) && meta.is_file()).then(|| Info {
                        encrypted: name.ends_with(".enc"),
                        created: created_from_name(&name).or_else(|| meta.modified().ok().map(DateTime::<Utc>::from)),
                        size_bytes: meta.len(),
                        name,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| b.created.cmp(&a.created).then(b.name.cmp(&a.name)));
    v
}

/// Archives in `.backups/`, newest first.
pub fn list(hub: &Hub) -> Vec<Info> {
    list_in(&dir(hub))
}

pub fn delete(hub: &Hub, name: &str) -> Result<()> {
    std::fs::remove_file(path_of(hub, name)?)?;
    Ok(())
}

/// Delete all but the newest `keep` archives in `dir`.
fn prune(dir: &Path, keep: u32) -> Vec<String> {
    list_in(dir).into_iter().skip(keep.max(1) as usize).filter_map(|i| std::fs::remove_file(dir.join(&i.name)).ok().map(|_| i.name)).collect()
}

/// Write the plain tar.gz of database snapshot + config files to `path`.
fn write_archive(hub: &Hub, path: &Path) -> Result<()> {
    let cfg_dir = &hub.config_dir;
    let snap = cfg_dir.join(format!(".backup-{}.redb", ulid::Ulid::new()));
    hub.storage.export_to(&snap)?;
    let res = (|| -> Result<()> {
        let f = std::fs::File::create(path)?;
        // Level 3: most of the size win at a fraction of the CPU (matters on a Pi).
        let gz = flate2::write::GzEncoder::new(f, flate2::Compression::new(3));
        let mut tar = tar::Builder::new(gz);
        tar.append_path_with_name(&snap, "alfred.redb")?;
        for entry in std::fs::read_dir(cfg_dir)? {
            let e = entry?;
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with('.') || n == "logs" || n == "update" || n.ends_with(".redb") || n.ends_with(".pre-restore") || n.ends_with(".pre-reset") {
                continue;
            }
            if e.file_type()?.is_dir() && n == "voice" {
                append_voice(&mut tar, &e.path())?;
            } else if e.file_type()?.is_dir() {
                tar.append_dir_all(&n, e.path())?;
            } else {
                tar.append_path_with_name(e.path(), &n)?;
            }
        }
        tar.into_inner()?.finish()?.sync_all()?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&snap);
    res
}

/// File names in a fresh archive.
#[cfg(test)]
pub fn archive_names_for_test(hub: &Hub) -> Vec<String> {
    let path = hub.config_dir.join(".test.tar.gz");
    write_archive(hub, &path).unwrap();
    let mut a = tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(&path).unwrap()));
    a.entries().unwrap().map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned()).collect()
}

/// `voice/` without the speech engine and models: up to 160 MB that can be downloaded again
/// (the UI offers it after a restore).
fn append_voice<W: Write>(tar: &mut tar::Builder<W>, dir: &Path) -> Result<()> {
    tar.append_dir("voice", dir)?;
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let name = Path::new("voice").join(e.file_name());
        if e.file_name() == "engine" {
            continue;
        }
        if e.file_type()?.is_dir() {
            tar.append_dir_all(name, e.path())?;
        } else {
            tar.append_path_with_name(e.path(), name)?;
        }
    }
    Ok(())
}

fn derive_key(password: &str, salt: &[u8]) -> Result<Key> {
    let mut key = Key::default();
    argon2::Argon2::default().hash_password_into(password.as_bytes(), salt, &mut key).map_err(|e| anyhow::anyhow!("key derivation: {e}"))?;
    Ok(key)
}

fn nonce(prefix: &[u8; 19], counter: u32, last: bool) -> XNonce {
    let mut n = [0u8; 24];
    n[..19].copy_from_slice(prefix);
    n[19..23].copy_from_slice(&counter.to_be_bytes());
    n[23] = last as u8;
    XNonce::from(n)
}

/// Read up to `buf.len()` bytes (fewer only at EOF).
fn fill(r: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

pub fn encrypt(mut src: impl Read, mut dst: impl Write, password: &str) -> Result<()> {
    let mut salt = [0u8; 16];
    let mut prefix = [0u8; 19];
    rand::thread_rng().fill_bytes(&mut salt);
    rand::thread_rng().fill_bytes(&mut prefix);
    let cipher = XChaCha20Poly1305::new(&derive_key(password, &salt)?);
    dst.write_all(MAGIC)?;
    dst.write_all(&salt)?;
    dst.write_all(&prefix)?;
    let mut cur = vec![0u8; CHUNK];
    let mut next = vec![0u8; CHUNK];
    let mut n = fill(&mut src, &mut cur)?;
    let mut counter = 0u32;
    loop {
        let m = if n == CHUNK { fill(&mut src, &mut next)? } else { 0 };
        let last = m == 0;
        let ct = cipher.encrypt(&nonce(&prefix, counter, last), &cur[..n]).map_err(|_| anyhow::anyhow!("encryption failed"))?;
        dst.write_all(&(ct.len() as u32).to_be_bytes())?;
        dst.write_all(&ct)?;
        if last {
            break;
        }
        std::mem::swap(&mut cur, &mut next);
        n = m;
        counter = counter.checked_add(1).context("archive too large")?;
    }
    dst.flush()?;
    Ok(())
}

pub fn decrypt(mut src: impl Read, mut dst: impl Write, password: &str) -> Result<()> {
    let mut head = [0u8; 10 + 16 + 19];
    src.read_exact(&mut head).context("not an encrypted Alfred backup")?;
    ensure!(&head[..10] == MAGIC, "not an encrypted Alfred backup");
    let prefix: [u8; 19] = head[26..].try_into().expect("len");
    let cipher = XChaCha20Poly1305::new(&derive_key(password, &head[10..26])?);
    let mut counter = 0u32;
    loop {
        let mut len = [0u8; 4];
        src.read_exact(&mut len).context("backup is truncated")?;
        let len = u32::from_be_bytes(len) as usize;
        ensure!(len <= CHUNK + 16, "backup is corrupt");
        let mut ct = vec![0u8; len];
        src.read_exact(&mut ct).context("backup is truncated")?;
        // The last chunk is the one that authenticates with the last flag set.
        if let Ok(pt) = cipher.decrypt(&nonce(&prefix, counter, true), ct.as_slice()) {
            dst.write_all(&pt)?;
            if fill(&mut src, &mut [0u8; 1])? != 0 {
                return Err(corrupt());
            }
            break;
        }
        let pt = cipher.decrypt(&nonce(&prefix, counter, false), ct.as_slice()).map_err(|_| {
            if counter == 0 {
                crate::i18n::error(Msg::new("backups.error.wrong_password"))
            } else {
                corrupt()
            }
        })?;
        dst.write_all(&pt)?;
        counter = counter.checked_add(1).ok_or_else(corrupt)?;
    }
    dst.flush()?;
    Ok(())
}

/// "backup is corrupt" (translatable).
fn corrupt() -> anyhow::Error {
    crate::i18n::error(Msg::new("backups.error.corrupt"))
}

pub fn is_encrypted(path: &Path) -> bool {
    let mut b = [0u8; 10];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut b)).is_ok() && b == MAGIC
}

/// Turn `archive` (plain or encrypted) into a plain tar.gz at `out`, checking it
/// holds an `alfred.redb`.
pub fn prepare_restore(archive: &Path, password: Option<&str>, out: &Path) -> Result<()> {
    if is_encrypted(archive) {
        let Some(pw) = password.filter(|p| !p.is_empty()) else { return Err(crate::i18n::error(Msg::new("backups.error.password_needed"))) };
        let src = std::io::BufReader::new(std::fs::File::open(archive)?);
        let dst = std::io::BufWriter::new(std::fs::File::create(out)?);
        if let Err(e) = decrypt(src, dst, pw) {
            let _ = std::fs::remove_file(out);
            return Err(e);
        }
    } else if archive != out {
        std::fs::copy(archive, out)?;
    }
    let ok = (|| -> Result<bool> {
        let f = std::fs::File::open(out)?;
        let mut a = tar::Archive::new(flate2::read::GzDecoder::new(f));
        for e in a.entries()? {
            if e?.path()?.as_os_str() == "alfred.redb" {
                return Ok(true);
            }
        }
        Ok(false)
    })();
    if !matches!(ok, Ok(true)) {
        let _ = std::fs::remove_file(out);
        return Err(crate::i18n::error(Msg::new("backups.error.not_alfred")));
    }
    Ok(())
}

/// Stage a stored backup to be restored when the hub restarts.
pub async fn stage_restore(hub: &Arc<Hub>, name: &str, password: Option<String>) -> Result<()> {
    let src = path_of(hub, name)?;
    let out = hub.config_dir.join(PENDING);
    tokio::task::spawn_blocking(move || prepare_restore(&src, password.as_deref(), &out)).await?
}

/// Largest backup upload accepted.
pub const MAX_UPLOAD: u64 = 1024 * 1024 * 1024;

/// Temp path for an upload in progress: in `.backups/` (saving is a rename), never listed.
pub fn upload_temp(hub: &Hub) -> PathBuf {
    dir(hub).join(format!(".upload-{}.part", ulid::Ulid::new()))
}

/// Keep an uploaded archive (streamed to `tmp`, see [`upload_temp`]) in `.backups/` and return its name.
pub fn save_upload(hub: &Hub, tmp: &Path) -> Result<String> {
    let mut head = [0u8; 10];
    let n = std::fs::File::open(tmp)?.read(&mut head)?;
    let head = &head[..n];
    let enc = head.starts_with(MAGIC);
    if !(enc || head.starts_with(&[0x1f, 0x8b])) {
        return Err(crate::i18n::error(Msg::new("backups.error.not_archive")));
    }
    let d = dir(hub);
    std::fs::create_dir_all(&d)?;
    let name = format!("alfred-backup-{}-uploaded.tar.gz{}", Utc::now().format("%Y%m%d-%H%M%S"), if enc { ".enc" } else { "" });
    std::fs::rename(tmp, d.join(&name))?;
    Ok(name)
}

fn copy_to_folder(src: &Path, name: &str, folder: &str, keep: u32) -> Result<()> {
    let to = Path::new(folder);
    ensure!(to.is_dir(), "folder {folder} does not exist or is not mounted");
    let tmp = to.join(format!(".{name}.part"));
    std::fs::copy(src, &tmp)?;
    std::fs::rename(&tmp, to.join(name))?;
    prune(to, keep);
    Ok(())
}

async fn upload_webdav(hub: &Hub, w: &WebDav, src: &Path, name: &str, keep: u32) -> Result<()> {
    crate::net_guard::check_str(&w.url, w.allow_local)?;
    let client = crate::net_guard::client(w.allow_local, std::time::Duration::from_secs(600));
    let base = w.url.trim_end_matches('/');
    let auth = |r: reqwest::RequestBuilder| if w.username.is_empty() { r } else { r.basic_auth(&w.username, Some(&w.password)) };
    let body = tokio::fs::read(src).await?;
    let r = auth(client.put(format!("{base}/{name}")))
        .body(body)
        .send()
        .await
        .map_err(|e| anyhow!("WebDAV upload failed: {}", crate::integrations::rest::error_chain(&e.without_url())))?;
    ensure!(r.status().is_success(), "WebDAV upload failed: HTTP {}", r.status());
    let mut sent: Vec<String> = hub.storage.get(K_REMOTE)?.unwrap_or_default();
    sent.retain(|n| n != name);
    sent.push(name.to_owned());
    while sent.len() > keep.max(1) as usize {
        let old = sent.remove(0);
        if let Err(e) = auth(client.delete(format!("{base}/{old}"))).send().await {
            tracing::warn!("backups: WebDAV delete of {old} failed: {e}");
        }
    }
    hub.storage.set(K_REMOTE, &sent)?;
    Ok(())
}

/// Make a backup now (manual or scheduled): archive, encrypt, copy off-device,
/// apply retention, record status. One at a time.
pub async fn run(hub: &Arc<Hub>, scheduled: bool) -> Result<Info> {
    let _guard = RUNNING.lock().await;
    let c = config(hub);
    let now = Utc::now();
    hub.snapshot_states();
    let res = make(hub, &c).await;
    let mut st = status(hub);
    st.last_attempt = Some(now);
    match &res {
        Ok((info, warnings)) => {
            st.last_ok = Some(now);
            st.last_name = Some(info.name.clone());
            st.last_size = Some(info.size_bytes);
            st.last_error = None;
            st.warnings = warnings.clone();
            st.failures = 0;
            st.retry_at = None;
            if !warnings.is_empty() {
                hub.notify_msg(
                    crate::i18n::Msg::new("notify.backup_not_copied.title"),
                    crate::i18n::Msg::new("notify.backup_not_copied.message").p("name", info.name.clone()).p("warnings", warnings.join("; ")),
                );
            }
        }
        Err(e) => {
            st.last_error = Some(format!("{e:#}"));
            st.failures += 1;
            st.retry_at = (scheduled && st.failures < 3).then(|| now + chrono::Duration::hours(1));
            hub.notify_msg(
                crate::i18n::Msg::new("notify.backup_failed.title"),
                crate::i18n::Msg::new("notify.backup_failed.message").p("error", format!("{e:#}")).p("retry", if st.retry_at.is_some() { "yes" } else { "no" }),
            );
        }
    }
    hub.storage.set(K_STATUS, &st)?;
    publish(hub, &st);
    res.map(|(i, _)| i)
}

async fn make(hub: &Arc<Hub>, c: &Config) -> Result<(Info, Vec<String>)> {
    let d = dir(hub);
    tokio::fs::create_dir_all(&d).await?;
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let plain_name = format!("alfred-backup-{stamp}.tar.gz");
    let name = if c.password.is_some() { format!("{plain_name}.enc") } else { plain_name.clone() };
    let (h, pw, dd, n2) = (hub.clone(), c.password.clone(), d.clone(), name.clone());
    tokio::task::spawn_blocking(move || -> Result<()> {
        let final_path = dd.join(&n2);
        let tmp = dd.join(format!(".{n2}.part"));
        let res = (|| -> Result<()> {
            match &pw {
                None => write_archive(&h, &tmp)?,
                Some(pw) => {
                    let plain = dd.join(format!(".{n2}.plain"));
                    let r = write_archive(&h, &plain).and_then(|_| {
                        let src = std::io::BufReader::new(std::fs::File::open(&plain)?);
                        let mut f = std::fs::File::create(&tmp)?;
                        encrypt(src, std::io::BufWriter::new(&mut f), pw)?;
                        f.sync_all()?;
                        Ok(())
                    });
                    let _ = std::fs::remove_file(&plain);
                    r?
                }
            }
            std::fs::rename(&tmp, &final_path)?;
            Ok(())
        })();
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        res
    })
    .await??;
    let path = d.join(&name);
    let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    prune(&d, c.keep);
    let mut warnings = Vec::new();
    if let Some(f) = c.copy_to.clone() {
        let (p, n, k) = (path.clone(), name.clone(), c.keep);
        if let Err(e) = tokio::task::spawn_blocking(move || copy_to_folder(&p, &n, &f, k)).await? {
            warnings.push(format!("copy to folder: {e:#}"));
        }
    }
    if let Some(w) = &c.webdav {
        if let Err(e) = upload_webdav(hub, w, &path, &name, c.keep).await {
            warnings.push(format!("WebDAV: {e:#}"));
        }
    }
    Ok((Info { created: created_from_name(&name), encrypted: c.password.is_some(), name, size_bytes }, warnings))
}

/// `sensor.backup_last`: timestamp of the last good backup, status in attributes,
/// so automations/AI can alert on stale backups.
fn publish(hub: &Hub, st: &Status) {
    let mut a = crate::core::Attributes::new();
    a.insert("friendly_name".into(), json!("Last backup"));
    a.insert("device_class".into(), json!("timestamp"));
    a.insert("icon".into(), json!("mdi:backup-restore"));
    a.insert("last_attempt".into(), json!(st.last_attempt));
    a.insert("last_error".into(), json!(st.last_error));
    a.insert("backup".into(), json!(st.last_name));
    a.insert("size_bytes".into(), json!(st.last_size));
    a.insert("warnings".into(), json!(st.warnings));
    let state = st.last_ok.map(|t| t.to_rfc3339()).unwrap_or_else(|| "unknown".into());
    hub.set_state(ENTITY, &state, a, crate::core::Context::new());
}

/// Scheduler: checks every minute; a backup missed while the hub was off runs at start.
pub fn spawn(hub: Arc<Hub>) {
    publish(&hub, &status(&hub));
    let mut shutdown = hub.shutdown_signal();
    tokio::spawn(async move {
        // Let integrations settle before the first (possibly catch-up) backup.
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
            _ = shutdown.changed() => return,
        }
        loop {
            let c = config(&hub);
            if due(&c, &status(&hub), hub.core_config().tz(), Utc::now()) {
                match run(&hub, true).await {
                    Ok(i) => tracing::info!("backups: scheduled backup {} ({} bytes)", i.name, i.size_bytes),
                    Err(e) => tracing::warn!("backups: scheduled backup failed: {e:#}"),
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
                _ = shutdown.changed() => break,
            }
        }
    });
}

/// Unpack a backup archive into `dst`: regular files and directories only. Symlinks,
/// hard links and device nodes are refused (a crafted backup could otherwise plant
/// `www -> /` in the config directory); `unpack_in` refuses absolute and `..` paths.
/// Most a restore unpacks (a backup holds the database and settings; voice models are left out).
pub const RESTORE_MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
pub const RESTORE_MAX_ENTRIES: usize = 200_000;

/// Unpack a backup into `dst`. Regular files and directories only; unsafe paths refused;
/// at most [`RESTORE_MAX_BYTES`] / [`RESTORE_MAX_ENTRIES`]. Staged update builds
/// (`update/`) and hidden files are never restored: a backup cannot install a program.
pub fn unpack_backup<R: std::io::Read>(reader: R, dst: &std::path::Path) -> Result<()> {
    unpack_limited(reader, dst, RESTORE_MAX_BYTES, RESTORE_MAX_ENTRIES)
}

fn unpack_limited<R: std::io::Read>(reader: R, dst: &std::path::Path, max_bytes: u64, max_entries: usize) -> Result<()> {
    let mut a = tar::Archive::new(reader.take(max_bytes.saturating_add(max_bytes / 8 + 1024 * 1024)));
    let mut total: u64 = 0;
    for (n, e) in a.entries()?.enumerate() {
        anyhow::ensure!(n < max_entries, "backup has more than {max_entries} files");
        let mut e = e?;
        total = total.saturating_add(e.header().size()?);
        anyhow::ensure!(total <= max_bytes, "backup expands to more than {} MiB", max_bytes >> 20);
        let kind = e.header().entry_type();
        if !(kind.is_file() || kind.is_dir()) {
            anyhow::bail!("backup contains a link or special file ({}); refusing to restore it", e.path()?.display());
        }
        let top = e.path()?.components().find_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        });
        if top.as_deref().is_some_and(|t| t == "update" || t.starts_with('.')) {
            continue;
        }
        if !e.unpack_in(dst)? {
            anyhow::bail!("backup contains an unsafe path ({})", e.path()?.display());
        }
    }
    Ok(())
}

/// Keep the hub's own `[update]` settings (release key, feed) when a backup's
/// `alfred.toml` is restored: a backup must not change which builds the hub trusts.
pub fn keep_update_settings(restored: &Path, current: &Path) -> Result<()> {
    let Ok(text) = std::fs::read_to_string(restored) else { return Ok(()) };
    let mut doc: toml::Table = toml::from_str(&text).context("restored alfred.toml is not valid TOML")?;
    let cur: Option<toml::Table> = std::fs::read_to_string(current).ok().and_then(|t| toml::from_str(&t).ok());
    let had = doc.remove("update").is_some();
    let keep = cur.and_then(|mut c| c.remove("update"));
    if !had && keep.is_none() {
        return Ok(());
    }
    if let Some(u) = keep {
        doc.insert("update".into(), u);
    }
    std::fs::write(restored, toml::to_string(&doc)?)?;
    Ok(())
}

#[cfg(test)]
mod tests;
