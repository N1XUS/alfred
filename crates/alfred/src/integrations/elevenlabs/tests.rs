use super::*;
use crate::integrations::helpers_ext::testutil::*;
use crate::voice::audio::wav_encode;
use crate::voice::wyoming::AudioFmt;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;

/// Requests the fake service got: (path and query, body as text).
type Seen = Arc<Mutex<Vec<(String, String)>>>;

fn authorized(h: &HeaderMap) -> bool {
    h.get("xi-api-key").and_then(|v| v.to_str().ok()) == Some("key")
}

/// A fake ElevenLabs API on localhost.
async fn service() -> (String, Seen) {
    let seen: Seen = Arc::default();
    let (s1, s2, s3) = (seen.clone(), seen.clone(), seen.clone());
    let app = axum::Router::new()
        .route(
            "/v2/voices",
            axum::routing::get(move |h: HeaderMap, RawQuery(q): RawQuery| async move {
                s1.lock().push((format!("/v2/voices?{}", q.unwrap_or_default()), String::new()));
                if !authorized(&h) {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                axum::Json(json!({"voices": [
                    {"voice_id": "v1", "name": "Rachel", "verified_languages": [{"language": "en", "model_id": "eleven_v3"}, {"language": "en"}]},
                    {"voice_id": "v2", "name": "Olena", "labels": {"accent": "ukrainian"}},
                    {"name": "no id"}
                ], "has_more": false}))
                .into_response()
            }),
        )
        .route(
            "/v1/speech-to-text",
            axum::routing::post(move |h: HeaderMap, RawQuery(q): RawQuery, body: Bytes| async move {
                s2.lock().push((format!("/v1/speech-to-text?{}", q.unwrap_or_default()), String::from_utf8_lossy(&body).into_owned()));
                if !authorized(&h) {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                axum::Json(json!({
                    "language_code": "en", "language_probability": 0.98, "text": " Turn on the kitchen ",
                    "words": [
                        {"text": "Turn", "type": "word", "logprob": -0.1},
                        {"text": " ", "type": "spacing", "logprob": -9.0},
                        {"text": "on", "type": "word", "logprob": 0.0}
                    ]
                }))
                .into_response()
            }),
        )
        .route(
            "/v1/text-to-speech/{voice}",
            axum::routing::post(move |h: HeaderMap, Path(voice): Path<String>, RawQuery(q): RawQuery, body: Bytes| async move {
                s3.lock().push((format!("/v1/text-to-speech/{voice}?{}", q.unwrap_or_default()), String::from_utf8_lossy(&body).into_owned()));
                if !authorized(&h) {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                wav_encode(AudioFmt { rate: 22050, width: 2, channels: 1 }, &[0u8; 4410]).into_response()
            }),
        );
    (crate::testkit::serve_url(app).await, seen)
}

fn provider_of(h: &Arc<Hub>, entry: &str, kind: ProviderKind) -> Provider {
    Voice::get(h).providers().into_iter().find(|p| p.entry_id == entry && p.kind == kind).expect("provider registered")
}

fn last(seen: &Seen) -> (String, String) {
    seen.lock().last().cloned().expect("a request")
}

/// One second of 16 kHz mono s16le.
static SECOND: [u8; 32_000] = [0u8; 32_000];

#[tokio::test]
async fn recognises_and_speaks_through_the_api() {
    let (base, seen) = service().await;
    let (h, _d) = hub();
    let err = setup(&h, &ElevenLabs, "elevenlabs", "bad", json!({"api_key": "nope", "x_base_url": base})).await.err().unwrap();
    assert!(err.to_string().contains("refused the API key"), "{err:#}");
    assert!(Voice::get(&h).providers().iter().all(|p| p.entry_id != "bad"));

    let _c = setup(&h, &ElevenLabs, "elevenlabs", "e1", json!({"api_key": "key", "x_base_url": base, "zero_retention": true})).await.unwrap();
    let voice = Voice::get(&h);
    let stt = provider_of(&h, "e1", ProviderKind::Stt);
    let tts = provider_of(&h, "e1", ProviderKind::Tts);
    assert_eq!((stt.entity_id.as_str(), tts.entity_id.as_str()), ("stt.elevenlabs_speech_to_text", "tts.elevenlabs_text_to_speech"), "ids in docs/voice.md");
    assert!(stt.available && !stt.closed_vocabulary && stt.languages.is_empty(), "{stt:?}");
    assert_eq!(tts.voices.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["Rachel", "Olena"]);
    assert_eq!(tts.voices[0].languages, ["en"]);
    assert!(tts.voices[1].languages.iter().any(|l| l == "uk") && tts.supports("he"));
    assert_eq!(h.states.get(&stt.entity_id).unwrap().attributes["sent_to"], json!("ElevenLabs"));

    // Recognition: raw PCM in one multipart request, the language without its region.
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut s = voice.stt(&stt.entity_id).unwrap().start(&SttOptions { language: "en-GB".into() }, tx).await.unwrap();
    s.push(&SECOND).await.unwrap();
    let r = s.finish().await.unwrap();
    assert_eq!(r.text, "Turn on the kitchen");
    assert_eq!(r.engine, stt.entity_id);
    let c = r.confidence.unwrap();
    assert!((c - ((-0.1f64).exp() + 1.0) as f32 / 2.0).abs() < 1e-4, "spacing does not count: {c}");
    let (path, body) = last(&seen);
    assert_eq!(path, "/v1/speech-to-text?enable_logging=false");
    for part in [
        "name=\"model_id\"\r\n\r\nscribe_v2\r\n",
        "name=\"file_format\"\r\n\r\npcm_s16le_16\r\n",
        "name=\"language_code\"\r\n\r\nen\r\n",
        "filename=\"speech.pcm\"",
    ] {
        assert!(body.contains(part), "{part:?} in {body:.300}");
    }
    assert!(body.len() >= SECOND.len());

    // Too short to send: no request, no text.
    let n = seen.lock().len();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut s = voice.stt(&stt.entity_id).unwrap().start(&SttOptions::default(), tx).await.unwrap();
    s.push(&SECOND[..1000]).await.unwrap();
    assert!(s.finish().await.unwrap().is_no_match());
    assert_eq!(seen.lock().len(), n);

    // Speech: the voice by name, the chosen model; Hebrew goes to the model that speaks it.
    let p = voice.tts(&tts.entity_id).unwrap();
    let a = p.synthesize("Hello", &VoiceSel { name: Some("Olena".into()), ..Default::default() }).await.unwrap();
    assert_eq!((a.fmt.rate, a.pcm.len()), (22050, 4410));
    let (path, body) = last(&seen);
    assert_eq!(path, "/v1/text-to-speech/v2?output_format=wav_22050&enable_logging=false");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), json!({"text": "Hello", "model_id": "eleven_flash_v2_5"}));
    p.synthesize("שלום", &VoiceSel::default()).await.unwrap();
    let (path, body) = last(&seen);
    assert!(path.starts_with("/v1/text-to-speech/v1?"), "no voice chosen: the first one ({path})");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["model_id"], json!("eleven_v3"));

    // The month so far: 1 s heard, 9 characters spoken.
    let st = h.states.get("sensor.elevenlabs_this_month").expect("cost sensor");
    assert_eq!(st.attributes["characters"], json!(9));
    assert_eq!(st.attributes["unit_of_measurement"], json!("USD"));
    let m: Month = h.storage.get("elevenlabs/usage/e1").unwrap().unwrap();
    let want = 0.2 / 3600.0 + 5.0 * 0.04 / 1000.0 + 4.0 * 0.08 / 1000.0;
    assert!((m.cost - want).abs() < 1e-9 && (m.seconds - 1.0).abs() < 1e-9, "{m:?}");
}

#[tokio::test]
async fn stops_at_the_monthly_limit() {
    let (base, seen) = service().await;
    let (h, _d) = hub();
    let _c = setup(&h, &ElevenLabs, "elevenlabs", "e2", json!({"api_key": "key", "x_base_url": base, "monthly_limit": 0.0001})).await.unwrap();
    let p = Voice::get(&h).tts(&provider_of(&h, "e2", ProviderKind::Tts).entity_id).unwrap();
    p.synthesize("Hello there", &VoiceSel::default()).await.unwrap();
    let n = seen.lock().len();
    let err = p.synthesize("Hello again", &VoiceSel::default()).await.unwrap_err();
    assert!(err.to_string().contains("monthly limit"), "{err:#}");
    // Recognition past the limit: an empty transcript (the next provider of the pipeline runs), nothing sent.
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut s = Voice::get(&h).stt(&provider_of(&h, "e2", ProviderKind::Stt).entity_id).unwrap().start(&SttOptions::default(), tx).await.unwrap();
    s.push(&SECOND).await.unwrap();
    assert!(s.finish().await.unwrap().is_no_match());
    assert_eq!(seen.lock().len(), n, "nothing is sent past the limit");
    assert!(!seen.lock().iter().any(|(p, _)| p.contains("enable_logging")), "logging stays on unless asked");
}

#[tokio::test]
async fn needs_one_of_the_two() {
    let (h, _d) = hub();
    let err = setup(&h, &ElevenLabs, "elevenlabs", "e3", json!({"api_key": "key", "speech_to_text": false, "text_to_speech": false})).await.err().unwrap();
    assert!(err.to_string().contains("turn on"), "{err:#}");
    let (base, _seen) = service().await;
    let _c = setup(&h, &ElevenLabs, "elevenlabs", "e4", json!({"api_key": "key", "x_base_url": base, "speech_to_text": false})).await.unwrap();
    let kinds: Vec<ProviderKind> = Voice::get(&h).providers().into_iter().filter(|p| p.entry_id == "e4").map(|p| p.kind).collect();
    assert_eq!(kinds, [ProviderKind::Tts]);
}

#[test]
fn parsing() {
    let v = parse_voices(
        &json!({"voices": [{"voice_id": "a", "name": ""}, {"voice_id": "b", "name": "Bo", "verified_languages": [{"language": "pl"}, {"language": "pl"}]}]}),
    );
    assert_eq!(
        v,
        [VoiceRef { id: "a".into(), name: "a".into(), verified: vec![] }, VoiceRef { id: "b".into(), name: "Bo".into(), verified: vec!["pl".into()] }]
    );
    let r = parse_transcript(&json!({"text": "", "words": []}));
    assert!(r.is_no_match() && r.confidence.is_none());
    assert_eq!(base_lang("zh-TW"), "zh");
    let b = multipart("B", &[("k", "v")], b"\x01\x02");
    assert_eq!(
        b,
        b"--B\r\nContent-Disposition: form-data; name=\"k\"\r\n\r\nv\r\n--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.pcm\"\r\nContent-Type: application/octet-stream\r\n\r\n\x01\x02\r\n--B--\r\n"
    );
    assert_eq!(api_base("eu"), "https://api.eu.residency.elevenlabs.io");
    assert_eq!(api_base(""), "https://api.elevenlabs.io");
}
