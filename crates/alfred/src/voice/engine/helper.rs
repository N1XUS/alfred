//! The helper process (`crates/alfred-voice`) and its protocol: see that crate for the frames.

use super::super::audio::VadEvent;
use super::super::spoken::Spoken;
use super::super::stt::{SttOptions, SttProvider, SttResult, SttSession};
use super::Engine;
use crate::i18n::{self, Msg};
use anyhow::{anyhow, bail, Context as _, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

const GRAMMAR: u8 = 1;
const UNKNOWN: u8 = 2;
const START: u8 = 3;
const AUDIO: u8 = 4;
const FINISH: u8 = 5;
const CANCEL: u8 = 6;
const READY: u8 = 0x80;
const FATAL: u8 = 0x8f;
const MAX_FRAME: usize = 8 << 20;

/// Loading a model from a slow SD card on a Pi 2.
const LOAD_TIMEOUT: Duration = Duration::from_secs(180);
/// Building the recogniser for a large home on a Pi 2.
const GRAMMAR_TIMEOUT: Duration = Duration::from_secs(120);

/// A transcript counts only when every word is at least this certain…
const MIN_WORD: f32 = 0.5;
/// …and the sentence on average this.
const MIN_MEAN: f32 = 0.7;

fn frame(kind: u8, id: u32, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(payload.len() + 9);
    f.extend_from_slice(&(payload.len() as u32 + 5).to_le_bytes());
    f.push(kind);
    f.extend_from_slice(&id.to_le_bytes());
    f.extend_from_slice(payload);
    f
}

async fn read_frame(r: &mut ChildStdout) -> Result<(u8, u32, Vec<u8>)> {
    let len = r.read_u32_le().await? as usize;
    if !(5..=MAX_FRAME).contains(&len) {
        bail!("bad frame");
    }
    let (kind, id) = (r.read_u8().await?, r.read_u32_le().await?);
    let mut b = vec![0; len - 5];
    r.read_exact(&mut b).await?;
    Ok((kind, id, b))
}

/// A running helper with its model loaded.
pub struct Client {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    pending: Mutex<HashMap<u32, oneshot::Sender<Vec<u8>>>>,
    next: AtomicU32,
    pub pid: Option<u32>,
    /// Cancelled to have the process killed (it stopped answering).
    pub broken: CancellationToken,
}

/// Start the helper and wait until the model is loaded.
pub async fn launch(bin: &Path, atomic: Option<&Path>, lib: &Path, model: &Path) -> Result<(Arc<Client>, Child)> {
    let mut cmd = Command::new(bin);
    cmd.arg(lib).arg(model).args(atomic);
    // Nothing of the hub's environment (API keys…) or its capabilities reaches the engine.
    cmd.env_clear().current_dir(lib.parent().unwrap_or(Path::new("/")));
    crate::plugins::drop_ambient_caps(&mut cmd);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = cmd.spawn().with_context(|| format!("start {}", bin.display()))?;
    let (Some(mut stdin), Some(mut stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        bail!("no pipes to the speech helper");
    };
    tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(stderr).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            tracing::debug!("voice engine: {}", l.chars().take(300).collect::<String>());
        }
    });
    match tokio::time::timeout(LOAD_TIMEOUT, read_frame(&mut stdout)).await {
        Ok(Ok((READY, ..))) => {}
        Ok(Ok((FATAL, _, why))) => bail!("{}", String::from_utf8_lossy(&why)),
        Ok(Ok(_)) => bail!("unexpected answer from the speech helper"),
        Ok(Err(_)) => bail!("the speech helper ended while loading ({})", child.wait().await.map(|s| s.to_string()).unwrap_or_default()),
        Err(_) => bail!("the speech model took too long to load"),
    }
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let client = Arc::new(Client { tx, pending: Mutex::default(), next: AtomicU32::new(1), pid: child.id(), broken: CancellationToken::new() });
    tokio::spawn(async move {
        while let Some(f) = rx.recv().await {
            if stdin.write_all(&f).await.is_err() {
                break;
            }
        }
    });
    let weak = Arc::downgrade(&client);
    tokio::spawn(async move {
        while let Ok((_, id, b)) = read_frame(&mut stdout).await {
            let Some(c) = weak.upgrade() else { return };
            let waiting = c.pending.lock().remove(&id);
            if let Some(tx) = waiting {
                let _ = tx.send(b);
            }
        }
        // Gone: whoever waits gets an error now instead of a timeout.
        if let Some(c) = weak.upgrade() {
            c.broken.cancel();
            c.pending.lock().clear();
        }
    });
    Ok((client, child))
}

impl Client {
    fn id(&self) -> u32 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    async fn request(&self, kind: u8, id: u32, payload: &[u8], timeout: Duration) -> Result<Vec<u8>> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id, tx);
        if self.broken.is_cancelled() || self.tx.send(frame(kind, id, payload)).is_err() {
            self.pending.lock().remove(&id);
            bail!("the speech engine is not running");
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(r) => r.map_err(|_| anyhow!("the speech engine stopped")),
            Err(_) => {
                self.pending.lock().remove(&id);
                self.broken.cancel();
                Err(anyhow!("the speech engine stopped answering"))
            }
        }
    }

    /// The words the model does not know.
    pub async fn unknown(&self, words: &[&str]) -> Result<Vec<String>> {
        let b = self.request(UNKNOWN, self.id(), words.join("\n").as_bytes(), GRAMMAR_TIMEOUT).await?;
        Ok(String::from_utf8_lossy(&b).lines().map(str::to_owned).collect())
    }

    pub async fn set_grammar(&self, phrases: &[String]) -> Result<()> {
        self.request(GRAMMAR, self.id(), phrases.join("\n").as_bytes(), GRAMMAR_TIMEOUT).await.map(drop)
    }
}

/// Resident memory of a process, KiB (Linux).
pub fn rss_kb(pid: u32) -> Option<u64> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    s.lines().find(|l| l.starts_with("VmRSS:"))?.split_whitespace().nth(1)?.parse().ok()
}

/// The result documents of one utterance as (text, confidence); empty when it is not a command.
pub fn transcript(raw: &[u8], spoken: &Spoken) -> (String, Option<f32>) {
    let (mut text, mut conf) = (vec![], vec![]);
    for doc in raw.split(|b| *b == 0x1e) {
        let Ok(v) = serde_json::from_slice::<Value>(doc) else { continue };
        text.extend(v["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned));
        conf.extend(v["result"].as_array().into_iter().flatten().filter_map(|w| w["conf"].as_f64()).map(|c| c as f32));
    }
    let text = text.join(" ");
    let mean = if conf.is_empty() { 1.0 } else { conf.iter().sum::<f32>() / conf.len() as f32 };
    let sure = mean >= MIN_MEAN && conf.iter().all(|c| *c >= MIN_WORD);
    if text.is_empty() || !sure || !spoken.accepts(&text) {
        return (String::new(), None);
    }
    (text, Some(mean))
}

/// The built-in engine as a speech-to-text provider.
pub struct LocalStt {
    pub engine: Arc<Engine>,
}

#[async_trait]
impl SttProvider for LocalStt {
    fn id(&self) -> &str {
        super::ENTITY_ID
    }

    fn closed_vocabulary(&self) -> bool {
        true
    }

    async fn start(&self, _opts: &SttOptions, _vad: mpsc::UnboundedSender<VadEvent>) -> Result<Box<dyn SttSession>> {
        let (client, spoken) = self.engine.current().ok_or_else(|| i18n::error(Msg::new("voice.engine.error.not_running")))?;
        let id = client.id();
        client.tx.send(frame(START, id, b"")).map_err(|_| i18n::error(Msg::new("voice.engine.error.not_running")))?;
        Ok(Box::new(LocalSession { client, spoken, id, open: true, timeout: self.engine.answer_timeout() }))
    }
}

struct LocalSession {
    client: Arc<Client>,
    /// The sentences at the start: a grammar change during the utterance does not matter.
    spoken: Arc<Spoken>,
    id: u32,
    open: bool,
    timeout: Duration,
}

impl Drop for LocalSession {
    fn drop(&mut self) {
        if self.open {
            let _ = self.client.tx.send(frame(CANCEL, self.id, b""));
        }
    }
}

#[async_trait]
impl SttSession for LocalSession {
    async fn push(&mut self, pcm: &[u8]) -> Result<()> {
        self.client.tx.send(frame(AUDIO, self.id, pcm)).map_err(|_| anyhow!("the speech engine stopped"))
    }

    async fn finish(mut self: Box<Self>) -> Result<SttResult> {
        self.open = false;
        let raw = self.client.request(FINISH, self.id, b"", self.timeout).await?;
        let (text, confidence) = transcript(&raw, &self.spoken);
        if text.is_empty() {
            tracing::debug!("voice: not a command: {}", String::from_utf8_lossy(&raw).chars().take(300).collect::<String>());
        }
        Ok(SttResult { text, confidence, engine: super::ENTITY_ID.into() })
    }
}
