//! Passive Tuya listener. Receive-only: it binds UDP 6666 (3.1, plain) and
//! 6667 (3.3/3.4, AES-ECB) broadcasts and decodes them with the Tuya
//! integration's own decoder. It never sends a probe or anything else, and
//! never connects to a device. Port 7000 is left alone on purpose: 3.5
//! devices only answer probes, and a passive socket there could steal the
//! unicast replies meant for the Tuya integration's (or tinytuya's) prober.

use super::{Discovery, Found, Source};
use crate::integrations::tuya::{discovery::bind_udp, protocol::decode_discovery};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

pub const PASSIVE_PORTS: [u16; 2] = [6666, 6667];
/// Devices broadcast every few seconds; gone after 10 quiet minutes.
const TTL: Duration = Duration::from_secs(600);

pub fn found(a: &crate::integrations::tuya::protocol::Announcement) -> Found {
    let short = a.id.get(a.id.len().saturating_sub(6)..).unwrap_or(&a.id);
    let mut props = BTreeMap::from([("version".to_owned(), a.version.clone())]);
    if let Some(pk) = &a.product_key {
        props.insert("product_key".into(), pk.clone());
    }
    let name = format!("Tuya device …{short}");
    // Pre-fill: this one device with its IP and version, no key (the admin
    // adds it), and the integration's own active discovery off.
    let dev = json!({ "device_id": a.id, "ip": a.ip, "version": a.version, "name": name, "local_key": "" });
    let devices = serde_yaml_ng::to_string(&vec![dev]).unwrap_or_default();
    let mut options = Map::new();
    options.insert("devices".into(), Value::String(devices));
    options.insert("discovery".into(), Value::Bool(false));
    Found {
        domain: "tuya".into(),
        unique_id: super::matchers::clean_uid(&a.id),
        name,
        host: a.ip.clone(),
        port: None,
        source: Source::Tuya,
        properties: props,
        options,
        aliases: vec![],
        ttl: Some(TTL),
    }
}

pub async fn run(d: Arc<Discovery>) {
    let mut listeners = vec![];
    for port in PASSIVE_PORTS {
        let sock = match bind_udp(port) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("discovery: tuya passive {port}: {e:#}");
                continue;
            }
        };
        let d = d.clone();
        listeners.push(async move {
            let mut buf = vec![0u8; 2048];
            loop {
                let Ok((n, _from)) = sock.recv_from(&mut buf).await else {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                };
                if let Ok(Some(a)) = decode_discovery(&buf[..n]) {
                    d.upsert(found(&a));
                }
            }
        });
    }
    // Polled in this task so aborting it stops every listener.
    futures::future::join_all(listeners).await;
}
