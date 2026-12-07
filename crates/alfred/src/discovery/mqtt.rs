//! MQTT watcher: listens (through the MQTT integration's broker connection,
//! once there is one) to the topics of [`super::MqttMatcher`]s, e.g.
//! Zigbee2MQTT's retained `+/bridge/info`. Read-only: it never publishes.

use super::{matchers::match_mqtt, Discovery, Source};
use std::sync::Arc;

pub async fn run(d: Arc<Discovery>) {
    let owners = d.owners();
    let mut filters: Vec<String> = owners.iter().flat_map(|(_, m)| m.mqtt.iter().map(|x| x.topic.clone())).collect();
    filters.sort();
    filters.dedup();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut tasks = vec![];
    for f in filters {
        let tx = tx.clone();
        tasks.push(tokio::spawn(async move {
            let mut l = crate::integrations::mqtt::listen(&f);
            while let Some(m) = l.rx.recv().await {
                if tx.send(m).is_err() {
                    return;
                }
            }
        }));
    }
    drop(tx);
    let _guard = super::AbortOnDrop(tasks);
    while let Some(m) = rx.recv().await {
        let gone = m.payload.trim().is_empty();
        for f in match_mqtt(&owners, &m.topic, &m.payload) {
            if gone {
                d.remove(&f.key(), Source::Mqtt);
            } else {
                d.upsert(f);
            }
        }
    }
}
