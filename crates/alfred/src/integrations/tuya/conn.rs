//! One persistent TCP connection per device (port 6668): session negotiation,
//! queries, control, heartbeat, push updates, reconnect with backoff.

use super::discovery::Discovered;
use super::mapping::Dps;
use super::protocol::{
    check_neg_resp, cmd, control_payload, heartbeat_payload, hmac_sha256, parse_reply, query_payload, session_key, Codec, Dialect, Reply, Version,
};
use anyhow::{anyhow, bail, Result};
use parking_lot::Mutex;
use serde_json::Value;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

pub const DEFAULT_PORT: u16 = 6668;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// Version order tried when the version is "auto" and discovery has nothing.
const AUTO_ORDER: [Version; 4] = [Version::V33, Version::V34, Version::V35, Version::V31];

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub struct Conn {
    stream: TcpStream,
    pub codec: Codec,
    buf: Vec<u8>,
    pub dev_id: String,
    pub dialect: Dialect,
}

impl Conn {
    /// Connect and (3.4/3.5) negotiate a session key.
    pub async fn connect(addr: SocketAddr, dev_id: &str, version: Version, local_key: [u8; 16]) -> Result<Self> {
        let stream = tokio::time::timeout(IO_TIMEOUT, TcpStream::connect(addr)).await.map_err(|_| anyhow!("connect to {addr} timed out"))??;
        let _ = stream.set_nodelay(true);
        let mut c = Self { stream, codec: Codec::new(version, local_key), buf: vec![], dev_id: dev_id.to_owned(), dialect: Dialect::for_version(version) };
        if version.needs_session() {
            match tokio::time::timeout(IO_TIMEOUT, c.negotiate()).await {
                Err(_) => bail!("session key negotiation timed out (wrong version or local key?)"),
                Ok(Err(e)) => bail!("session key negotiation failed (wrong version or local key?): {e:#}"),
                Ok(Ok(())) => {}
            }
        }
        Ok(c)
    }

    async fn negotiate(&mut self) -> Result<()> {
        let local_nonce: [u8; 16] = rand::random();
        self.write(cmd::SESS_KEY_NEG_START, &local_nonce).await?;
        loop {
            for (command, _rc, pt) in self.read_raw().await? {
                if command != cmd::SESS_KEY_NEG_RESP {
                    continue;
                }
                let lk = self.codec.local_key;
                let remote = check_neg_resp(&lk, &local_nonce, &pt)?;
                self.write(cmd::SESS_KEY_NEG_FINISH, &hmac_sha256(&lk, &remote)).await?;
                self.codec.session_key = Some(session_key(self.codec.version, &lk, &local_nonce, &remote));
                return Ok(());
            }
        }
    }

    async fn write(&mut self, command: u32, payload: &[u8]) -> Result<()> {
        let bytes = self.codec.encode(command, payload);
        tokio::time::timeout(IO_TIMEOUT, self.stream.write_all(&bytes)).await.map_err(|_| anyhow!("write timed out"))??;
        Ok(())
    }

    pub async fn send_json(&mut self, (command, v): (u32, Value)) -> Result<()> {
        self.write(command, v.to_string().as_bytes()).await
    }

    /// Read until at least one complete frame is buffered; returns decrypted
    /// `(cmd, retcode, plaintext)`. Cancel-safe (bytes stay in the buffer).
    async fn read_raw(&mut self) -> Result<Vec<(u32, Option<u32>, Vec<u8>)>> {
        loop {
            let mut out = vec![];
            while let Some((frame, used)) = self.codec.decode_frame(&self.buf)? {
                self.buf.drain(..used);
                let (rc, pt) = self.codec.decrypt(&frame)?;
                out.push((frame.cmd, rc, pt));
            }
            if !out.is_empty() {
                return Ok(out);
            }
            if self.buf.len() > super::protocol::MAX_FRAME * 2 {
                bail!("receive buffer overflow");
            }
            let n = self.stream.read_buf(&mut self.buf).await?;
            if n == 0 {
                bail!("connection closed by device");
            }
        }
    }

    pub async fn read_replies(&mut self) -> Result<Vec<(u32, Option<u32>, Reply)>> {
        Ok(self.read_raw().await?.into_iter().map(|(c, rc, pt)| (c, rc, parse_reply(&pt))).collect())
    }

    pub async fn send_query(&mut self, dps: &[String]) -> Result<()> {
        let p = query_payload(self.dialect, &self.dev_id, now_secs(), dps);
        self.send_json(p).await
    }

    /// Query all DPs (falls back to the device22 dialect when asked to).
    pub async fn query(&mut self, dps: &[String]) -> Result<Dps> {
        self.send_query(dps).await?;
        let deadline = Instant::now() + IO_TIMEOUT;
        let mut got_frame = false;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let replies = match tokio::time::timeout(left, self.read_replies()).await {
                Ok(r) => r?,
                Err(_) if got_frame => return Ok(Dps::new()),
                Err(_) => bail!("no reply to status query"),
            };
            for (_, _, r) in replies {
                got_frame = true;
                match r {
                    Reply::Dps(m) => return Ok(m),
                    Reply::Text(t) if t.contains("data unvalid") && self.dialect == Dialect::Default => {
                        tracing::debug!("tuya {}: switching to device22 dialect", self.dev_id);
                        self.dialect = Dialect::Device22;
                        self.send_query(dps).await?;
                    }
                    _ => {}
                }
            }
        }
    }

    pub async fn set(&mut self, dps: &Dps) -> Result<()> {
        let p = control_payload(self.dialect, &self.dev_id, now_secs(), dps);
        self.send_json(p).await
    }

    pub async fn heartbeat(&mut self) -> Result<()> {
        let p = heartbeat_payload(self.dialect, &self.dev_id);
        self.send_json(p).await
    }
}

// ------------------------------------------------------------------ runner

#[derive(Debug)]
pub enum Event {
    Connected(Version),
    Dps(Dps),
    Disconnected(String),
}

pub enum Cmd {
    Set(Dps, oneshot::Sender<Result<()>>),
    Query,
    /// Drop the connection (e.g. after a local key refresh).
    Reconnect,
}

pub struct RunCfg {
    pub id: String,
    pub local_key: Arc<Mutex<[u8; 16]>>,
    pub ip: Option<String>,
    pub port: u16,
    /// None: auto (discovery, else try versions in turn).
    pub version: Option<Version>,
    pub device22: bool,
    /// DPs asked for by device22 queries.
    pub query_dps: Vec<String>,
    pub heartbeat: Duration,
    pub poll: Option<Duration>,
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

enum End {
    Stop,
    Reconnect,
}

/// Device task: connect, keep alive, reconnect forever (until `rx` closes).
pub async fn run(cfg: RunCfg, disc: Arc<Discovered>, mut rx: mpsc::Receiver<Cmd>, sink: Sink) {
    let mut backoff = Duration::from_secs(1);
    let mut auto_idx = 0usize;
    // Sleepy / offline devices fail constantly: warn once per outage only.
    let mut warned = false;
    loop {
        let seen = disc.get(&cfg.id);
        let ip = cfg.ip.clone().or_else(|| seen.as_ref().map(|a| a.ip.clone()));
        let version = cfg.version.or_else(|| seen.as_ref().and_then(|a| Version::parse(&a.version))).unwrap_or(AUTO_ORDER[auto_idx % AUTO_ORDER.len()]);
        let started = Instant::now();
        let res = match ip {
            None => Err(anyhow!("waiting for discovery (no ip configured)")),
            Some(ip) => match format!("{ip}:{}", cfg.port).parse::<SocketAddr>().or_else(|_| ip.parse::<SocketAddr>()) {
                Ok(addr) => session(&cfg, addr, version, &mut rx, &sink).await,
                Err(_) => Err(anyhow!("invalid ip '{ip}'")),
            },
        };
        let connected_long = started.elapsed() > Duration::from_secs(60);
        if connected_long {
            warned = false;
        }
        match res {
            Ok(End::Stop) => return,
            Ok(End::Reconnect) => {
                warned = false;
                sink(Event::Disconnected("reconnecting".into()));
                backoff = Duration::from_millis(200);
            }
            Err(e) => {
                let msg = format!("{e:#}");
                if warned {
                    tracing::debug!("tuya {} (v{}): {msg}", cfg.id, version.as_str());
                } else {
                    tracing::warn!("tuya {} (v{}): {msg} (retrying quietly)", cfg.id, version.as_str());
                    warned = true;
                }
                sink(Event::Disconnected(msg));
                if cfg.version.is_none() && seen.is_none() {
                    auto_idx += 1;
                }
                if connected_long {
                    backoff = Duration::from_secs(1);
                }
            }
        }
        // Back off; fail commands meanwhile; wake early on discovery news.
        let sleep = tokio::time::sleep(backoff);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => break,
                _ = disc.changed.notified(), if cfg.ip.is_none() => break,
                c = rx.recv() => match c {
                    None => return,
                    Some(Cmd::Set(_, tx)) => { let _ = tx.send(Err(anyhow!("device {} is unavailable", cfg.id))); }
                    Some(_) => {}
                },
            }
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

async fn session(cfg: &RunCfg, addr: SocketAddr, version: Version, rx: &mut mpsc::Receiver<Cmd>, sink: &Sink) -> Result<End> {
    let key = *cfg.local_key.lock();
    let mut conn = Conn::connect(addr, &cfg.id, version, key).await?;
    if cfg.device22 && version == Version::V33 {
        conn.dialect = Dialect::Device22;
    }
    let dps = conn.query(&cfg.query_dps).await?;
    tracing::info!("tuya {}: connected to {addr} (v{})", cfg.id, version.as_str());
    tracing::debug!("tuya {}: initial dps {:?}", cfg.id, dps);
    sink(Event::Connected(version));
    sink(Event::Dps(dps));
    let mut hb = tokio::time::interval(cfg.heartbeat);
    hb.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    hb.tick().await;
    let poll_every = cfg.poll.unwrap_or(Duration::from_secs(3600 * 24 * 365));
    let mut poll = tokio::time::interval(poll_every);
    poll.tick().await;
    let mut last_rx = Instant::now();
    loop {
        tokio::select! {
            r = conn.read_replies() => {
                last_rx = Instant::now();
                for (command, _rc, reply) in r? {
                    match reply {
                        Reply::Dps(m) => {
                            tracing::trace!("tuya {}: cmd {command:#x}: dps {:?}", cfg.id, m);
                            sink(Event::Dps(m))
                        }
                        Reply::Text(t) if t.contains("data unvalid") && conn.dialect == Dialect::Default => {
                            conn.dialect = Dialect::Device22;
                            conn.send_query(&cfg.query_dps).await?;
                        }
                        other => tracing::trace!("tuya {}: cmd {command:#x}: {other:?}", cfg.id),
                    }
                }
            }
            c = rx.recv() => match c {
                None => return Ok(End::Stop),
                Some(Cmd::Set(dps, tx)) => {
                    let r = conn.set(&dps).await;
                    let failed = r.is_err();
                    if r.is_ok() {
                        sink(Event::Dps(dps));
                    }
                    let _ = tx.send(r.map_err(|e| anyhow!("{e:#}")));
                    if failed {
                        bail!("write failed");
                    }
                }
                Some(Cmd::Query) => conn.send_query(&cfg.query_dps).await?,
                Some(Cmd::Reconnect) => return Ok(End::Reconnect),
            },
            _ = hb.tick() => {
                if last_rx.elapsed() > cfg.heartbeat * 3 {
                    bail!("no data from device for {}s", last_rx.elapsed().as_secs());
                }
                conn.heartbeat().await?;
            }
            _ = poll.tick() => conn.send_query(&cfg.query_dps).await?,
        }
    }
}
