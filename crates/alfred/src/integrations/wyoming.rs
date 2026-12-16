//! Wyoming protocol services (STT / TTS / wake word), e.g. wyoming-faster-whisper,
//! wyoming-piper, wyoming-openwakeword, wyoming-vosk. The config flow takes
//! host:port and runs `describe` to find out what the service offers; each
//! program becomes an `stt.*` / `tts.*` / `wake_word.*` entity and a voice
//! provider. Discovered via mDNS `_wyoming._tcp`.

use super::{Integration, Meta, SetupCtx};
use crate::core::{slugify, Context, Hub};
use crate::voice::wyoming::{self, Info, Program};
use crate::voice::{ModelInfo, Provider, ProviderKind, Voice, VoiceInfo};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

const K_INFO: &str = "voice/wyoming_info/";
const RECHECK: Duration = Duration::from_secs(60);

pub struct Wyoming;

fn is_closed(p: &Program, opt: Option<bool>) -> bool {
    opt.unwrap_or_else(|| p.name.to_lowercase().contains("vosk") || p.description.as_deref().unwrap_or("").to_lowercase().contains("vosk"))
}

/// Providers described by `info` (pure; used by setup and tests).
pub fn providers(entry_id: &str, host: &str, port: u16, info: &Info, closed: Option<bool>) -> Vec<(Provider, String)> {
    let mut out = vec![];
    let langs = |ms: &[wyoming::Model]| {
        let mut l: Vec<String> = ms.iter().flat_map(|m| m.languages.iter().cloned()).collect();
        l.sort();
        l.dedup();
        l
    };
    let models = |ms: &[wyoming::Model]| {
        ms.iter().map(|m| ModelInfo { name: m.name.clone(), languages: m.languages.clone(), phrase: m.phrase.clone() }).collect::<Vec<_>>()
    };
    let mut push = |kind: ProviderKind, p: &Program, closed_vocabulary: bool| {
        let all: Vec<wyoming::Model> = if kind == ProviderKind::Tts { p.voices.clone() } else { p.models.clone() };
        let pv = Provider {
            entity_id: String::new(),
            kind,
            name: p.name.clone(),
            program: p.description.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| p.name.clone()),
            host: host.to_owned(),
            port,
            entry_id: entry_id.to_owned(),
            available: true,
            closed_vocabulary,
            languages: langs(&all),
            models: if kind == ProviderKind::Tts { vec![] } else { models(&all) },
            generation: 0,
            voices: if kind == ProviderKind::Tts {
                p.voices
                    .iter()
                    .map(|v| VoiceInfo {
                        name: v.name.clone(),
                        languages: v.languages.clone(),
                        speakers: v.speakers.clone().unwrap_or_default().into_iter().map(|s| s.name).collect(),
                    })
                    .collect()
            } else {
                vec![]
            },
        };
        out.push((pv, format!("{}-{}", kind.domain(), slugify(&p.name))));
    };
    for p in &info.asr {
        push(ProviderKind::Stt, p, is_closed(p, closed));
    }
    for p in &info.tts {
        push(ProviderKind::Tts, p, false);
    }
    for p in &info.wake {
        push(ProviderKind::WakeWord, p, false);
    }
    out
}

fn attrs(p: &Provider) -> Map<String, Value> {
    let mut a = Map::new();
    a.insert("friendly_name".into(), json!(p.name));
    a.insert("program".into(), json!(p.program));
    a.insert("languages".into(), json!(p.languages));
    if p.kind == ProviderKind::Stt {
        a.insert("closed_vocabulary".into(), json!(p.closed_vocabulary));
    }
    if !p.voices.is_empty() {
        a.insert("voices".into(), json!(p.voices.len()));
    }
    a.insert(
        "icon".into(),
        json!(match p.kind {
            ProviderKind::Stt => "microphone-message",
            ProviderKind::Tts => "speaker-message",
            ProviderKind::WakeWord => "chat-sleep",
        }),
    );
    a
}

fn publish(hub: &Arc<Hub>, ids: &[String], up: bool) {
    for id in ids {
        if let Some(p) = Voice::get(hub).provider(id) {
            hub.set_state(id, if up { "idle" } else { crate::core::STATE_UNAVAILABLE }, attrs(&p), Context::new());
        }
    }
}

struct Guard(Arc<Hub>, String, u64);

impl Drop for Guard {
    fn drop(&mut self) {
        Voice::get(&self.0).remove_entry(&self.1, self.2);
    }
}

const META: Meta = Meta::new(
    "wyoming",
    "Wyoming (voice services)",
    "Speech-to-text, text-to-speech and wake word services over the Wyoming protocol (whisper, piper, vosk, openWakeWord)",
);

#[async_trait]
impl Integration for Wyoming {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::matchers::mdns;
        crate::discovery::Matchers {
            mdns: vec![mdns("_wyoming._tcp").unique_id("{name}").title("{name}").prefill("host", "{host}").prefill("port", "{port}")],
            ..Default::default()
        }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["host", "port"],
            "properties": {
                "host": { "type": "string", "title": "Host / IP", "examples": ["192.168.1.20", "localhost"] },
                "port": { "type": "integer", "title": "Port", "default": 10300, "examples": [10300, 10200, 10400] },
                "closed_vocabulary": { "type": "boolean", "title": "Closed vocabulary STT (wyoming-vosk with --limit-sentences; default: detect)" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let host = ctx.opt_str("host").ok_or_else(|| anyhow!("host is required"))?.trim().to_owned();
        if host.is_empty() || host.contains('/') || host.contains(' ') {
            bail!("host must be a hostname or IP");
        }
        let port = ctx.opt_f64("port").map(|p| p as u16).filter(|p| *p > 0).ok_or_else(|| anyhow!("port is required"))?;
        let closed = ctx.opt_bool("closed_vocabulary");
        let entry_id = ctx.entry.entry_id.clone();
        let key = format!("{K_INFO}{entry_id}");
        let (info, up) = match wyoming::describe(&host, port).await {
            Ok(i) => {
                ctx.hub.storage.set(&key, &i)?;
                (i, true)
            }
            // Known service that is down right now (e.g. hub booted first): keep it, retry.
            Err(e) => match ctx.hub.storage.get::<Info>(&key)? {
                Some(i) => {
                    tracing::warn!("wyoming {host}:{port}: {e:#} (will retry)");
                    (i, false)
                }
                None => bail!("could not reach a Wyoming service at {host}:{port}: {e:#}"),
            },
        };
        if info.is_empty() {
            bail!("{host}:{port} offers no speech-to-text, text-to-speech or wake word program");
        }
        let voice = Voice::get(&ctx.hub);
        static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let generation = GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut ids = vec![];
        for (mut p, uid) in providers(&entry_id, &host, port, &info, closed) {
            let domain = p.kind.domain();
            let id = ctx.add_entity(&uid, domain, &p.name.clone(), None, None, None);
            p.entity_id = id.clone();
            p.available = up;
            p.generation = generation;
            voice.register_provider(p);
            ids.push(id);
        }
        publish(&ctx.hub, &ids, up);
        let hub = ctx.hub.clone();
        let guard = Guard(hub.clone(), entry_id.clone(), generation);
        ctx.spawn(async move {
            let _g = guard;
            let mut was = up;
            loop {
                tokio::time::sleep(RECHECK).await;
                let now = wyoming::describe(&host, port).await.is_ok();
                if now != was {
                    tracing::info!("wyoming {host}:{port} is {}", if now { "back" } else { "unreachable" });
                    Voice::get(&hub).set_available(&entry_id, now);
                    publish(&hub, &ids, now);
                    was = now;
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_from_info() {
        let info: Info = serde_json::from_value(json!({
            "asr": [{"name": "vosk", "description": "Vosk", "models": [{"name": "vosk-model-small-en-us-0.15", "languages": ["en"]}]}],
            "tts": [{"name": "piper", "voices": [{"name": "en_US-lessac-medium", "languages": ["en_US"], "speakers": [{"name": "a"}]}]}],
            "wake": [{"name": "openwakeword", "models": [{"name": "ok_nabu", "languages": ["en"], "phrase": "ok nabu"}]}]
        }))
        .unwrap();
        let ps = providers("e1", "h", 1, &info, None);
        assert_eq!(ps.len(), 3);
        assert!(ps[0].0.closed_vocabulary && ps[0].0.languages == vec!["en"]);
        assert_eq!(ps[1].0.voices[0].speakers, vec!["a"]);
        assert_eq!(ps[2].0.models[0].phrase.as_deref(), Some("ok nabu"));
        assert_eq!(ps[2].1, "wake_word-openwakeword");
        assert!(!providers("e1", "h", 1, &info, Some(false))[0].0.closed_vocabulary);
    }
}
