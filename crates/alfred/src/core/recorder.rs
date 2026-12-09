//! Recorder: batches state history + logbook into storage, purges old data,
//! periodically snapshots current states.

use super::bus::recv;
use super::hub::Hub;
use super::storage::{HistoryPoint, LogbookEntry};
use super::types::*;
use std::sync::Arc;
use std::time::Duration;

pub struct RecorderConfig {
    pub keep_days: u32,
    pub flush_interval: Duration,
    /// Entity id glob-ish prefixes to exclude (`sensor.uptime`, `sun.`).
    pub exclude: Vec<String>,
}

impl Default for RecorderConfig {
    fn default() -> Self {
        Self { keep_days: 10, flush_interval: Duration::from_secs(5), exclude: vec![] }
    }
}

pub fn spawn(hub: Arc<Hub>, cfg: RecorderConfig) {
    let mut rx = hub.bus.subscribe();
    let mut shutdown = hub.shutdown_signal();
    tokio::spawn(async move {
        let mut hist: Vec<(String, HistoryPoint)> = Vec::new();
        let mut log: Vec<LogbookEntry> = Vec::new();
        let mut flush = tokio::time::interval(cfg.flush_interval);
        let mut snapshot = tokio::time::interval(Duration::from_secs(60));
        let mut purge = tokio::time::interval(Duration::from_secs(6 * 3600));
        loop {
            tokio::select! {
                ev = recv(&mut rx) => {
                    let Some(ev) = ev else { break };
                    record(&hub, &cfg, &ev, &mut hist, &mut log);
                    if hist.len() + log.len() >= 500 {
                        flush_now(&hub, &mut hist, &mut log).await;
                    }
                }
                _ = flush.tick() => flush_now(&hub, &mut hist, &mut log).await,
                _ = snapshot.tick() => hub.snapshot_states(),
                _ = purge.tick() => {
                    let before = chrono::Utc::now() - chrono::Duration::days(cfg.keep_days as i64);
                    let s = hub.storage.clone();
                    match tokio::task::spawn_blocking(move || s.purge(before)).await {
                        Ok(Ok(n)) if n > 0 => tracing::info!("recorder purged {n} rows"),
                        Ok(Err(e)) => tracing::error!("purge failed: {e:#}"),
                        _ => {}
                    }
                }
                _ = shutdown.changed() => {
                    flush_now(&hub, &mut hist, &mut log).await;
                    hub.snapshot_states();
                    break;
                }
            }
        }
    });
}

async fn flush_now(hub: &Arc<Hub>, hist: &mut Vec<(String, HistoryPoint)>, log: &mut Vec<LogbookEntry>) {
    if hist.is_empty() && log.is_empty() {
        return;
    }
    let (h, l) = (std::mem::take(hist), std::mem::take(log));
    let s = hub.storage.clone();
    // Independent writes: a failed history batch must not drop the logbook.
    let res = tokio::task::spawn_blocking(move || (s.history_append(&h), s.logbook_append(&l))).await;
    match res {
        Ok((h, l)) => {
            if let Err(e) = h {
                tracing::error!("recorder history flush failed: {e:#}");
            }
            if let Err(e) = l {
                tracing::error!("recorder logbook flush failed: {e:#}");
            }
        }
        Err(e) => tracing::error!("recorder task panicked: {e}"),
    }
}

fn record(hub: &Hub, cfg: &RecorderConfig, ev: &Event, hist: &mut Vec<(String, HistoryPoint)>, log: &mut Vec<LogbookEntry>) {
    match ev.event_type.as_str() {
        EVENT_STATE_CHANGED => {
            let Some(change) = ev.state_change() else { return };
            if cfg.exclude.iter().any(|p| change.entity_id.starts_with(p.as_str())) {
                return;
            }
            let Some(new) = change.new_state else { return };
            let state_changed = change.old_state.as_ref().is_none_or(|o| o.state != new.state);
            // Store attributes only for states that carry meaningful ones; skip big blobs.
            let mut attributes = new.attributes.clone();
            attributes.retain(|k, v| !matches!(k.as_str(), "entity_picture" | "friendly_name" | "icon" | "supported_features") && v.to_string().len() < 512);
            hist.push((new.entity_id.clone(), HistoryPoint { state: new.state.clone(), attributes, last_changed: new.last_updated }));
            // Logbook: discrete state changes only, not numeric sensors.
            let numeric = new.attributes.contains_key("unit_of_measurement")
                || new.attributes.contains_key("state_class")
                || (new.domain() == "sensor" && new.state.parse::<f64>().is_ok());
            if state_changed && !numeric && change.old_state.is_some() {
                log.push(LogbookEntry {
                    when: new.last_changed,
                    entity_id: Some(new.entity_id.clone()),
                    name: new.name(),
                    message: describe_change(new.domain(), &new.state),
                    domain: Some(new.domain().to_owned()),
                    context_user_id: new.context.user_id.clone(),
                });
            }
        }
        EVENT_AUTOMATION_TRIGGERED => {
            let name = ev.data.get("name").and_then(|v| v.as_str()).unwrap_or("automation").to_owned();
            let src = ev.data.get("source").and_then(|v| v.as_str()).unwrap_or("").to_owned();
            log.push(LogbookEntry {
                when: ev.time_fired,
                entity_id: ev.data.get("entity_id").and_then(|v| v.as_str()).map(str::to_owned),
                name,
                message: if src.is_empty() { "triggered".into() } else { format!("triggered by {src}") },
                domain: Some("automation".into()),
                context_user_id: ev.context.user_id.clone(),
            });
        }
        EVENT_NOTIFICATION => {
            log.push(LogbookEntry {
                when: ev.time_fired,
                entity_id: None,
                name: ev.data.get("title").and_then(|v| v.as_str()).unwrap_or("Notification").to_owned(),
                message: ev.data.get("message").and_then(|v| v.as_str()).unwrap_or("").to_owned(),
                domain: Some("notify".into()),
                context_user_id: None,
            });
        }
        EVENT_STARTED => log.push(LogbookEntry {
            when: ev.time_fired,
            entity_id: None,
            name: "Alfred".into(),
            message: format!("started (v{})", hub.version),
            domain: Some("homeassistant".into()),
            context_user_id: None,
        }),
        _ => {}
    }
}

fn describe_change(domain: &str, state: &str) -> String {
    match (domain, state) {
        (_, STATE_UNAVAILABLE) => "became unavailable".into(),
        ("binary_sensor", "on") => "detected".into(),
        ("binary_sensor", "off") => "cleared".into(),
        ("person" | "device_tracker", "home") => "arrived home".into(),
        ("person" | "device_tracker", "not_home") => "left home".into(),
        (_, "on") => "turned on".into(),
        (_, "off") => "turned off".into(),
        (_, s) => format!("changed to {s}"),
    }
}
