//! Bluetooth watcher: advertisements from the hub's Bluetooth manager
//! (local adapter, ESPHome proxies) matched against the integrations'
//! [`crate::bluetooth::BluetoothMatcher`]s. Purely passive.

use super::Discovery;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

pub async fn run(d: Arc<Discovery>) {
    let owners = d.owners();
    let mut rx = crate::bluetooth::manager(&d.hub).subscribe();
    loop {
        let a = match rx.recv().await {
            Ok(a) => a,
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => return,
        };
        for f in crate::bluetooth::discover(&owners, &a) {
            // Single-instance integrations (iBeacon) are offered once, until set up.
            let single_done =
                d.integrations.get(&f.domain).is_some_and(|i| i.single_instance()) && d.integrations.entries().iter().any(|e| e.domain == f.domain);
            if !single_done {
                d.upsert(f);
            }
        }
    }
}
