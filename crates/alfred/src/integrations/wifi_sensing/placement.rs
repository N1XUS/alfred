//! Device auto-placement from RSSI fingerprints (pure; no hub access).
//!
//! Inputs: what several receivers (ESPHome BLE proxies, CSI nodes, APs) hear
//! of one device, where the receivers are, and fingerprints of devices whose
//! room is already known. Output: a room guess with confidence and a plain
//! explanation. Nothing here moves a device: the AI proposes, the user confirms.
//!
//! Wi-Fi RTT / FTM hook: an observation may carry `distance_m` (802.11mc
//! fine timing measurement, ~1–2 m). When present it replaces the RSSI-based
//! weight in the position estimate. Nothing produces it yet (see docs/wifi-sensing.md).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// What one receiver hears of a device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Obs {
    pub receiver: String,
    /// dBm (−30 very close … −100 barely heard).
    pub rssi: f64,
    /// Measured distance (Wi-Fi RTT/FTM), metres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance_m: Option<f64>,
}

/// Where a receiver is: its area, and optionally its spot on the house plan.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReceiverLoc {
    pub area: String,
    pub floor: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
}

/// RSSI vector of a device whose area is known (training data).
#[derive(Debug, Clone, PartialEq)]
pub struct Fingerprint {
    pub area: String,
    pub rssi: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Guess {
    pub area: String,
    pub confidence: f64,
    /// fingerprint | position | nearest
    pub method: &'static str,
    pub text: String,
    /// Other candidate areas with their scores.
    pub alternatives: Vec<(String, f64)>,
}

const MISSING: f64 = -100.0;

/// kNN vote: (area, confidence, votes per area, k).
type Vote = (String, f64, Vec<(String, f64)>, usize);

fn knn(obs: &[Obs], fps: &[Fingerprint]) -> Option<Vote> {
    let mine: BTreeMap<&str, f64> = obs.iter().map(|o| (o.receiver.as_str(), o.rssi)).collect();
    let mut dists: Vec<(f64, &str)> = fps
        .iter()
        .filter(|f| f.rssi.keys().filter(|k| mine.contains_key(k.as_str())).count() >= 2)
        .map(|f| {
            let keys: std::collections::BTreeSet<&str> = f.rssi.keys().map(String::as_str).chain(mine.keys().copied()).collect();
            let sum: f64 = keys.iter().map(|k| (mine.get(k).copied().unwrap_or(MISSING) - f.rssi.get(*k).copied().unwrap_or(MISSING)).powi(2)).sum();
            ((sum / keys.len() as f64).sqrt(), f.area.as_str())
        })
        .collect();
    if dists.len() < 3 {
        return None;
    }
    dists.sort_by(|a, b| a.0.total_cmp(&b.0));
    let k = dists.len().min(3);
    let mut votes: BTreeMap<&str, f64> = BTreeMap::new();
    for (d, a) in &dists[..k] {
        *votes.entry(a).or_default() += 1.0 / (1.0 + d);
    }
    let total: f64 = votes.values().sum();
    let mut v: Vec<(String, f64)> = votes.into_iter().map(|(a, w)| (a.to_owned(), w / total)).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (area, share) = v[0].clone();
    // Far from every fingerprint (> 12 dB rms) = weak.
    let closeness = 1.0 / (1.0 + (dists[0].0 / 12.0).powi(2));
    Some((area, (share * (0.5 + 0.5 * closeness)).clamp(0.0, 0.97), v, k))
}

/// Best room guess for one device. `room_at(floor, x, y)` maps a plan point to an area.
pub fn guess(obs: &[Obs], receivers: &HashMap<String, ReceiverLoc>, fps: &[Fingerprint], room_at: &dyn Fn(&str, f64, f64) -> Option<String>) -> Option<Guess> {
    let mut known: Vec<(&Obs, &ReceiverLoc)> = obs.iter().filter_map(|o| receivers.get(&o.receiver).map(|r| (o, r))).collect();
    if known.is_empty() {
        return None;
    }
    known.sort_by(|a, b| b.0.rssi.total_cmp(&a.0.rssi));
    let (top, top_loc) = known[0];
    // Nearest receiver, margin to the loudest receiver in another area.
    let other = known.iter().find(|(_, l)| l.area != top_loc.area).map(|(o, _)| o.rssi);
    let margin = other.map(|r| top.rssi - r);
    let mut per_area: BTreeMap<String, f64> = BTreeMap::new();
    for (o, l) in &known {
        let e = per_area.entry(l.area.clone()).or_insert(f64::MIN);
        *e = e.max(o.rssi);
    }
    let mut alternatives: Vec<(String, f64)> = per_area.into_iter().collect();
    alternatives.sort_by(|a, b| b.1.total_cmp(&a.1));
    let near_conf = match margin {
        Some(m) => (0.35 + 0.5 * (m / 12.0).clamp(0.0, 1.0)).min(0.85),
        None if known.len() == 1 => 0.4,
        None => 0.6,
    };
    let fmt_rssi =
        |l: &[(&Obs, &ReceiverLoc)]| l.iter().take(3).map(|(o, r)| format!("{} {:.0} dBm ({})", o.receiver, o.rssi, r.area)).collect::<Vec<_>>().join(", ");
    let mut best = Guess {
        area: top_loc.area.clone(),
        confidence: near_conf,
        method: "nearest",
        text: format!(
            "loudest at {} ({:.0} dBm){}",
            top.receiver,
            top.rssi,
            margin.map(|m| format!(", {m:.0} dB louder than any receiver in another room")).unwrap_or_else(|| if known.len() == 1 {
                ", only one receiver hears it".into()
            } else {
                String::new()
            })
        ),
        alternatives: alternatives.clone(),
    };

    // Position: weighted centroid of placed receivers on the loudest receiver's floor.
    if let Some(floor) = top_loc.floor.as_deref() {
        let pts: Vec<(f64, f64, f64)> = known
            .iter()
            .filter(|(_, l)| l.floor.as_deref() == Some(floor))
            .filter_map(|(o, l)| {
                let w = match o.distance_m {
                    Some(d) => 1.0 / d.max(0.5).powi(2),
                    None => 10f64.powf((o.rssi + 100.0) / 20.0),
                };
                Some((l.x?, l.y?, w))
            })
            .collect();
        if pts.len() >= 2 {
            let wsum: f64 = pts.iter().map(|p| p.2).sum();
            let (x, y) = (pts.iter().map(|p| p.0 * p.2).sum::<f64>() / wsum, pts.iter().map(|p| p.1 * p.2).sum::<f64>() / wsum);
            if let Some(area) = room_at(floor, x, y) {
                let agree = area == best.area;
                let ranged = known.iter().any(|(o, _)| o.distance_m.is_some());
                let conf = (if ranged { 0.75 } else { 0.5 } + if agree { 0.2 } else { 0.0 } + 0.05 * (pts.len().min(4) as f64 - 2.0)).min(0.92);
                if agree || conf >= best.confidence {
                    best = Guess {
                        area: area.clone(),
                        // Two methods agreeing are more convincing than either.
                        confidence: if agree { (conf.max(best.confidence) + 0.05).min(0.95) } else { conf.min(0.6) },
                        method: "position",
                        text: format!(
                            "estimated spot ({x:.1}, {y:.1}) m on {floor} from {} receivers{}{}",
                            pts.len(),
                            if ranged { " (with measured distances)" } else { "" },
                            if agree { ", agrees with the loudest receiver" } else { ", although the loudest receiver is in another room" }
                        ),
                        alternatives: alternatives.clone(),
                    };
                }
            }
        }
    }

    // Fingerprints of devices with a known room beat geometry when there are enough.
    if let Some((area, conf, votes, k)) = knn(obs, fps) {
        let agree = area == best.area;
        let conf = if agree { (conf + 0.1).min(0.97) } else { conf };
        if conf > best.confidence || agree {
            best = Guess {
                area,
                confidence: conf.max(if agree { best.confidence } else { 0.0 }),
                method: "fingerprint",
                text: format!("signal pattern matches {k} devices with a known room{}", if agree { ", and the loudest receiver agrees" } else { "" }),
                alternatives: votes,
            };
        }
    }
    best.text = format!("{}; heard by {}", best.text, fmt_rssi(&known));
    best.confidence = (best.confidence * 100.0).round() / 100.0;
    Some(best)
}
