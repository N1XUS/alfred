//! Voice pipeline tests against fake Wyoming services (real TCP, real framing).

use super::audio::{s16_bytes, wav_decode};
use super::pipeline::{run, PipelineEvent, RunRequest, Stage};
use super::wyoming::{self, Event};
use super::*;
use crate::ai::Caller;
use crate::core::storage::Storage;
use crate::core::Context;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

/// Fake Wyoming service: `asr` answers with `transcript`, `tts` sends a sine,
/// `wake` detects after 0.5 s of audio. `server_vad` emits voice-started/stopped.
#[derive(Clone)]
struct Fake {
    asr: Option<(&'static str, &'static str)>,
    tts: bool,
    wake: bool,
    server_vad: bool,
    transcribes: Arc<AtomicUsize>,
}

impl Fake {
    fn new() -> Self {
        Fake { asr: None, tts: false, wake: false, server_vad: false, transcribes: Arc::new(AtomicUsize::new(0)) }
    }
    async fn start(self) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                let f = self.clone();
                tokio::spawn(async move {
                    let _ = f.serve(s).await;
                });
            }
        });
        port
    }
    async fn serve(&self, s: tokio::net::TcpStream) -> anyhow::Result<()> {
        let (r, mut w) = s.into_split();
        let mut r = tokio::io::BufReader::new(r);
        let mut audio = 0usize;
        let (mut mode, mut vad_sent) = ("", false);
        while let Some(e) = wyoming::read_event(&mut r).await? {
            match e.kind.as_str() {
                "describe" => {
                    let mut info = json!({ "asr": [], "tts": [], "wake": [] });
                    if let Some((name, _)) = self.asr {
                        info["asr"] = json!([{ "name": name, "installed": true, "models": [{ "name": "m", "languages": ["en"] }] }]);
                    }
                    if self.tts {
                        info["tts"] = json!([{ "name": "piper", "voices": [{ "name": "en_US-test", "languages": ["en_US"] }] }]);
                    }
                    if self.wake {
                        info["wake"] = json!([{ "name": "openwakeword", "models": [{ "name": "ok_nabu", "languages": ["en"], "phrase": "ok nabu" }] }]);
                    }
                    wyoming::write_event(&mut w, &Event::new("info", info)).await?;
                }
                "transcribe" => {
                    mode = "asr";
                    self.transcribes.fetch_add(1, Ordering::SeqCst);
                }
                "detect" => mode = "wake",
                "audio-chunk" => {
                    audio += e.payload.len();
                    if mode == "wake" && audio >= 16000 {
                        wyoming::write_event(&mut w, &Event::new("detection", json!({ "name": "ok_nabu", "timestamp": 500 }))).await?;
                        mode = "";
                    }
                    if mode == "asr" && self.server_vad && !vad_sent && audio >= 32000 {
                        vad_sent = true;
                        wyoming::write_event(&mut w, &Event::new("voice-started", json!({}))).await?;
                        wyoming::write_event(&mut w, &Event::new("voice-stopped", json!({}))).await?;
                    }
                }
                "audio-stop" if mode == "asr" => {
                    let text = self.asr.map(|a| a.1).unwrap_or("");
                    wyoming::write_event(&mut w, &Event::new("transcript", json!({ "text": text }))).await?;
                }
                "synthesize" => {
                    let fmt = wyoming::AudioFmt { rate: 22050, width: 2, channels: 1 };
                    wyoming::write_event(&mut w, &wyoming::audio_start(fmt)).await?;
                    let pcm = s16_bytes(&(0..2205).map(|i| ((i as f64 * 0.3).sin() * 3000.0) as i16).collect::<Vec<_>>());
                    wyoming::write_event(&mut w, &wyoming::audio_chunk(fmt, 0, pcm)).await?;
                    wyoming::write_event(&mut w, &wyoming::audio_stop(100)).await?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

struct H {
    hub: Arc<Hub>,
    voice: Arc<Voice>,
    im: Arc<crate::integrations::IntegrationManager>,
    _d: tempfile::TempDir,
}

async fn hub() -> H {
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    let engine = crate::automation::Engine::new(hub.clone());
    let ai = Assistant::new(hub.clone(), engine);
    let voice = Voice::get(&hub);
    voice.set_assistant(ai);
    let owner = crate::integrations::demo::virtual_owner("test");
    for (dom, name, st) in [("light", "Kitchen Light", "off"), ("lock", "Front Door", "locked")] {
        let id = hub.register_entity("test", Some(name), dom, name, None, Some("Kitchen"), Some(owner.clone()));
        hub.set_state(&id, st, json!({ "friendly_name": name }).as_object().cloned().unwrap(), Context::new());
    }
    let im = crate::integrations::IntegrationManager::new(hub.clone());
    H { hub, voice, im, _d: d }
}

async fn add(h: &H, port: u16) {
    let opts = json!({ "host": "127.0.0.1", "port": port }).as_object().cloned().unwrap();
    h.im.create_entry("wyoming", "fake", opts).await.unwrap();
}

/// 0.3 s quiet, 1 s loud, 1.5 s quiet at 16 kHz.
fn utterance() -> Vec<Vec<u8>> {
    let mut s: Vec<i16> = vec![10; 4800];
    s.extend((0..16000).map(|i| ((i as f64 * 0.25).sin() * 9000.0) as i16));
    s.extend(vec![10i16; 24000]);
    s16_bytes(&s).chunks(1280).map(<[u8]>::to_vec).collect()
}

fn user() -> Caller {
    let perms = std::sync::Arc::new(crate::auth::perm::Permissions::compile(
        crate::auth::Role::Member,
        &crate::auth::Scope { all: true, sensitive: vec!["lock".into()], ..Default::default() },
        None,
    ));
    Caller::user(crate::auth::Principal::new(Some("u".into()), "u".into(), crate::auth::Role::Member, perms))
}

async fn go(h: &H, start: Stage, end: Stage, text: Option<&str>, chunks: Vec<Vec<u8>>, vad: bool) -> (pipeline::RunOutcome, Vec<PipelineEvent>) {
    go_paced(h, start, end, text, chunks, vad, false).await
}

/// `paced`: 2 ms between 40 ms chunks (lets service events interleave like a live stream).
async fn go_paced(
    h: &H,
    start: Stage,
    end: Stage,
    text: Option<&str>,
    chunks: Vec<Vec<u8>>,
    vad: bool,
    paced: bool,
) -> (pipeline::RunOutcome, Vec<PipelineEvent>) {
    go_after_chime(h, start, end, text, chunks, vad, paced, 0).await
}

#[allow(clippy::too_many_arguments)]
async fn go_after_chime(
    h: &H,
    start: Stage,
    end: Stage,
    text: Option<&str>,
    chunks: Vec<Vec<u8>>,
    vad: bool,
    paced: bool,
    chime_ms: usize,
) -> (pipeline::RunOutcome, Vec<PipelineEvent>) {
    let (atx, arx) = mpsc::channel(4096);
    if paced {
        tokio::spawn(async move {
            for c in chunks {
                if atx.send(c).await.is_err() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
        });
    } else {
        for c in chunks {
            atx.send(c).await.unwrap();
        }
        drop(atx);
    }
    let (etx, mut erx) = mpsc::unbounded_channel();
    let req = RunRequest {
        pipeline: h.voice.pipeline(None).unwrap(),
        start,
        end,
        text: text.map(str::to_owned),
        conversation_id: None,
        caller: user(),
        audio: Some(arx),
        sample_rate: 16000,
        vad,
        chime_ms,
        max_gain_db: 0.0,
        run_start_extra: Default::default(),
    };
    let out = run(h.voice.clone(), req, etx).await;
    let mut ev = vec![];
    while let Ok(e) = erx.try_recv() {
        ev.push(e);
    }
    (out, ev)
}

fn kinds(ev: &[PipelineEvent]) -> Vec<&str> {
    ev.iter().map(|e| e.kind.as_str()).collect()
}

#[tokio::test]
async fn full_voice_run_controls_device_and_serves_tts() {
    let h = hub().await;
    let mut f = Fake::new();
    f.asr = Some(("faster-whisper", "Turn on the kitchen light."));
    f.tts = true;
    add(&h, f.start().await).await;
    assert!(h.hub.states.get("stt.faster_whisper").is_some_and(|s| s.state == "idle"));
    assert!(h.hub.states.get("tts.piper").is_some());

    let (out, ev) = go(&h, Stage::Stt, Stage::Tts, None, utterance(), true).await;
    assert_eq!(
        kinds(&ev),
        vec!["run-start", "stt-start", "stt-vad-start", "stt-vad-end", "stt-end", "intent-start", "intent-end", "tts-start", "tts-end", "run-end"],
        "{ev:#?}"
    );
    assert_eq!(h.hub.states.get("light.kitchen_light").unwrap().state, "on");
    assert!(out.reply.unwrap().contains("Turned on"));
    let response = &ev[6].data["intent_output"]["response"];
    assert_eq!((&response["response_type"], &response["data"]["success"][0]["id"]), (&json!("action_done"), &json!("light.kitchen_light")));
    let tts = out.tts.unwrap();
    assert_eq!(ev[8].data["tts_output"]["url"], json!(tts.url));
    let path = h.voice.tts_cache.resolve(&tts.token).unwrap();
    let (fmt, pcm) = wav_decode(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!((fmt.rate, pcm.len()), (22050, 4410));
    // VAD ended the utterance before the trailing silence was all sent? It must end at ~0.8 s of quiet.
    let end_ms = ev[3].data["timestamp"].as_u64().unwrap();
    assert!((2000..2400).contains(&end_ms), "vad end at {end_ms} ms");
}

/// A panel plays a sound when it starts to listen and hears it itself. That and the pause after it
/// are not the command.
#[tokio::test]
async fn the_listening_sound_is_not_the_command() {
    let h = hub().await;
    let mut f = Fake::new();
    f.asr = Some(("faster-whisper", "Turn on the kitchen light."));
    add(&h, f.start().await).await;
    let tone = |ms: usize, level: f64| -> Vec<Vec<u8>> {
        let s: Vec<i16> = (0..ms * 16).map(|i| ((i as f64 * 0.3).sin() * level) as i16).collect();
        s.chunks(640).map(audio::s16_bytes).collect()
    };
    // The sound on its way, 0.44 s of it, 1.2 s in which the person thinks, then the command.
    let sent = || [tone(160, 20.0), tone(440, 6000.0), tone(1200, 20.0), utterance()].concat();
    let end_ms = |ev: &[PipelineEvent]| ev.iter().find(|e| e.kind == "stt-vad-end").unwrap().data["timestamp"].as_u64().unwrap();

    let (_, ev) = go(&h, Stage::Stt, Stage::Intent, None, sent(), true).await;
    assert!(end_ms(&ev) < 1800, "without the allowance the sound itself ends the command");
    let (_, ev) = go_after_chime(&h, Stage::Stt, Stage::Intent, None, sent(), true, false, 700).await;
    let end = end_ms(&ev);
    assert!((3600..4100).contains(&end), "the command ended at {end} ms");
}

#[tokio::test]
async fn sensitive_voice_command_is_refused() {
    let h = hub().await;
    let mut f = Fake::new();
    f.asr = Some(("faster-whisper", "unlock the front door"));
    add(&h, f.start().await).await;
    let (out, _) = go(&h, Stage::Stt, Stage::Intent, None, utterance(), true).await;
    let reply = out.reply.unwrap();
    assert!(reply.contains("sensitive"), "{reply}");
    assert_eq!(h.hub.states.get("lock.front_door").unwrap().state, "locked");
}

#[tokio::test]
async fn closed_vocabulary_falls_back_to_open() {
    let h = hub().await;
    let mut vosk = Fake::new();
    vosk.asr = Some(("vosk", ""));
    let mut whisper = Fake::new();
    whisper.asr = Some(("faster-whisper", "turn on kitchen light"));
    whisper.server_vad = true;
    let wcount = whisper.transcribes.clone();
    add(&h, vosk.start().await).await;
    add(&h, whisper.start().await).await;
    let p = h.voice.pipeline(None).unwrap();
    assert_eq!(h.voice.stt_chain(&p), vec!["stt.vosk", "stt.faster_whisper"], "auto chain: closed vocabulary first");
    let (out, ev) = go(&h, Stage::Stt, Stage::Stt, None, utterance(), true).await;
    let stt = out.stt.unwrap();
    assert_eq!((stt.engine.as_str(), stt.text.as_str()), ("stt.faster_whisper", "turn on kitchen light"));
    assert_eq!(wcount.load(Ordering::SeqCst), 1);
    assert_eq!(*kinds(&ev).last().unwrap(), "run-end");

    // Explicit chain with the open recogniser first: no fallback needed; it reports server VAD.
    let mut p = p;
    p.stt_engines = vec!["stt.faster_whisper".into(), "stt.vosk".into()];
    let p = h.voice.save_pipeline(p).unwrap();
    h.voice.set_preferred(&p.id).unwrap();
    let (out, ev) = go_paced(&h, Stage::Stt, Stage::Stt, None, utterance(), true, true).await;
    assert_eq!(out.stt.unwrap().engine, "stt.faster_whisper");
    assert!(ev.iter().any(|e| e.kind == "stt-vad-end" && e.data["source"] == "service"), "{ev:#?}");
}

#[tokio::test]
async fn no_speech_and_wake_word() {
    let h = hub().await;
    let mut f = Fake::new();
    f.asr = Some(("vosk", ""));
    f.wake = true;
    add(&h, f.start().await).await;
    let (out, ev) = go(&h, Stage::Stt, Stage::Tts, None, utterance(), true).await;
    assert_eq!(out.error.unwrap().0, "stt-no-text-recognized");
    assert_eq!(kinds(&ev)[kinds(&ev).len() - 2..], ["error", "run-end"]);

    let (out, ev) = go(&h, Stage::WakeWord, Stage::Stt, None, utterance(), false).await;
    assert!(kinds(&ev).contains(&"wake_word-end"), "{ev:#?}");
    assert_eq!(out.error.unwrap().0, "stt-no-text-recognized");
}

#[tokio::test]
async fn text_run_and_missing_tts() {
    let h = hub().await;
    let (out, ev) = go(&h, Stage::Intent, Stage::Tts, Some("turn on the kitchen light"), vec![], false).await;
    // No voice installed: the text reply is enough.
    assert!(out.error.is_none() && out.tts.is_none() && out.reply.is_some(), "{out:?}");
    assert_eq!(*kinds(&ev).last().unwrap(), "run-end");
    // A run that is only about speaking still says why it cannot.
    let (only, _) = go(&h, Stage::Tts, Stage::Tts, Some("hello"), vec![], false).await;
    assert_eq!(only.error.unwrap().0, "tts-not-supported");
    assert!(kinds(&ev).contains(&"intent-end"));
    assert_eq!(h.hub.states.get("light.kitchen_light").unwrap().state, "on");
}

#[tokio::test]
async fn grammar_from_entities_and_bench() {
    let h = hub().await;
    let (doc, n) = grammar::generate(&h.hub, "en");
    assert!(n > 0);
    let lists = doc["lists"].as_object().unwrap();
    assert!(lists["onoff"]["values"].as_array().unwrap().contains(&json!("kitchen light")));
    assert!(lists["area"]["values"].as_array().unwrap().contains(&json!("kitchen")));
    assert!(!lists.contains_key("cover"), "empty lists are dropped");
    let st = h.voice.grammar.write(&h.hub, "en").unwrap();
    assert!(std::path::Path::new(&st.path).is_file());
    for ex in grammar::examples(&h.hub, "en", 20) {
        assert!(crate::intents::classify(&ex).is_some(), "example not understood: {ex}");
    }

    let mut f = Fake::new();
    f.asr = Some(("faster-whisper", "turn on the kitchen light"));
    f.tts = true;
    add(&h, f.start().await).await;
    let p = h.voice.pipeline(None).unwrap();
    let clips = bench::corpus(&h.voice, &p, 20).await.unwrap();
    assert!(clips.iter().any(|c| c.text == "turn on the kitchen light"), "{:?}", clips.iter().map(|c| &c.text).collect::<Vec<_>>());
    let r = bench::run(&h.voice, &p, &clips, true, &Default::default()).await.unwrap();
    assert_eq!(r.providers.len(), 1);
    let pr = &r.providers[0];
    assert_eq!(pr.results.len(), clips.len());
    assert!(pr.latency_ms_p95 >= pr.latency_ms_p50);
    assert!(pr.results.iter().any(|c| c.intent_match && c.wer == 0.0));
}

#[tokio::test]
async fn tts_speak_plays_on_media_player() {
    let h = hub().await;
    let mut f = Fake::new();
    f.tts = true;
    add(&h, f.start().await).await;
    register_services(&h.hub);
    let got = Arc::new(parking_lot::Mutex::new(vec![]));
    let g2 = got.clone();
    let owner = Arc::new(crate::integrations::FnOwner {
        name: "mp".into(),
        f: move |_h: Arc<Hub>, c: ServiceCall| {
            let g = g2.clone();
            async move {
                g.lock().push((c.service.clone(), c.data.clone()));
                Ok(Value::Null)
            }
        },
    });
    let id = h.hub.register_entity("test", Some("tv"), "media_player", "TV", None, None, Some(owner));
    h.hub.set_state(&id, "on", Default::default(), Context::new());
    let r = h
        .hub
        .call_service(
            "tts",
            "speak",
            Target::default(),
            json!({ "message": "Hello", "media_player_entity_id": id }).as_object().cloned().unwrap(),
            Context::new(),
        )
        .await
        .unwrap();
    let url = r.response["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with("http://") && url.contains("/api/tts_proxy/") && url.ends_with(".wav"), "{url}");
    let calls = got.lock().clone();
    assert_eq!(calls[0].0, "play_media");
    assert_eq!(calls[0].1["media_content_id"], json!(url));
    let token = url.rsplit('/').next().unwrap().trim_end_matches(".wav");
    assert!(h.voice.tts_cache.resolve(token).is_some());
    assert!(h
        .hub
        .call_service(
            "tts",
            "speak",
            Target::default(),
            json!({ "message": "x", "media_player_entity_id": "light.kitchen_light" }).as_object().cloned().unwrap(),
            Context::new()
        )
        .await
        .is_err());
}

#[test]
fn pipeline_validation() {
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    let v = Voice::get(&hub);
    assert_eq!(v.pipelines()[0].id, DEFAULT_ID);
    assert!(v.save_pipeline(Pipeline { conversation_engine: "x".into(), ..Default::default() }).is_err());
    assert!(v.save_pipeline(Pipeline { stt_engines: vec!["tts.x".into()], ..Default::default() }).is_err());
    let p = v.save_pipeline(Pipeline { name: "Kitchen".into(), ..Default::default() }).unwrap();
    assert_eq!(v.pipelines().len(), 1, "the implicit default disappears once one is saved");
    assert_eq!(v.preferred_id(), Some(p.id.clone()));
    assert!(v.delete_pipeline(&p.id).unwrap());
    assert!(lang_match("en_US", "en") && !lang_match("de", "en"));
}

/// ESPHome voice satellite against a fake device: request → audio over the API
/// → pipeline events, TTS URL + streamed TTS audio, announce.
#[tokio::test]
async fn esphome_satellite_round_trip() {
    use crate::integrations::esphome::frame::{Codec, FrameReader, FrameWriter};
    use crate::integrations::esphome::proto::{self as p, enc, id};
    use prost::Message;

    let h = hub().await;
    let mut f = Fake::new();
    f.asr = Some(("faster-whisper", "turn on the kitchen light"));
    f.tts = true;
    add(&h, f.start().await).await;

    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let (log_tx, mut log) = mpsc::unbounded_channel::<(u16, Vec<u8>)>();
    tokio::spawn(async move {
        let (s, _) = l.accept().await.unwrap();
        let (rh, wh) = s.into_split();
        let mut r = FrameReader::new(rh, Codec::Plain);
        let mut w = FrameWriter::new(wh, Codec::Plain);
        while let Ok((t, d)) = r.recv().await {
            match t {
                id::HELLO_REQUEST => w
                    .send(
                        id::HELLO_RESPONSE,
                        &enc(&p::HelloResponse { api_version_major: 1, api_version_minor: 10, server_info: "fake".into(), name: "sat".into() }),
                    )
                    .await
                    .unwrap(),
                id::CONNECT_REQUEST => w.send(id::CONNECT_RESPONSE, &enc(&p::ConnectResponse { invalid_password: false })).await.unwrap(),
                id::DEVICE_INFO_REQUEST => {
                    let flags = p::va_feature::VOICE_ASSISTANT | p::va_feature::API_AUDIO | p::va_feature::SPEAKER | p::va_feature::ANNOUNCE;
                    let dev = p::DeviceInfoResponse {
                        name: "sat".into(),
                        friendly_name: "Hall".into(),
                        mac_address: "11:22:33:44:55:66".into(),
                        voice_assistant_feature_flags: flags,
                        ..Default::default()
                    };
                    w.send(id::DEVICE_INFO_RESPONSE, &enc(&dev)).await.unwrap();
                }
                id::LIST_ENTITIES_REQUEST => w.send(id::LIST_DONE, &[]).await.unwrap(),
                id::SUBSCRIBE_VOICE_ASSISTANT_REQUEST => {
                    let sub = p::SubscribeVoiceAssistantRequest::decode(&d[..]).unwrap();
                    assert!(sub.subscribe && sub.flags == p::VA_SUBSCRIBE_API_AUDIO);
                    w.send(id::VOICE_ASSISTANT_REQUEST, &enc(&p::VoiceAssistantRequest { start: true, flags: p::VA_REQUEST_USE_VAD, ..Default::default() }))
                        .await
                        .unwrap();
                }
                id::VOICE_ASSISTANT_RESPONSE => {
                    for c in utterance() {
                        w.send(id::VOICE_ASSISTANT_AUDIO, &enc(&p::VoiceAssistantAudio { data: c, end: false })).await.unwrap();
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    }
                }
                id::VOICE_ASSISTANT_ANNOUNCE_REQUEST => {
                    w.send(id::VOICE_ASSISTANT_ANNOUNCE_FINISHED, &enc(&p::VoiceAssistantAnnounceFinished { success: true })).await.unwrap();
                }
                id::PING_REQUEST => w.send(id::PING_RESPONSE, &[]).await.unwrap(),
                _ => {}
            }
            let _ = log_tx.send((t, d));
        }
    });
    // Satellites act as `restricted` within their own area: put it in the kitchen with the light.
    let kitchen = h.hub.registry.ensure_area("Kitchen").id;
    h.hub.registry.get_or_create_entity("esphome", Some("11:22:33:44:55:66-assist_satellite"), "assist_satellite.hall_assist_satellite", None, Some(kitchen));
    let opts = json!({ "host": "127.0.0.1", "port": port }).as_object().cloned().unwrap();
    h.im.create_entry("esphome", "sat", opts).await.unwrap();

    let mut events = vec![];
    let mut audio_bytes = 0;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    while let Ok(Some((t, d))) = tokio::time::timeout_at(deadline, log.recv()).await {
        if t == id::VOICE_ASSISTANT_EVENT_RESPONSE {
            let e = p::VoiceAssistantEventResponse::decode(&d[..]).unwrap();
            let done = e.event_type == p::va_event::RUN_END;
            events.push(e);
            if done {
                break;
            }
        } else if t == id::VOICE_ASSISTANT_AUDIO {
            audio_bytes += p::VoiceAssistantAudio::decode(&d[..]).unwrap().data.len();
        }
    }
    let types: Vec<i32> = events.iter().map(|e| e.event_type).collect();
    use p::va_event as e;
    assert_eq!(
        types,
        vec![
            e::RUN_START,
            e::STT_START,
            e::STT_VAD_START,
            e::STT_VAD_END,
            e::STT_END,
            e::INTENT_START,
            e::INTENT_END,
            e::TTS_START,
            e::TTS_END,
            e::TTS_STREAM_START,
            e::TTS_STREAM_END,
            e::RUN_END
        ]
    );
    let url = &events[8].data[0];
    assert_eq!(url.name, "url");
    assert!(url.value.starts_with("http://") && url.value.contains("/api/tts_proxy/"), "{}", url.value);
    // 0.1 s at 22.05 kHz → 16 kHz s16 mono = 3200 bytes.
    assert_eq!(audio_bytes, 3200);
    assert_eq!(h.hub.states.get("light.kitchen_light").unwrap().state, "on");
    let sat = "assist_satellite.hall_assist_satellite";
    assert_eq!(h.hub.states.get(sat).unwrap().state, "idle");

    h.hub
        .call_service(
            "assist_satellite",
            "announce",
            Target::entities([sat]),
            json!({ "message": "Dinner is ready" }).as_object().cloned().unwrap(),
            Context::new(),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn satellite_principal_is_restricted_to_its_area() {
    let h = hub().await;
    let kitchen = h.hub.registry.ensure_area("Kitchen").id;
    let cfg = crate::ai::AiConfig { allow_control: true, allow_sensitive: true, ..Default::default() };
    let sat = Caller::user(crate::auth::Principal::satellite(&h.hub, "assist_satellite.kitchen", Some(kitchen)));
    let gate = super::gate_for(&h.hub, &cfg, &sat);
    assert!(gate("light", "turn_on", &["light.kitchen_light".to_owned()]).is_ok());
    assert!(gate("lock", "unlock", &["lock.front_door".to_owned()]).is_err(), "never sensitive, even with allow_sensitive");
    // No area yet: nothing to control.
    let lost = Caller::user(crate::auth::Principal::satellite(&h.hub, "assist_satellite.new", None));
    assert!(super::gate_for(&h.hub, &cfg, &lost)("light", "turn_on", &["light.kitchen_light".to_owned()]).is_err());
}

/// A voice board sends the same conversation id with every command: the second one must work
/// like the first. Someone else's conversation is not continued, and is no reason to fail.
#[tokio::test]
async fn a_satellite_continues_its_conversation() {
    let h = hub().await;
    let voice = Voice::get(&h.hub);
    let kitchen = h.hub.registry.ensure_area("Kitchen").id;
    let board = |name: &str| Caller::user(crate::auth::Principal::satellite(&h.hub, name, Some(kitchen.clone())));
    let light = || h.hub.states.get("light.kitchen_light").unwrap().state;

    let mine = board("assist_satellite.kitchen");
    let first = voice.converse("turn on the kitchen light", None, mine.clone(), true).await.unwrap();
    assert_eq!(light(), "on");
    let second = voice.converse("turn off the kitchen light", Some(first.conversation_id.clone()), mine, true).await.unwrap();
    assert_eq!((light().as_str(), &second.conversation_id), ("off", &first.conversation_id));

    let other = voice.converse("turn on the kitchen light", Some(first.conversation_id.clone()), board("assist_satellite.hall"), true).await.unwrap();
    assert_eq!(light(), "on");
    assert_ne!(other.conversation_id, first.conversation_id);
}

/// A satellite that disconnects mid-utterance must not have the partial
/// utterance executed: its pipeline run is aborted with the connection.
#[tokio::test]
async fn esphome_satellite_disconnect_aborts_run() {
    use crate::integrations::esphome::frame::{Codec, FrameReader, FrameWriter};
    use crate::integrations::esphome::proto::{self as p, enc, id};

    let h = hub().await;
    let mut f = Fake::new();
    f.asr = Some(("faster-whisper", "turn on the kitchen light"));
    add(&h, f.start().await).await;

    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let (gone_tx, gone) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let (s, _) = l.accept().await.unwrap();
        let (rh, wh) = s.into_split();
        let mut r = FrameReader::new(rh, Codec::Plain);
        let mut w = FrameWriter::new(wh, Codec::Plain);
        while let Ok((t, _)) = r.recv().await {
            match t {
                id::HELLO_REQUEST => w
                    .send(
                        id::HELLO_RESPONSE,
                        &enc(&p::HelloResponse { api_version_major: 1, api_version_minor: 10, server_info: "fake".into(), name: "sat".into() }),
                    )
                    .await
                    .unwrap(),
                id::CONNECT_REQUEST => w.send(id::CONNECT_RESPONSE, &enc(&p::ConnectResponse { invalid_password: false })).await.unwrap(),
                id::DEVICE_INFO_REQUEST => {
                    let flags = p::va_feature::VOICE_ASSISTANT | p::va_feature::API_AUDIO;
                    let dev = p::DeviceInfoResponse {
                        name: "sat".into(),
                        friendly_name: "Hall".into(),
                        mac_address: "11:22:33:44:55:77".into(),
                        voice_assistant_feature_flags: flags,
                        ..Default::default()
                    };
                    w.send(id::DEVICE_INFO_RESPONSE, &enc(&dev)).await.unwrap();
                }
                id::LIST_ENTITIES_REQUEST => w.send(id::LIST_DONE, &[]).await.unwrap(),
                id::SUBSCRIBE_VOICE_ASSISTANT_REQUEST => {
                    w.send(id::VOICE_ASSISTANT_REQUEST, &enc(&p::VoiceAssistantRequest { start: true, flags: p::VA_REQUEST_USE_VAD, ..Default::default() }))
                        .await
                        .unwrap();
                }
                id::VOICE_ASSISTANT_RESPONSE => {
                    // Half an utterance, then the satellite drops off the network.
                    for c in utterance().into_iter().take(20) {
                        w.send(id::VOICE_ASSISTANT_AUDIO, &enc(&p::VoiceAssistantAudio { data: c, end: false })).await.unwrap();
                    }
                    break;
                }
                id::PING_REQUEST => w.send(id::PING_RESPONSE, &[]).await.unwrap(),
                _ => {}
            }
        }
        drop((r, w));
        let _ = gone_tx.send(());
    });
    let opts = json!({ "host": "127.0.0.1", "port": port }).as_object().cloned().unwrap();
    h.im.create_entry("esphome", "sat", opts).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), gone).await.unwrap().unwrap();
    let sat = "assist_satellite.hall_assist_satellite";
    for _ in 0..100 {
        if h.hub.states.get(sat).is_some_and(|s| s.state == "unavailable") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(h.hub.states.get(sat).unwrap().state, "unavailable");
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(h.hub.states.get("light.kitchen_light").unwrap().state, "off", "partial utterance not executed");
}
