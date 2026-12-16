//! `alfred voice bench` / `alfred voice corpus`: talk to a running hub's API so
//! the same corpus can be benchmarked on any hub (e.g. a Mac and a Pi 2).
//!
//! Corpus layout: `<dir>/<name>.wav` + `<dir>/<name>.txt` (the spoken text).

use super::bench::ClipIn;
use anyhow::{bail, Context as _, Result};
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().timeout(std::time::Duration::from_secs(1800)).build()?)
}

async fn post(url: &str, token: &str, path: &str, body: Value) -> Result<Value> {
    let r = client()?
        .post(format!("{}/api/{path}", url.trim_end_matches('/')))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .with_context(|| format!("contacting {url}"))?;
    let status = r.status();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        bail!("{status}: {}", v.get("message").and_then(Value::as_str).unwrap_or("request failed"));
    }
    Ok(v)
}

/// Read `*.wav` + matching `*.txt` from a directory.
pub fn read_corpus(dir: &Path) -> Result<Vec<ClipIn>> {
    let mut out = vec![];
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "wav"))
        .collect();
    entries.sort();
    for p in entries {
        let txt = p.with_extension("txt");
        let text = std::fs::read_to_string(&txt).with_context(|| format!("missing label {}", txt.display()))?;
        let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        out.push(ClipIn { name, text: text.trim().to_owned(), wav_b64: base64::engine::general_purpose::STANDARD.encode(std::fs::read(&p)?) });
    }
    if out.is_empty() {
        bail!("no .wav files in {}", dir.display());
    }
    Ok(out)
}

pub async fn corpus(url: &str, token: &str, pipeline: Option<String>, count: usize, out: &Path) -> Result<()> {
    let v = post(url, token, "voice/corpus", json!({ "pipeline": pipeline, "count": count })).await?;
    std::fs::create_dir_all(out)?;
    let clips: Vec<ClipIn> = serde_json::from_value(v["clips"].clone())?;
    for c in &clips {
        std::fs::write(out.join(format!("{}.wav", c.name)), base64::engine::general_purpose::STANDARD.decode(&c.wav_b64)?)?;
        std::fs::write(out.join(format!("{}.txt", c.name)), format!("{}\n", c.text))?;
    }
    println!("wrote {} clips to {}", clips.len(), out.display());
    Ok(())
}

pub async fn bench(url: &str, token: &str, pipeline: Option<String>, corpus: Option<&Path>, generate: usize, pids: &[String], json_out: bool) -> Result<()> {
    let clips = match corpus {
        Some(d) => read_corpus(d)?,
        None => vec![],
    };
    let service_pids: HashMap<String, u32> = pids.iter().filter_map(|s| s.split_once('=')).filter_map(|(e, p)| Some((e.to_owned(), p.parse().ok()?))).collect();
    let r = post(url, token, "voice/bench", json!({ "pipeline": pipeline, "clips": clips, "generate": generate, "service_pids": service_pids })).await?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&r)?);
        return Ok(());
    }
    println!("pipeline {}  clips {}  ({})", r["pipeline"].as_str().unwrap_or(""), r["clips"], r["note"].as_str().unwrap_or(""));
    println!(
        "{:<28} {:>8} {:>8} {:>7} {:>8} {:>8} {:>8} {:>9} {:>9}",
        "engine", "p50 ms", "p95 ms", "WER %", "intent%", "falsecmd", "nomatch%", "hub CPU", "svc CPU"
    );
    let pct = |v: &Value| v.as_f64().unwrap_or(0.0) * 100.0;
    let opt_pct = |v: &Value| v.as_f64().map(|x| format!("{:.1}", x * 100.0)).unwrap_or_else(|| "-".into());
    for p in r["providers"].as_array().into_iter().flatten() {
        println!(
            "{:<28} {:>8.0} {:>8.0} {:>7.1} {:>8.1} {:>8} {:>8.1} {:>7.0}ms {:>9}",
            p["engine"].as_str().unwrap_or(""),
            p["latency_ms_p50"].as_f64().unwrap_or(0.0),
            p["latency_ms_p95"].as_f64().unwrap_or(0.0),
            pct(&p["wer"]),
            pct(&p["intent_match_rate"]),
            opt_pct(&p["false_command_rate"]),
            pct(&p["no_match_rate"]),
            p["cpu_ms_hub"].as_f64().unwrap_or(0.0),
            p["cpu_ms_service"].as_f64().map(|c| format!("{c:.0}ms")).unwrap_or_else(|| "-".into())
        );
    }
    if let Some(c) = r["chain"].as_object() {
        let engines: Vec<&str> = c["engines"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        println!(
            "chain {}: p50 {:.0} ms, p95 {:.0} ms, WER {:.1} %, intent {:.1} %, false commands {}",
            engines.join(" → "),
            c["latency_ms_p50"].as_f64().unwrap_or(0.0),
            c["latency_ms_p95"].as_f64().unwrap_or(0.0),
            pct(&c["wer"]),
            pct(&c["intent_match_rate"]),
            c["false_command_rate"].as_f64().map(|x| format!("{:.1} %", x * 100.0)).unwrap_or_else(|| "n/a".into())
        );
    }
    Ok(())
}
