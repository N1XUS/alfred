//! Small audio helpers: WAV encode/decode, mono s16 resampling and a simple
//! energy-based voice activity detector (no ML; cheap enough for a Pi 2).

use super::wyoming::AudioFmt;
use anyhow::{bail, Result};

/// Wrap PCM in a RIFF/WAVE header.
pub fn wav_encode(fmt: AudioFmt, pcm: &[u8]) -> Vec<u8> {
    let block = u32::from(fmt.channels) * u32::from(fmt.width);
    let mut v = Vec::with_capacity(44 + pcm.len());
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&fmt.channels.to_le_bytes());
    v.extend_from_slice(&fmt.rate.to_le_bytes());
    v.extend_from_slice(&(fmt.rate * block).to_le_bytes());
    v.extend_from_slice(&(block as u16).to_le_bytes());
    v.extend_from_slice(&(fmt.width * 8).to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    v.extend_from_slice(pcm);
    v
}

/// Parse a PCM WAV file → (format, PCM bytes).
pub fn wav_decode(b: &[u8]) -> Result<(AudioFmt, Vec<u8>)> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        bail!("not a WAV file");
    }
    let mut i = 12;
    let mut fmt: Option<AudioFmt> = None;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32::from_le_bytes([b[i + 4], b[i + 5], b[i + 6], b[i + 7]]) as usize;
        let body = i + 8;
        let end = body.saturating_add(len).min(b.len());
        if id == b"fmt " && end - body >= 16 {
            let f = &b[body..end];
            if u16::from_le_bytes([f[0], f[1]]) != 1 {
                bail!("only PCM WAV is supported");
            }
            fmt = Some(AudioFmt {
                channels: u16::from_le_bytes([f[2], f[3]]),
                rate: u32::from_le_bytes([f[4], f[5], f[6], f[7]]),
                width: u16::from_le_bytes([f[14], f[15]]) / 8,
            });
        } else if id == b"data" {
            let Some(f) = fmt else { bail!("WAV data before fmt") };
            return Ok((f, b[body..end].to_vec()));
        }
        i = body + len + (len & 1);
    }
    bail!("WAV without data chunk")
}

pub fn s16_samples(pcm: &[u8]) -> Vec<i16> {
    pcm.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()
}

pub fn s16_bytes(s: &[i16]) -> Vec<u8> {
    s.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// Convert any 16-bit PCM to mono 16-bit at `rate` (channel average + linear interpolation).
pub fn to_mono_s16(fmt: AudioFmt, pcm: &[u8], rate: u32) -> Result<Vec<i16>> {
    if fmt.width != 2 {
        bail!("only 16-bit audio is supported (got {} bytes/sample)", fmt.width);
    }
    let ch = usize::from(fmt.channels.max(1));
    let s = s16_samples(pcm);
    let mono: Vec<i16> = if ch == 1 { s } else { s.chunks_exact(ch).map(|f| (f.iter().map(|&x| i32::from(x)).sum::<i32>() / ch as i32) as i16).collect() };
    Ok(resample(&mono, fmt.rate, rate))
}

pub fn resample(input: &[i16], from: u32, to: u32) -> Vec<i16> {
    if from == to || input.is_empty() || from == 0 || to == 0 {
        return input.to_vec();
    }
    let n = (input.len() as u64 * u64::from(to) / u64::from(from)) as usize;
    let step = f64::from(from) / f64::from(to);
    (0..n)
        .map(|i| {
            let pos = i as f64 * step;
            let j = pos as usize;
            let frac = pos - j as f64;
            let a = f64::from(input[j.min(input.len() - 1)]);
            let b = f64::from(input[(j + 1).min(input.len() - 1)]);
            (a + (b - a) * frac).round() as i16
        })
        .collect()
}

/// Automatic gain for a far or quiet microphone (what an ESPHome board asks for as `auto_gain`):
/// brings speech peaks towards half of full scale, never by more than `max`.
pub struct AutoGain {
    max: f32,
    peak: f32,
    gain: f32,
}

/// More only makes the room's noise louder.
const MAX_GAIN_DB: f32 = 20.0;

impl AutoGain {
    /// `None` when nothing is asked for.
    pub fn new(max_db: f32) -> Option<Self> {
        (max_db > 0.0).then(|| Self { max: 10f32.powf(max_db.min(MAX_GAIN_DB) / 20.0), peak: 0.0, gain: 1.0 })
    }

    /// The next piece of 16 kHz s16le audio, louder.
    pub fn apply(&mut self, pcm: &[u8]) -> Vec<u8> {
        let mut s = s16_samples(pcm);
        if s.is_empty() {
            return pcm.to_vec();
        }
        let peak = s.iter().map(|x| f32::from(x.unsigned_abs())).fold(0.0, f32::max);
        // Falls to a third in about a second, so pauses between words are not pumped up.
        self.peak = peak.max(self.peak * (-(s.len() as f32) / 16000.0).exp());
        let want = (16384.0 / self.peak.max(1.0)).clamp(1.0, self.max);
        // Down at once (no clipping), up gradually within the piece (no clicks).
        let from = self.gain.min(want);
        let n = s.len() as f32;
        for (i, x) in s.iter_mut().enumerate() {
            let g = from + (want - from) * (i as f32 / n);
            *x = (f32::from(*x) * g).round().clamp(-32768.0, 32767.0) as i16;
        }
        self.gain = want;
        s16_bytes(&s)
    }
}

/// Energy VAD over 16 kHz mono s16: speech starts after 0.12 s above an
/// adaptive threshold, ends after `silence` of quiet once speech was seen.
pub struct EnergyVad {
    rate: u32,
    frame: usize,
    buf: Vec<i16>,
    noise: f64,
    frames_seen: usize,
    loud_run: usize,
    quiet_run: usize,
    pub in_speech: bool,
    pub speech_seen: bool,
    silence_frames: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadEvent {
    SpeechStart,
    SpeechEnd,
}

/// RMS below this is always silence (≈ -50 dBFS).
const ABS_FLOOR: f64 = 100.0;

impl EnergyVad {
    pub fn new(rate: u32, silence_secs: f64) -> Self {
        let frame = (rate / 100 * 3) as usize; // 30 ms
        Self {
            rate,
            frame,
            buf: vec![],
            noise: ABS_FLOOR,
            frames_seen: 0,
            loud_run: 0,
            quiet_run: 0,
            in_speech: false,
            speech_seen: false,
            silence_frames: ((silence_secs * 1000.0) / 30.0).ceil() as usize,
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Feed s16le bytes; returns events in order.
    pub fn push(&mut self, pcm: &[u8]) -> Vec<VadEvent> {
        self.buf.extend(s16_samples(pcm));
        let mut out = vec![];
        while self.buf.len() >= self.frame {
            let f: Vec<i16> = self.buf.drain(..self.frame).collect();
            let rms = (f.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>() / f.len() as f64).sqrt();
            self.frames_seen += 1;
            let threshold = (self.noise * 3.0).max(ABS_FLOOR * 3.0);
            let loud = rms > threshold;
            if !self.in_speech {
                // Track the noise floor while nobody speaks.
                if !loud || self.frames_seen < 5 {
                    self.noise = if self.frames_seen < 5 { self.noise.max(rms) * 0.5 + rms * 0.5 } else { self.noise * 0.95 + rms * 0.05 };
                    self.noise = self.noise.max(ABS_FLOOR / 2.0);
                }
                self.loud_run = if loud && self.frames_seen >= 3 { self.loud_run + 1 } else { 0 };
                if self.loud_run >= 4 {
                    self.in_speech = true;
                    self.speech_seen = true;
                    self.quiet_run = 0;
                    out.push(VadEvent::SpeechStart);
                }
            } else {
                // Hysteresis: speech continues above half the start threshold.
                self.quiet_run = if rms > threshold * 0.5 { 0 } else { self.quiet_run + 1 };
                if self.quiet_run >= self.silence_frames {
                    self.in_speech = false;
                    out.push(VadEvent::SpeechEnd);
                }
            }
        }
        out
    }
}

/// Word error rate (Levenshtein over words) of `hyp` against `reference`, after normalisation.
pub fn wer(reference: &str, hyp: &str) -> f64 {
    let r: Vec<String> = crate::intents::normalize(reference).split_whitespace().map(str::to_owned).collect();
    let h: Vec<String> = crate::intents::normalize(hyp).split_whitespace().map(str::to_owned).collect();
    if r.is_empty() {
        return if h.is_empty() { 0.0 } else { 1.0 };
    }
    let mut prev: Vec<usize> = (0..=h.len()).collect();
    for i in 1..=r.len() {
        let mut cur = vec![i; h.len() + 1];
        for j in 1..=h.len() {
            let sub = prev[j - 1] + usize::from(r[i - 1] != h[j - 1]);
            cur[j] = sub.min(prev[j] + 1).min(cur[j - 1] + 1);
        }
        prev = cur;
    }
    prev[h.len()] as f64 / r.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(secs: f64, amp: f64) -> Vec<u8> {
        let n = (16000.0 * secs) as usize;
        s16_bytes(&(0..n).map(|i| (amp * (i as f64 * 0.2).sin()) as i16).collect::<Vec<_>>())
    }

    #[test]
    fn quiet_speech_is_raised_and_loud_speech_is_left_alone() {
        let peak = |b: &[u8]| s16_samples(b).iter().map(|x| x.unsigned_abs()).max().unwrap();
        let run = |amp: f64, db: f32| {
            let mut g = AutoGain::new(db).unwrap();
            let out: Vec<u8> = tone(1.0, amp).chunks(1024).flat_map(|c| g.apply(c)).collect();
            (out.len(), peak(&out))
        };
        assert_eq!(run(6000.0, 31.0).0, tone(1.0, 6000.0).len());
        assert!((15000..=17000).contains(&run(6000.0, 31.0).1), "raised to half of full scale");
        assert!(run(100.0, 31.0).1 <= 1001, "never by more than 20 dB");
        assert!(run(30000.0, 31.0).1 <= 30001);
        assert!(run(1000.0, 6.0).1 <= 2000, "nor by more than was asked for");
        // A shout after quiet words does not overflow.
        let mut g = AutoGain::new(31.0).unwrap();
        g.apply(&tone(0.5, 500.0));
        assert!(peak(&g.apply(&tone(0.1, 32000.0))) <= 32000);
        assert!(AutoGain::new(0.0).is_none());
    }

    #[test]
    fn wav_roundtrip_and_resample() {
        let fmt = AudioFmt { rate: 22050, width: 2, channels: 1 };
        let pcm = s16_bytes(&[0, 1000, -1000, 32000]);
        let (f, p) = wav_decode(&wav_encode(fmt, &pcm)).unwrap();
        assert_eq!((f, p.clone()), (fmt, pcm));
        let r = to_mono_s16(f, &p, 11025).unwrap();
        assert_eq!(r.len(), 2);
        let st = to_mono_s16(AudioFmt { rate: 16000, width: 2, channels: 2 }, &s16_bytes(&[100, 300]), 16000).unwrap();
        assert_eq!(st, vec![200]);
        assert!(wav_decode(b"nope").is_err());
    }

    #[test]
    fn vad_detects_speech_then_silence() {
        let mut v = EnergyVad::new(16000, 0.8);
        let mut ev = v.push(&tone(0.5, 20.0));
        assert!(ev.is_empty(), "{ev:?}");
        ev = v.push(&tone(1.0, 8000.0));
        assert_eq!(ev, vec![VadEvent::SpeechStart]);
        ev = v.push(&tone(0.5, 20.0));
        assert!(ev.is_empty(), "end too early: {ev:?}");
        ev = v.push(&tone(0.5, 20.0));
        assert_eq!(ev, vec![VadEvent::SpeechEnd]);
    }

    #[test]
    fn word_error_rate() {
        assert_eq!(wer("turn on the kitchen light", "turn on the kitchen light"), 0.0);
        assert!((wer("turn on the kitchen light", "turn of the kitchen light") - 0.2).abs() < 1e-9);
        assert_eq!(wer("a b", ""), 1.0);
        assert_eq!(wer("Turn ON, the light!", "turn on the light"), 0.0);
    }
}
