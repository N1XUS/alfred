//! Shared test fixtures: a temp-storage hub, config entries, loopback mock servers.

use std::net::SocketAddr;
use std::sync::Arc;

use serde_json::Value;

use crate::core::storage::Storage;
use crate::core::Hub;
use crate::integrations::ConfigEntry;

/// A hub on fresh temp storage; keep the `TempDir` alive for the test's duration.
pub fn hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = Storage::temp();
    (Hub::new(s, d.path().to_owned()).unwrap(), d)
}

/// An enabled config entry titled `id`.
pub fn entry(domain: &str, id: &str, opts: Value) -> ConfigEntry {
    ConfigEntry { entry_id: id.into(), domain: domain.into(), title: id.into(), options: opts.as_object().cloned().unwrap_or_default(), enabled: true }
}

/// Serve `app` on an ephemeral 127.0.0.1 port.
pub async fn serve(app: axum::Router) -> SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    addr
}

/// Like [`serve`], returning `http://127.0.0.1:port`.
pub async fn serve_url(app: axum::Router) -> String {
    format!("http://{}", serve(app).await)
}
