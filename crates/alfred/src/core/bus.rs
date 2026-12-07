//! Event bus: broadcast fan-out of every event to all subscribers.

use super::types::{Event, SharedEvent};
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<SharedEvent>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(8192);
        Self { tx }
    }

    pub fn fire(&self, event: Event) {
        tracing::trace!(event_type = %event.event_type, "event");
        // No receivers is fine.
        let _ = self.tx.send(Arc::new(event));
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SharedEvent> {
        self.tx.subscribe()
    }
}

/// Receive the next event, skipping over lag (slow consumers lose events
/// rather than stalling the hub). Returns `None` when the bus is closed.
pub async fn recv(rx: &mut broadcast::Receiver<SharedEvent>) -> Option<SharedEvent> {
    loop {
        match rx.recv().await {
            Ok(ev) => return Some(ev),
            Err(broadcast::error::RecvError::Lagged(n)) => tracing::warn!("event subscriber lagged, dropped {n} events"),
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    }
}
