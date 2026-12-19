//! Built-in voice commands: the hub downloads a speech engine (libvosk) and a language model into
//! `<config>/voice/engine/`, runs them in a helper process and registers the result as a normal
//! closed-vocabulary speech-to-text provider. One language at a time; no root, no services to
//! install, nothing on the network. Audio never leaves the hub.
//!
//! ```text
//! bin/            the helper (embedded in the hub) and its libatomic stand-in
//! vosk-linux-…/   libvosk.so        vosk-model-…/   the language model
//! tmp/            downloads in progress
//! ```

pub mod helper;
pub mod install;
pub mod manifest;
#[cfg(test)]
mod tests;

use super::spoken::{self, Spoken, Unheard};
use super::{Pipeline, Provider, ProviderKind, Voice};
use crate::core::Hub;
use crate::i18n::{self, Msg};
use anyhow::{Context as _, Result};
use helper::Client;
use install::Cancelled;
use manifest::{Artifact, Manifest, Model};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::process::Child;
use tokio_util::sync::CancellationToken;

pub const ENTITY_ID: &str = "stt.alfred_voice";
/// `entry_id` of the provider (there is no config entry).
pub const ENTRY_ID: &str = "voice_engine";
const K_CONFIG: &str = "voice/engine";
/// Pipeline created when voice commands are turned on.
pub const PIPELINE_ID: &str = "builtin";
/// Left free on the disk after everything is unpacked.
const DISK_RESERVE: u64 = 100 << 20;
/// Crashes further apart than this do not add up.
const CRASH_WINDOW: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Config {
    language: String,
    /// Preferred pipeline before, put back when voice commands are turned off.
    #[serde(default)]
    previous: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Off,
    Downloading,
    Unpacking,
    Starting,
    Ready,
    /// See `error`; nothing is being tried any more.
    Failed,
}

/// Where the helper program comes from.
#[derive(Clone)]
pub enum HelperSource {
    /// gzip of (helper, libatomic stand-in), built into the hub.
    Embedded(&'static [u8], &'static [u8]),
    File(PathBuf),
}

/// Everything tests replace.
#[derive(Clone)]
pub struct Env {
    pub manifest: Option<Manifest>,
    pub helper: Option<HelperSource>,
    /// Waits before restarts after a crash; after the last one the engine stays off.
    pub backoff: Vec<Duration>,
    pub answer_timeout: Duration,
    pub free_memory_mb: fn() -> Option<u64>,
    pub free_disk: fn(&Path) -> Option<u64>,
}

#[cfg(voice_helper)]
fn embedded() -> Option<HelperSource> {
    Some(HelperSource::Embedded(include_bytes!(concat!(env!("OUT_DIR"), "/alfred-voice.gz")), include_bytes!(concat!(env!("OUT_DIR"), "/libatomic.gz"))))
}

#[cfg(not(voice_helper))]
fn embedded() -> Option<HelperSource> {
    None
}

impl Default for Env {
    fn default() -> Self {
        Env {
            manifest: Manifest::pinned(std::env::consts::ARCH),
            helper: embedded(),
            backoff: [2, 10, 30, 60].map(Duration::from_secs).to_vec(),
            answer_timeout: Duration::from_secs(30),
            free_memory_mb: || {
                let m = std::fs::read_to_string("/proc/meminfo").ok()?;
                m.lines().find(|l| l.starts_with("MemAvailable:"))?.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kb| kb / 1024)
            },
            free_disk: |p| crate::repairs::disk_space(p).map(|d| d.0),
        }
    }
}

#[derive(Default)]
struct St {
    phase: Option<Phase>,
    /// Bytes downloaded / to download.
    progress: (u64, u64),
    error: Option<Msg>,
    /// An enable in progress; cancelling it is the Cancel button.
    job: Option<CancellationToken>,
    run: Option<Run>,
    client: Option<Arc<Client>>,
    spoken: Option<Arc<Spoken>>,
    /// Hash of the sentences the helper has.
    grammar: u64,
    /// Dictionary lookups of the current model.
    known: HashMap<String, bool>,
}

struct Run {
    language: String,
    stop: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

pub struct Engine {
    hub: Weak<Hub>,
    dir: PathBuf,
    env: RwLock<Env>,
    st: Mutex<St>,
    /// One grammar update at a time.
    refreshing: tokio::sync::Mutex<()>,
}

fn hash(v: &impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut h = std::hash::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// A message for the user from any error; details go to the log.
fn message(e: &anyhow::Error) -> Msg {
    i18n::msg_of(e).cloned().unwrap_or_else(|| Msg::new("voice.engine.error.no_start"))
}

impl Engine {
    pub fn new(hub: &Arc<Hub>) -> Arc<Engine> {
        Arc::new(Engine {
            hub: Arc::downgrade(hub),
            dir: hub.config_dir.join("voice").join("engine"),
            env: RwLock::default(),
            st: Mutex::default(),
            refreshing: Default::default(),
        })
    }

    #[cfg(test)]
    pub fn set_env(&self, env: Env) {
        *self.env.write() = env;
    }

    fn hub(&self) -> Result<Arc<Hub>> {
        self.hub.upgrade().context("hub stopped")
    }

    fn config(&self) -> Option<Config> {
        self.hub.upgrade()?.storage.get(K_CONFIG).ok().flatten()
    }

    /// The language voice commands are turned on for.
    pub fn language(&self) -> Option<String> {
        self.config().map(|c| c.language)
    }

    pub fn answer_timeout(&self) -> Duration {
        self.env.read().answer_timeout
    }

    /// The running helper and what it may return.
    pub fn current(&self) -> Option<(Arc<Client>, Arc<Spoken>)> {
        let st = self.st.lock();
        Some((st.client.clone()?, st.spoken.clone()?))
    }

    fn set_phase(&self, p: Phase) {
        self.st.lock().phase = Some(p);
    }

    fn installed(&self, a: &Artifact) -> bool {
        std::fs::read_to_string(self.dir.join(&a.root).join(".verified")).is_ok_and(|s| s == a.sha256)
    }

    /// Why this device cannot run the engine.
    fn unavailable(&self) -> Option<Msg> {
        let env = self.env.read();
        (env.manifest.is_none() || env.helper.is_none()).then(|| Msg::new("voice.engine.error.unavailable"))
    }

    fn manifest(&self) -> Result<Manifest> {
        if let Some(m) = self.unavailable() {
            return Err(i18n::error(m));
        }
        self.env.read().manifest.clone().context("no manifest")
    }

    // -------------------------------------------------------------- status

    pub fn status(&self) -> Value {
        let cfg = self.config();
        let env = self.env.read().clone();
        let un = self.unavailable();
        let languages: Vec<Value> = env
            .manifest
            .iter()
            .flat_map(|m| m.models.iter().map(move |x| (m, x)))
            .map(|(m, x)| {
                let todo: Vec<&Artifact> = [&m.engine, &x.archive].into_iter().filter(|a| !self.installed(a)).collect();
                json!({
                    "code": x.lang,
                    "installed": todo.is_empty(),
                    "download_bytes": todo.iter().map(|a| a.size).sum::<u64>(),
                    "disk_bytes": m.engine.unpacked + x.archive.unpacked,
                    "memory_mb": x.memory_mb,
                })
            })
            .collect();
        let st = self.st.lock();
        let phase = st.phase.unwrap_or(Phase::Off);
        let spoken = st.spoken.clone().filter(|_| phase == Phase::Ready);
        let unheard: &[Unheard] = spoken.as_ref().map_or(&[], |s| &s.unheard);
        json!({
            "available": un.is_none(),
            "unavailable": un.as_ref().map(i18n::item),
            "enabled": cfg.is_some(),
            "language": cfg.as_ref().map(|c| c.language.clone()),
            "phase": phase,
            "busy": st.job.is_some(),
            "progress": { "done": st.progress.0, "total": st.progress.1 },
            "error": st.error.as_ref().map(i18n::item),
            "languages": languages,
            "entity_id": ENTITY_ID,
            "pipeline": PIPELINE_ID,
            "memory_kb": st.client.as_ref().and_then(|c| helper::rss_kb(c.pid?)),
            "sentences": spoken.as_ref().map_or(0, |s| s.count),
            "unheard": unheard,
            "examples": spoken.as_ref().map(|s| s.examples.clone()).unwrap_or_default(),
        })
    }

    /// What Repairs should show: voice commands are on but not working.
    pub fn problem(&self) -> Option<Msg> {
        let st = self.st.lock();
        let failed = st.phase == Some(Phase::Failed) && st.job.is_none();
        let e = st.error.clone().filter(|_| failed)?;
        drop(st);
        self.config().map(|_| e)
    }

    // -------------------------------------------------------------- on / off

    /// Turn voice commands on (or change the language). Returns at once; `status` has the progress.
    pub fn enable(self: &Arc<Self>, language: &str) -> Result<()> {
        let m = self.manifest()?;
        let model = m.model(language).cloned().ok_or_else(|| i18n::error(Msg::new("voice.engine.error.language")))?;
        let cancel = CancellationToken::new();
        {
            let mut st = self.st.lock();
            if st.job.is_some() {
                return Err(i18n::error(Msg::new("voice.engine.error.busy")));
            }
            if st.phase == Some(Phase::Ready) && st.run.as_ref().is_some_and(|r| r.language == model.lang) {
                return Ok(());
            }
            st.job = Some(cancel.clone());
            st.error = None;
            st.progress = (0, 0);
            st.phase = Some(Phase::Downloading);
        }
        let me = self.clone();
        tokio::spawn(async move {
            let r = me.run_enable(&m, &model, &cancel).await;
            me.clean(&m).await;
            let mut st = me.st.lock();
            st.job = None;
            match r {
                Ok(()) => {}
                Err(e) => {
                    let running = st.client.is_some();
                    if e.is::<Cancelled>() {
                        // Back to how it was.
                        st.phase = Some(if running { Phase::Ready } else { Phase::Off });
                        drop(st);
                        if !running {
                            // Turned on before but not running (files gone, gave up): say so again.
                            me.boot();
                        }
                    } else {
                        tracing::warn!("voice commands: {e:#}");
                        st.error = Some(message(&e));
                        st.phase = Some(if running { Phase::Ready } else { Phase::Failed });
                    }
                }
            }
        });
        Ok(())
    }

    pub fn cancel(&self) {
        if let Some(c) = &self.st.lock().job {
            c.cancel();
        }
    }

    async fn run_enable(self: &Arc<Self>, m: &Manifest, model: &Model, cancel: &CancellationToken) -> Result<()> {
        self.check_memory(model)?;
        self.fetch(&[&m.engine, &model.archive], cancel).await?;
        if cancel.is_cancelled() {
            return Err(Cancelled.into());
        }
        // One model in memory at a time: stop the old language before loading the new one.
        let old = self.stop().await;
        self.set_phase(Phase::Starting);
        let started = tokio::select! {
            r = self.launch(m, model) => r,
            _ = cancel.cancelled() => Err(Cancelled.into()),
        };
        let first = match started {
            Ok(x) => x,
            Err(e) => {
                if let Some(old) = old.and_then(|l| m.model(&l).cloned()) {
                    match self.launch(m, &old).await {
                        Ok(x) => self.supervise(m.clone(), old, Some(x)),
                        Err(e) => tracing::warn!("voice commands: previous language: {e:#}"),
                    }
                }
                return Err(e);
            }
        };
        self.save(model.lang)?;
        self.supervise(m.clone(), model.clone(), Some(first));
        Ok(())
    }

    /// Remember the choice and make a pipeline that uses it the preferred one.
    fn save(&self, lang: &str) -> Result<()> {
        let hub = self.hub()?;
        let v = Voice::get(&hub);
        let previous = self.config().map_or_else(|| v.saved_preferred(), |c| c.previous);
        v.save_pipeline(pipeline(lang))?;
        v.set_preferred(PIPELINE_ID)?;
        hub.storage.set(K_CONFIG, &Config { language: lang.into(), previous })
    }

    /// Turn voice commands off. The downloaded files stay unless `remove`.
    pub async fn disable(&self, remove: bool) -> Result<()> {
        if self.st.lock().job.is_some() {
            return Err(i18n::error(Msg::new("voice.engine.error.busy")));
        }
        self.stop().await;
        let hub = self.hub()?;
        let v = Voice::get(&hub);
        v.remove_entry(ENTRY_ID, 0);
        if let Some(c) = self.config() {
            // A pipeline the user changed is theirs to keep.
            if v.pipelines().iter().any(|p| *p == pipeline(&c.language)) {
                v.delete_pipeline(PIPELINE_ID)?;
                if let Some(p) = c.previous {
                    // It may have been deleted since.
                    let _ = v.set_preferred(&p);
                }
            }
            hub.storage.delete(K_CONFIG)?;
        }
        if remove {
            match tokio::fs::remove_dir_all(&self.dir).await {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(install::disk_error(e)),
                _ => {}
            }
        }
        let mut st = self.st.lock();
        st.phase = Some(Phase::Off);
        st.error = None;
        Ok(())
    }

    /// At start: run what was turned on.
    pub fn boot(self: &Arc<Self>) {
        let Some(c) = self.config() else { return };
        let found = self.manifest().and_then(|m| {
            let x = m.model(&c.language).cloned().ok_or_else(|| i18n::error(Msg::new("voice.engine.error.language")))?;
            if !self.installed(&m.engine) || !self.installed(&x.archive) {
                // Backups do not contain them.
                return Err(i18n::error(Msg::new("voice.engine.error.missing")));
            }
            Ok((m, x))
        });
        match found {
            Ok((m, x)) => {
                self.set_phase(Phase::Starting);
                self.supervise(m, x, None);
            }
            Err(e) => {
                let mut st = self.st.lock();
                st.phase = Some(Phase::Failed);
                st.error = Some(message(&e));
            }
        }
    }

    /// Stop the helper; returns the language that was running.
    pub async fn stop(&self) -> Option<String> {
        let run = self.st.lock().run.take()?;
        run.stop.cancel();
        if tokio::time::timeout(Duration::from_secs(5), run.task).await.is_err() {
            tracing::warn!("voice engine: did not stop in time");
        }
        Some(run.language)
    }

    /// Hub shutdown.
    pub async fn shutdown(&self) {
        self.cancel();
        self.stop().await;
    }

    // -------------------------------------------------------------- install

    fn check_memory(&self, m: &Model) -> Result<()> {
        // The running model is unloaded first, so its memory counts as free.
        let loaded = self.st.lock().client.as_ref().and_then(|c| helper::rss_kb(c.pid?)).unwrap_or(0) / 1024;
        match (self.env.read().free_memory_mb)() {
            Some(free) if free + loaded < m.memory_mb => {
                Err(i18n::error(Msg::new("voice.engine.error.no_memory").p("need", m.memory_mb).p("free", free + loaded)))
            }
            _ => Ok(()),
        }
    }

    async fn fetch(&self, wanted: &[&Artifact], cancel: &CancellationToken) -> Result<()> {
        let todo: Vec<&Artifact> = wanted.iter().copied().filter(|a| !self.installed(a)).collect();
        if todo.is_empty() {
            return Ok(());
        }
        let tmp = self.dir.join("tmp");
        let _ = tokio::fs::remove_dir_all(&tmp).await;
        tokio::fs::create_dir_all(&tmp).await.map_err(install::disk_error)?;
        // Each archive is deleted once unpacked, but all of them may be there at first.
        let need = todo.iter().map(|a| a.size + a.unpacked).sum::<u64>() + DISK_RESERVE;
        if let Some(free) = (self.env.read().free_disk)(&tmp).filter(|f| *f < need) {
            return Err(i18n::error(Msg::new("voice.engine.error.no_space").p("need", need.div_ceil(1_000_000)).p("free", free / 1_000_000)));
        }
        let total = todo.iter().map(|a| a.size).sum();
        self.st.lock().progress = (0, total);
        let http = crate::integrations::public_http();
        let mut before = 0;
        for a in &todo {
            install::download(http, a, &tmp.join(format!("{}.zip", a.root)), cancel, |n| self.st.lock().progress.0 = before + n).await?;
            before += a.size;
        }
        self.set_phase(Phase::Unpacking);
        for a in todo {
            let (a, tmp, dest, cancel) = (a.clone(), tmp.clone(), self.dir.join(&a.root), cancel.clone());
            tokio::task::spawn_blocking(move || -> Result<()> {
                let (zip, dir) = (tmp.join(format!("{}.zip", a.root)), tmp.join(&a.root));
                install::unzip(&zip, &a.root, &dir, a.unpacked, &|| cancel.is_cancelled())?;
                std::fs::remove_file(&zip)?;
                if install::align_vocabulary(&dir)? {
                    tracing::info!("voice: matched the word list of {} to its graph", a.root);
                }
                std::fs::write(dir.join(".verified"), &a.sha256).map_err(install::disk_error)?;
                if dest.exists() {
                    std::fs::remove_dir_all(&dest)?;
                }
                std::fs::rename(&dir, &dest).map_err(install::disk_error)
            })
            .await??;
        }
        Ok(())
    }

    /// Delete unfinished downloads and models that are not in use.
    async fn clean(&self, m: &Manifest) {
        let lang = self.config().map(|c| c.language);
        let keep: Vec<String> = [Some("bin".to_owned()), Some(m.engine.root.clone()), lang.and_then(|l| m.model(&l).map(|x| x.archive.root.clone()))]
            .into_iter()
            .flatten()
            .collect();
        let Ok(mut d) = tokio::fs::read_dir(&self.dir).await else { return };
        while let Ok(Some(e)) = d.next_entry().await {
            if !keep.iter().any(|k| e.file_name() == k.as_str()) {
                let _ = tokio::fs::remove_dir_all(e.path()).await;
            }
        }
    }

    /// Write the embedded helper to disk (again if it differs: hub update, damaged file).
    fn helper_files(&self) -> Result<(PathBuf, Option<PathBuf>)> {
        let (bin, atomic) = match self.env.read().helper.clone().context("no helper")? {
            HelperSource::File(p) => return Ok((p, None)),
            HelperSource::Embedded(a, b) => (a, b),
        };
        let dir = self.dir.join("bin");
        std::fs::create_dir_all(&dir).map_err(install::disk_error)?;
        let put = |gz: &[u8], name: &str| -> Result<PathBuf> {
            let mut data = vec![];
            std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(gz), &mut data)?;
            let path = dir.join(name);
            if std::fs::read(&path).ok().as_ref() != Some(&data) {
                let tmp = dir.join(format!(".{name}.new"));
                std::fs::write(&tmp, &data).map_err(install::disk_error)?;
                #[cfg(unix)]
                std::fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
                std::fs::rename(&tmp, &path).map_err(install::disk_error)?;
            }
            Ok(path)
        };
        Ok((put(bin, "alfred-voice")?, Some(put(atomic, "libatomic.so.1")?)))
    }

    // -------------------------------------------------------------- run

    async fn launch(self: &Arc<Self>, m: &Manifest, model: &Model) -> Result<(Arc<Client>, Child)> {
        self.check_memory(model)?;
        let me = self.clone();
        let lib = self.dir.join(&m.engine.root).join("libvosk.so");
        let l = lib.clone();
        let (bin, atomic) = tokio::task::spawn_blocking(move || {
            // On every start, so that a library unpacked by an earlier version is repaired too.
            if cfg!(target_os = "linux") && install::clear_exec_stack(&l)? {
                tracing::info!("voice engine: cleared the executable-stack mark of the library");
            }
            me.helper_files()
        })
        .await??;
        let started = Instant::now();
        let (client, child) = helper::launch(&bin, atomic.as_deref(), &lib, &self.dir.join(&model.archive.root)).await?;
        {
            let mut st = self.st.lock();
            st.known.clear();
            st.grammar = 0;
            st.spoken = None;
        }
        self.load_grammar(&client, model.lang).await?;
        tracing::info!("voice commands ready ({}, {} ms)", model.lang, started.elapsed().as_millis());
        Ok((client, child))
    }

    fn online(&self, lang: &str, client: &Arc<Client>) {
        {
            let mut st = self.st.lock();
            st.client = Some(client.clone());
            st.phase = Some(Phase::Ready);
        }
        let Some(hub) = self.hub.upgrade() else { return };
        Voice::get(&hub).register_provider(Provider {
            entity_id: ENTITY_ID.into(),
            kind: ProviderKind::Stt,
            name: "Alfred".into(),
            program: "vosk".into(),
            host: String::new(),
            port: 0,
            entry_id: ENTRY_ID.into(),
            available: true,
            closed_vocabulary: true,
            languages: vec![lang.into()],
            models: vec![],
            voices: vec![],
            generation: 0,
        });
    }

    fn offline(&self) {
        self.st.lock().client = None;
        if let Some(hub) = self.hub.upgrade() {
            Voice::get(&hub).set_available(ENTRY_ID, false);
        }
    }

    /// Keep the helper running until [`Engine::stop`]; `first` is one that is already up.
    fn supervise(self: &Arc<Self>, m: Manifest, model: Model, first: Option<(Arc<Client>, Child)>) {
        let stop = CancellationToken::new();
        let (me, token, language) = (Arc::downgrade(self), stop.clone(), model.lang.to_owned());
        if let Some((c, _)) = &first {
            self.online(model.lang, c);
        }
        let task = tokio::spawn(async move {
            let mut running = first;
            let mut crashes: Vec<Instant> = vec![];
            loop {
                let why = match running.take() {
                    Some((client, mut child)) => {
                        let stopped = tokio::select! {
                            _ = token.cancelled() => true,
                            _ = client.broken.cancelled() => false,
                            _ = child.wait() => false,
                        };
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                        let Some(me) = me.upgrade() else { return };
                        me.offline();
                        if stopped {
                            return;
                        }
                        i18n::error(Msg::new("voice.engine.error.crashed"))
                    }
                    None => {
                        let Some(me) = me.upgrade() else { return };
                        let r = tokio::select! {
                            _ = token.cancelled() => return,
                            r = me.launch(&m, &model) => r,
                        };
                        match r {
                            Ok(x) => {
                                me.online(model.lang, &x.0);
                                running = Some(x);
                                continue;
                            }
                            Err(e) => e,
                        }
                    }
                };
                crashes.retain(|t| t.elapsed() < CRASH_WINDOW);
                crashes.push(Instant::now());
                let Some(engine) = me.upgrade() else { return };
                let wait = engine.env.read().backoff.get(crashes.len() - 1).copied();
                tracing::warn!("voice engine: {why:#}; {}", wait.map_or("giving up".into(), |w| format!("restart in {w:?}")));
                {
                    let mut st = engine.st.lock();
                    st.phase = Some(if wait.is_some() { Phase::Starting } else { Phase::Failed });
                    st.error = wait.is_none().then(|| message(&why));
                }
                drop(engine);
                let Some(wait) = wait else { return };
                tokio::select! {
                    _ = token.cancelled() => return,
                    _ = tokio::time::sleep(wait) => {}
                }
            }
        });
        self.st.lock().run = Some(Run { language, stop, task });
    }

    /// Give the recogniser the current names (after devices, rooms or aliases changed).
    pub async fn refresh(&self) {
        let found = {
            let st = self.st.lock();
            st.client.clone().zip(st.run.as_ref().map(|r| r.language.clone()))
        };
        if let Some((client, lang)) = found {
            if let Err(e) = self.load_grammar(&client, &lang).await {
                tracing::warn!("voice engine: new names: {e:#}");
            }
        }
    }

    async fn load_grammar(&self, client: &Arc<Client>, lang: &str) -> Result<()> {
        let _one = self.refreshing.lock().await;
        let hub = self.hub()?;
        let l = crate::intents::lang::lang(lang).context("no such language")?;
        let words = spoken::words(&hub, l);
        let new: Vec<&str> = {
            let st = self.st.lock();
            words.iter().map(String::as_str).filter(|w| !st.known.contains_key(*w)).collect()
        };
        if !new.is_empty() {
            let unknown = client.unknown(&new).await?;
            let mut st = self.st.lock();
            for w in new {
                st.known.insert(w.to_owned(), !unknown.iter().any(|u| u == w));
            }
        }
        let known = self.st.lock().known.clone();
        let mut s = tokio::task::spawn_blocking(move || spoken::build(&hub, l, &|w| known.get(w) == Some(&true))).await?;
        s.phrases.extend(l.decoys.iter().map(|w| (*w).to_owned()));
        s.phrases.push("[unk]".into());
        let h = hash(&s.phrases);
        if self.st.lock().grammar != h {
            client.set_grammar(&s.phrases).await?;
            tracing::debug!("voice engine: {} sentences, {} sent", s.count, s.phrases.len());
        }
        s.phrases = vec![];
        let mut st = self.st.lock();
        st.grammar = h;
        st.spoken = Some(Arc::new(s));
        Ok(())
    }
}

/// The pipeline made for the built-in engine: automatic speech-to-text (this engine first, then
/// any other), the assistant with offline commands, spoken replies if there is a voice.
fn pipeline(lang: &str) -> Pipeline {
    Pipeline { id: PIPELINE_ID.into(), name: "Alfred".into(), language: lang.into(), ..Default::default() }
}
