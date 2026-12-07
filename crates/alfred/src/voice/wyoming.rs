//! Wyoming protocol client (rhasspy/wyoming), used for STT, TTS and wake word
//! services running outside the hub.
//!
//! Framing: one JSON header line `{"type", "data"?, "data_length"?, "payload_length"?}\n`,
//! then `data_length` bytes of JSON merged into `data`, then `payload_length`
//! bytes of binary payload (audio). Every read is size-capped and time-limited.

use anyhow::{anyhow, bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;

/// Max header line.
pub const MAX_LINE: usize = 64 * 1024;
/// Max extra JSON data block.
pub const MAX_DATA: usize = 1024 * 1024;
/// Max binary payload of one event (an audio chunk).
pub const MAX_PAYLOAD: usize = 4 * 1024 * 1024;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const IO_TIMEOUT: Duration = Duration::from_secs(30);
/// Protocol version we claim.
const VERSION: &str = "1.5.2";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Event {
    pub kind: String,
    pub data: Map<String, Value>,
    pub payload: Vec<u8>,
}

impl Event {
    pub fn new(kind: &str, data: Value) -> Self {
        Self { kind: kind.to_owned(), data: data.as_object().cloned().unwrap_or_default(), payload: vec![] }
    }
    pub fn with_payload(mut self, p: Vec<u8>) -> Self {
        self.payload = p;
        self
    }
    pub fn str(&self, k: &str) -> Option<&str> {
        self.data.get(k).and_then(Value::as_str)
    }
    pub fn u64(&self, k: &str) -> Option<u64> {
        self.data.get(k).and_then(Value::as_u64)
    }

    /// Wire bytes (header line, inline data, payload).
    pub fn encode(&self) -> Vec<u8> {
        let mut h = Map::new();
        h.insert("type".into(), json!(self.kind));
        h.insert("version".into(), json!(VERSION));
        if !self.data.is_empty() {
            h.insert("data".into(), Value::Object(self.data.clone()));
        }
        if !self.payload.is_empty() {
            h.insert("payload_length".into(), json!(self.payload.len()));
        }
        // serde_json never emits raw newlines, so this is one line.
        let mut out = serde_json::to_vec(&Value::Object(h)).unwrap_or_default();
        out.push(b'\n');
        out.extend_from_slice(&self.payload);
        out
    }
}

/// Audio format of `audio-*` events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFmt {
    pub rate: u32,
    pub width: u16,
    pub channels: u16,
}

impl AudioFmt {
    pub const STT: AudioFmt = AudioFmt { rate: 16000, width: 2, channels: 1 };
    pub fn json(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("rate".into(), json!(self.rate));
        m.insert("width".into(), json!(self.width));
        m.insert("channels".into(), json!(self.channels));
        m
    }
    pub fn from_event(e: &Event) -> Option<Self> {
        Some(Self { rate: e.u64("rate")? as u32, width: e.u64("width")? as u16, channels: e.u64("channels")? as u16 })
    }
}

pub fn audio_start(fmt: AudioFmt) -> Event {
    let mut d = fmt.json();
    d.insert("timestamp".into(), json!(0));
    Event { kind: "audio-start".into(), data: d, payload: vec![] }
}

pub fn audio_chunk(fmt: AudioFmt, timestamp_ms: u64, pcm: Vec<u8>) -> Event {
    let mut d = fmt.json();
    d.insert("timestamp".into(), json!(timestamp_ms));
    Event { kind: "audio-chunk".into(), data: d, payload: pcm }
}

pub fn audio_stop(timestamp_ms: u64) -> Event {
    Event::new("audio-stop", json!({ "timestamp": timestamp_ms }))
}

/// Read one event. `Ok(None)` on a clean EOF before a header.
pub async fn read_event<R: AsyncBufRead + Unpin>(r: &mut R) -> Result<Option<Event>> {
    let mut line = Vec::new();
    let n = (&mut *r).take(MAX_LINE as u64 + 1).read_until(b'\n', &mut line).await?;
    if n == 0 {
        return Ok(None);
    }
    if line.last() != Some(&b'\n') {
        if line.len() > MAX_LINE {
            bail!("wyoming header too long");
        }
        bail!("connection closed mid-header");
    }
    let h: Value = serde_json::from_slice(&line).context("bad wyoming header")?;
    let kind = h.get("type").and_then(Value::as_str).ok_or_else(|| anyhow!("wyoming header without type"))?.to_owned();
    let mut data = h.get("data").and_then(Value::as_object).cloned().unwrap_or_default();
    let len = |k: &str| h.get(k).and_then(Value::as_u64).unwrap_or(0) as usize;
    let (dl, pl) = (len("data_length"), len("payload_length"));
    if dl > MAX_DATA || pl > MAX_PAYLOAD {
        bail!("wyoming event too large ({dl} data / {pl} payload bytes)");
    }
    if dl > 0 {
        let mut buf = vec![0u8; dl];
        r.read_exact(&mut buf).await?;
        if let Value::Object(extra) = serde_json::from_slice::<Value>(&buf).context("bad wyoming data")? {
            data.extend(extra);
        }
    }
    let mut payload = vec![0u8; pl];
    if pl > 0 {
        r.read_exact(&mut payload).await?;
    }
    Ok(Some(Event { kind, data, payload }))
}

pub async fn write_event<W: AsyncWrite + Unpin>(w: &mut W, e: &Event) -> Result<()> {
    tokio::time::timeout(IO_TIMEOUT, w.write_all(&e.encode())).await.map_err(|_| anyhow!("wyoming write timeout"))??;
    Ok(())
}

pub type Reader = BufReader<OwnedReadHalf>;
pub type Writer = OwnedWriteHalf;

/// Connect (bounded) to a Wyoming service.
pub async fn connect(host: &str, port: u16) -> Result<(Reader, Writer)> {
    let s = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port)))
        .await
        .map_err(|_| anyhow!("timeout connecting to {host}:{port}"))?
        .with_context(|| format!("connecting to {host}:{port}"))?;
    s.set_nodelay(true)?;
    let (r, w) = s.into_split();
    Ok((BufReader::new(r), w))
}

/// Read with the default timeout; EOF is an error.
pub async fn recv(r: &mut Reader, timeout: Duration) -> Result<Event> {
    tokio::time::timeout(timeout, read_event(r)).await.map_err(|_| anyhow!("wyoming service did not answer in {}s", timeout.as_secs()))??.ok_or_else(|| anyhow!("wyoming service closed the connection"))
}

// ---------------------------------------------------------------- describe

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Attribution {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Speaker {
    pub name: String,
}

/// An ASR / wake model or a TTS voice.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Model {
    pub name: String,
    pub description: Option<String>,
    pub languages: Vec<String>,
    pub installed: bool,
    pub version: Option<String>,
    /// Wake word phrase.
    pub phrase: Option<String>,
    pub speakers: Option<Vec<Speaker>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Program {
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub installed: bool,
    pub attribution: Attribution,
    pub models: Vec<Model>,
    pub voices: Vec<Model>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Info {
    pub asr: Vec<Program>,
    pub tts: Vec<Program>,
    pub wake: Vec<Program>,
}

impl Info {
    pub fn is_empty(&self) -> bool {
        self.asr.is_empty() && self.tts.is_empty() && self.wake.is_empty()
    }
}

/// `describe` → `info`.
pub async fn describe(host: &str, port: u16) -> Result<Info> {
    let (mut r, mut w) = connect(host, port).await?;
    write_event(&mut w, &Event::new("describe", json!({}))).await?;
    loop {
        let e = recv(&mut r, Duration::from_secs(10)).await?;
        if e.kind == "info" {
            return serde_json::from_value(Value::Object(e.data)).context("bad info from wyoming service");
        }
    }
}

// ---------------------------------------------------------------- tts

/// Raw synthesized audio.
#[derive(Debug, Clone, PartialEq)]
pub struct Audio {
    pub fmt: AudioFmt,
    pub pcm: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VoiceSel {
    pub name: Option<String>,
    pub language: Option<String>,
    pub speaker: Option<String>,
}

/// `synthesize` → `audio-start`, `audio-chunk`…, `audio-stop`. `max_bytes` caps the PCM.
pub async fn synthesize(host: &str, port: u16, text: &str, voice: &VoiceSel, max_bytes: usize) -> Result<Audio> {
    let fut = async {
        let (mut r, mut w) = connect(host, port).await?;
        let mut v = Map::new();
        if let Some(n) = &voice.name {
            v.insert("name".into(), json!(n));
        }
        if let Some(l) = &voice.language {
            v.insert("language".into(), json!(l));
        }
        if let Some(s) = &voice.speaker {
            v.insert("speaker".into(), json!(s));
        }
        let mut d = json!({ "text": text });
        if !v.is_empty() {
            d["voice"] = Value::Object(v);
        }
        write_event(&mut w, &Event::new("synthesize", d)).await?;
        let mut fmt: Option<AudioFmt> = None;
        let mut pcm = Vec::new();
        loop {
            let e = recv(&mut r, IO_TIMEOUT).await?;
            match e.kind.as_str() {
                "audio-start" => fmt = AudioFmt::from_event(&e),
                "audio-chunk" => {
                    if fmt.is_none() {
                        fmt = AudioFmt::from_event(&e);
                    }
                    if pcm.len() + e.payload.len() > max_bytes {
                        bail!("synthesized audio exceeds {} bytes", max_bytes);
                    }
                    pcm.extend_from_slice(&e.payload);
                }
                "audio-stop" => break,
                "error" => bail!("TTS service error: {}", e.str("text").unwrap_or("unknown")),
                _ => {}
            }
        }
        let fmt = fmt.ok_or_else(|| anyhow!("TTS service sent no audio format"))?;
        Ok(Audio { fmt, pcm })
    };
    tokio::time::timeout(Duration::from_secs(90), fut).await.map_err(|_| anyhow!("TTS timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roundtrip_inline_and_data_length() {
        let e = audio_chunk(AudioFmt::STT, 30, vec![1, 2, 3, 4]);
        let bytes = e.encode();
        let mut r = BufReader::new(&bytes[..]);
        let got = read_event(&mut r).await.unwrap().unwrap();
        assert_eq!(got.kind, "audio-chunk");
        assert_eq!(got.payload, vec![1, 2, 3, 4]);
        assert_eq!(got.u64("rate"), Some(16000));
        assert!(read_event(&mut r).await.unwrap().is_none());

        // Newer servers send data separately via data_length.
        let data = br#"{"text":"hi there"}"#;
        let mut raw = format!("{{\"type\":\"transcript\",\"data_length\":{}}}\n", data.len()).into_bytes();
        raw.extend_from_slice(data);
        let got = read_event(&mut BufReader::new(&raw[..])).await.unwrap().unwrap();
        assert_eq!(got.str("text"), Some("hi there"));
    }

    #[tokio::test]
    async fn caps_sizes() {
        let raw = format!("{{\"type\":\"audio-chunk\",\"payload_length\":{}}}\n", MAX_PAYLOAD + 1).into_bytes();
        assert!(read_event(&mut BufReader::new(&raw[..])).await.is_err());
        let long = vec![b'a'; MAX_LINE + 10];
        assert!(read_event(&mut BufReader::new(&long[..])).await.is_err());
        let trunc = b"{\"type\":\"x\",\"payload_length\":10}\nabc".to_vec();
        assert!(read_event(&mut BufReader::new(&trunc[..])).await.is_err());
    }

    #[test]
    fn parses_info() {
        let v = json!({"asr":[{"name":"faster-whisper","installed":true,"attribution":{"name":"x","url":"y"},"models":[{"name":"tiny-int8","languages":["en","de"],"installed":true}]}],
            "tts":[{"name":"piper","voices":[{"name":"en_US-lessac-medium","languages":["en_US"],"speakers":null}]}],"wake":[],"handle":[],"intent":[]});
        let i: Info = serde_json::from_value(v).unwrap();
        assert_eq!(i.asr[0].models[0].languages, vec!["en", "de"]);
        assert_eq!(i.tts[0].voices[0].name, "en_US-lessac-medium");
    }
}
