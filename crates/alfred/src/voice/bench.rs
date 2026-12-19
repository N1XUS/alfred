//! Voice benchmark: run a WAV corpus through every STT provider of a pipeline
//! and report latency p50/p95, word error rate against the labels, intent
//! match rate and CPU time; plus a corpus generator that synthesizes command
//! phrases from the user's own entities with the pipeline's TTS.
//!
//! Latency is measured from sending a clip to receiving its transcript (the
//! whole clip is sent at once), so it is the recogniser's processing time.

use super::audio;
use super::stt::{self, SttOptions, SttResult};
use super::wyoming::AudioFmt;
use super::{Pipeline, Voice};
use anyhow::{bail, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

pub const MAX_CLIPS: usize = 100;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipIn {
    pub name: String,
    pub text: String,
    pub wav_b64: String,
}

#[derive(Debug, Clone)]
pub struct Clip {
    pub name: String,
    pub text: String,
    /// 16 kHz mono s16le.
    pub pcm: Vec<u8>,
}

impl Clip {
    pub fn from_wav(name: &str, text: &str, wav: &[u8]) -> Result<Clip> {
        let (fmt, pcm) = audio::wav_decode(wav)?;
        let s = audio::to_mono_s16(fmt, &pcm, 16000)?;
        if s.len() > 30 * 16000 {
            bail!("{name}: clips must be shorter than 30 s");
        }
        Ok(Clip { name: name.into(), text: text.trim().into(), pcm: audio::s16_bytes(&s) })
    }
    pub fn to_in(&self) -> ClipIn {
        ClipIn {
            name: self.name.clone(),
            text: self.text.clone(),
            wav_b64: base64::engine::general_purpose::STANDARD.encode(audio::wav_encode(AudioFmt::STT, &self.pcm)),
        }
    }
}

pub fn decode_clips(v: &[ClipIn]) -> Result<Vec<Clip>> {
    if v.len() > MAX_CLIPS {
        bail!("at most {MAX_CLIPS} clips");
    }
    v.iter()
        .map(|c| {
            let wav = base64::engine::general_purpose::STANDARD.decode(c.wav_b64.trim()).map_err(|e| anyhow::anyhow!("{}: bad base64: {e}", c.name))?;
            Clip::from_wav(&c.name, &c.text, &wav)
        })
        .collect()
}

/// Synthesize `count` command clips from the user's entities via the pipeline TTS.
pub async fn corpus(voice: &Arc<Voice>, p: &Pipeline, count: usize) -> Result<Vec<Clip>> {
    let hub = voice.hub()?;
    let engine = voice.tts_engine(p).ok_or_else(|| anyhow::anyhow!("the corpus generator needs a TTS provider (e.g. wyoming-piper)"))?;
    let tts = voice.tts(&engine)?;
    let sel = voice.tts_voice(p, &engine);
    let phrases = super::grammar::examples(&hub, &p.language, count.clamp(1, MAX_CLIPS));
    if phrases.is_empty() {
        bail!("no entities to build command phrases from");
    }
    let mut out = vec![];
    for (i, text) in phrases.iter().enumerate() {
        let a = tts.synthesize(text, &sel).await?;
        let s = audio::to_mono_s16(a.fmt, &a.pcm, 16000)?;
        // 0.3 s of silence around the phrase, like a real utterance.
        let pad = vec![0i16; 4800];
        let mut all = pad.clone();
        all.extend(s);
        all.extend(pad);
        out.push(Clip { name: format!("clip_{:03}", i + 1), text: text.clone(), pcm: audio::s16_bytes(&all) });
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct ClipResult {
    pub name: String,
    pub label: String,
    pub transcript: String,
    pub latency_ms: f64,
    pub wer: f64,
    pub intent_match: bool,
    pub confidence: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderReport {
    pub engine: String,
    pub closed_vocabulary: bool,
    pub latency_ms_p50: f64,
    pub latency_ms_p95: f64,
    pub wer: f64,
    /// Share of command clips (label parses as an intent) whose transcript parses to the same intent.
    pub intent_match_rate: f64,
    /// Share of non-command clips (label parses to no intent) whose transcript parses as a command.
    pub false_command_rate: Option<f64>,
    pub no_match_rate: f64,
    pub cpu_ms_hub: f64,
    pub cpu_ms_service: Option<f64>,
    pub results: Vec<ClipResult>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChainReport {
    pub engines: Vec<String>,
    pub latency_ms_p50: f64,
    pub latency_ms_p95: f64,
    pub wer: f64,
    pub intent_match_rate: f64,
    pub false_command_rate: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub pipeline: String,
    pub clips: usize,
    pub generated: bool,
    pub host: super::recommend::Hardware,
    pub providers: Vec<ProviderReport>,
    pub chain: Option<ChainReport>,
    pub note: String,
}

pub fn percentile(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = ((p / 100.0) * (s.len() - 1) as f64).round() as usize;
    s[idx.min(s.len() - 1)]
}

fn is_command(text: &str) -> bool {
    crate::intents::classify(text).is_some()
}

/// (intent match rate over command clips, false-command rate over non-command clips).
fn intent_rates<'a>(pairs: impl Iterator<Item = (&'a str, &'a str)>) -> (f64, Option<f64>) {
    let (mut cmd, mut hit, mut other, mut false_cmd) = (0usize, 0usize, 0usize, 0usize);
    for (label, text) in pairs {
        if is_command(label) {
            cmd += 1;
            hit += usize::from(intent_match(label, text));
        } else {
            other += 1;
            false_cmd += usize::from(is_command(text));
        }
    }
    (if cmd == 0 { 0.0 } else { hit as f64 / cmd as f64 }, (other > 0).then(|| false_cmd as f64 / other as f64))
}

pub fn intent_match(label: &str, transcript: &str) -> bool {
    let norm = |x: Option<(String, String)>| x.map(|(i, s)| (i, s.split_whitespace().filter(|w| *w != "the").collect::<Vec<_>>().join(" ")));
    let l = norm(crate::intents::classify(label));
    l.is_some() && l == norm(crate::intents::classify(transcript))
}

/// CPU time (ms) used by this process so far.
pub fn self_cpu_ms() -> f64 {
    #[cfg(unix)]
    unsafe {
        let mut u: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut u) == 0 {
            let t = |tv: libc::timeval| tv.tv_sec as f64 * 1000.0 + tv.tv_usec as f64 / 1000.0;
            return t(u.ru_utime) + t(u.ru_stime);
        }
    }
    0.0
}

/// CPU time (ms) of another local process (the STT service), if readable.
pub fn pid_cpu_ms(pid: u32) -> Option<f64> {
    if let Ok(s) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        // Fields after the ")" of the command name: utime is 14th, stime 15th overall.
        let rest = s.rsplit_once(')')?.1;
        let f: Vec<&str> = rest.split_whitespace().collect();
        let (ut, st): (f64, f64) = (f.get(11)?.parse().ok()?, f.get(12)?.parse().ok()?);
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
        return Some((ut + st) * 1000.0 / if hz > 0.0 { hz } else { 100.0 });
    }
    let o = std::process::Command::new("ps").args(["-o", "time=", "-p", &pid.to_string()]).output().ok()?;
    let t = String::from_utf8_lossy(&o.stdout).trim().to_owned();
    // [[dd-]hh:]mm:ss[.cc]
    let mut secs = 0.0;
    for part in t.split(['-', ':']) {
        secs = secs * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(secs * 1000.0)
}

/// Run the corpus through each provider of the pipeline's chain.
pub async fn run(voice: &Arc<Voice>, p: &Pipeline, clips: &[Clip], generated: bool, service_pids: &HashMap<String, u32>) -> Result<Report> {
    let chain = voice.stt_chain(p);
    if chain.is_empty() {
        bail!("the pipeline has no speech-to-text provider");
    }
    if clips.is_empty() {
        bail!("no clips");
    }
    let opts = SttOptions { language: p.language.clone() };
    let mut reports = vec![];
    let mut per: Vec<Vec<(SttResult, f64)>> = vec![];
    for engine in &chain {
        let prov = voice.stt(engine)?;
        let pid = service_pids.get(engine).copied();
        let (cpu0, svc0) = (self_cpu_ms(), pid.and_then(pid_cpu_ms));
        let mut results = vec![];
        let mut raw = vec![];
        for c in clips {
            let t = Instant::now();
            let r = stt::transcribe_all(prov.as_ref(), &opts, &c.pcm).await;
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let (res, err) = match r {
                Ok(r) => (r, None),
                Err(e) => (SttResult { engine: engine.clone(), ..Default::default() }, Some(format!("{e:#}"))),
            };
            results.push(ClipResult {
                name: c.name.clone(),
                label: c.text.clone(),
                transcript: res.text.clone(),
                latency_ms: (ms * 10.0).round() / 10.0,
                wer: audio::wer(&c.text, &res.text),
                intent_match: intent_match(&c.text, &res.text),
                confidence: res.confidence,
                error: err,
            });
            raw.push((res, ms));
        }
        let lat: Vec<f64> = results.iter().map(|r| r.latency_ms).collect();
        let n = results.len() as f64;
        let (intent_match_rate, false_command_rate) = intent_rates(results.iter().map(|r| (r.label.as_str(), r.transcript.as_str())));
        reports.push(ProviderReport {
            engine: engine.clone(),
            closed_vocabulary: prov.closed_vocabulary(),
            latency_ms_p50: percentile(&lat, 50.0),
            latency_ms_p95: percentile(&lat, 95.0),
            wer: results.iter().map(|r| r.wer).sum::<f64>() / n,
            intent_match_rate,
            false_command_rate,
            no_match_rate: results.iter().filter(|r| r.transcript.trim().is_empty()).count() as f64 / n,
            cpu_ms_hub: ((self_cpu_ms() - cpu0) * 10.0).round() / 10.0,
            cpu_ms_service: match (svc0, pid.and_then(pid_cpu_ms)) {
                (Some(a), Some(b)) => Some(((b - a) * 10.0).round() / 10.0),
                _ => None,
            },
            results,
        });
        per.push(raw);
    }
    // The configured fallback chain: next provider on no-match / low confidence.
    let chain_report = (chain.len() > 1).then(|| {
        let mut lat = vec![];
        let mut wer = 0.0;
        let mut texts = vec![];
        for (i, c) in clips.iter().enumerate() {
            let mut total = 0.0;
            let mut text = String::new();
            for r in &per {
                let (res, ms) = &r[i];
                total += ms;
                let weak = res.is_no_match() || (p.stt_min_confidence > 0.0 && res.confidence.is_some_and(|x| x < p.stt_min_confidence));
                if !res.text.is_empty() {
                    text = res.text.clone();
                }
                if !weak {
                    break;
                }
            }
            lat.push(total);
            wer += audio::wer(&c.text, &text);
            texts.push(text);
        }
        let (intent_match_rate, false_command_rate) = intent_rates(clips.iter().zip(&texts).map(|(c, t)| (c.text.as_str(), t.as_str())));
        let n = clips.len() as f64;
        ChainReport {
            engines: chain.clone(),
            latency_ms_p50: percentile(&lat, 50.0),
            latency_ms_p95: percentile(&lat, 95.0),
            wer: wer / n,
            intent_match_rate,
            false_command_rate,
        }
    });
    let hw = super::recommend::detect();
    Ok(Report {
        pipeline: p.id.clone(),
        clips: clips.len(),
        generated,
        note: format!("Measured from this hub ({} {}, {} cores, {} MB RAM): network + recogniser time per clip. Service CPU is only known for local services given a PID.", hw.arch, hw.cpu_model, hw.cores, hw.ram_mb),
        host: hw,
        providers: reports,
        chain: chain_report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats() {
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0, 100.0], 50.0), 3.0);
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0, 100.0], 95.0), 100.0);
        assert!(intent_match("turn on the kitchen light", "turn on kitchen light"));
        assert!(!intent_match("turn on the kitchen light", "turn off the kitchen light"));
        assert!(!intent_match("hello", "hello"));
        // Out-of-grammar clips don't dilute the intent rate; a command heard in them counts as a false command.
        let (rate, false_cmd) = intent_rates(
            [("turn on the kitchen light", "turn on kitchen light"), ("how far is the moon", "turn on the moon"), ("play some jazz", "")].into_iter(),
        );
        assert_eq!(rate, 1.0);
        assert_eq!(false_cmd, Some(0.5));
        assert_eq!(intent_rates([("turn on the fan", "turn off the fan")].into_iter()), (0.0, None));
        assert!(self_cpu_ms() > 0.0);
        assert!(pid_cpu_ms(std::process::id()).is_some());
    }
}
