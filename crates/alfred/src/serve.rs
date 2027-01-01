//! The hub's HTTP / HTTPS accept loop (instead of `axum::serve`): the same hyper
//! connection handling (HTTP/1.1 with upgrades for WebSockets), plus
//!
//! - a header-read timeout ([`HEADER_READ_TIMEOUT`]): a client that opens a connection
//!   and sends its request headers slowly (or never) is dropped;
//! - connection caps: at most [`MAX_CONNECTIONS`] open connections in all and
//!   [`MAX_CONNECTIONS_PER_IP`] per client address (IPv6 by /64). Loopback is not capped
//!   per address: the relay and Cloudflare tunnel connect from there for every remote
//!   user. Connections over a cap are closed at once.
//!
//! Each request gets `ConnectInfo<SocketAddr>` with the peer address, as before.

use axum::extract::ConnectInfo;
use axum::Router;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

/// Time a client has to send a request's headers.
pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
/// Open connections in all.
pub const MAX_CONNECTIONS: usize = 512;
/// Open connections per client address (IPv6 by /64; loopback not counted).
pub const MAX_CONNECTIONS_PER_IP: usize = 64;

/// Limits of one listener (tests use small ones).
#[derive(Debug, Clone, Copy)]
pub struct ConnLimits {
    pub header_read_timeout: Duration,
    pub max_connections: usize,
    pub max_per_ip: usize,
    /// Cap loopback clients per address too (off for the hub: see the module docs).
    pub cap_loopback: bool,
}

impl Default for ConnLimits {
    fn default() -> Self {
        ConnLimits { header_read_timeout: HEADER_READ_TIMEOUT, max_connections: MAX_CONNECTIONS, max_per_ip: MAX_CONNECTIONS_PER_IP, cap_loopback: false }
    }
}

/// Open connections, in all and per address key.
struct Open {
    limits: ConnLimits,
    state: parking_lot::Mutex<(usize, HashMap<String, usize>)>,
}

/// One open connection; released on drop.
struct ConnSlot {
    open: Arc<Open>,
    key: Option<String>,
}

impl Drop for ConnSlot {
    fn drop(&mut self) {
        let mut s = self.open.state.lock();
        s.0 -= 1;
        if let Some(k) = &self.key {
            if let Some(n) = s.1.get_mut(k) {
                *n -= 1;
                if *n == 0 {
                    s.1.remove(k);
                }
            }
        }
    }
}

impl Open {
    fn try_open(self: &Arc<Self>, ip: IpAddr) -> Option<ConnSlot> {
        let ip = ip.to_canonical();
        let key = (self.limits.cap_loopback || !ip.is_loopback()).then(|| crate::mobile::rate_key(&ip.to_string()));
        let mut s = self.state.lock();
        if s.0 >= self.limits.max_connections {
            return None;
        }
        if let Some(k) = &key {
            let n = s.1.entry(k.clone()).or_insert(0);
            if *n >= self.limits.max_per_ip {
                return None;
            }
            *n += 1;
        }
        s.0 += 1;
        Some(ConnSlot { open: self.clone(), key })
    }
}

/// Serve `app` on `listener` with the default [`ConnLimits`] until `shutdown` resolves,
/// then let open connections finish (callers bound that wait).
pub async fn serve<L>(listener: L, app: Router, shutdown: impl std::future::Future<Output = ()>) -> std::io::Result<()>
where
    L: axum::serve::Listener<Addr = SocketAddr>,
{
    serve_with(listener, app, shutdown, ConnLimits::default()).await
}

/// [`serve`] with explicit limits.
pub async fn serve_with<L>(mut listener: L, app: Router, shutdown: impl std::future::Future<Output = ()>, limits: ConnLimits) -> std::io::Result<()>
where
    L: axum::serve::Listener<Addr = SocketAddr>,
{
    use hyper_util::rt::{TokioIo, TokioTimer};
    let open = Arc::new(Open { limits, state: Default::default() });
    // Shutdown signal to every connection, and a way to wait until they are all gone.
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let (done_tx, done_rx) = tokio::sync::watch::channel(());
    tokio::pin!(shutdown);
    loop {
        let (io, peer) = tokio::select! {
            a = listener.accept() => a,
            () = &mut shutdown => break,
        };
        let Some(slot) = open.try_open(peer.ip()) else {
            tracing::debug!("connection from {peer} refused: too many open connections");
            drop(io);
            continue;
        };
        let app = app.clone();
        let mut stop = stop_rx.clone();
        let done = done_rx.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let _done = done;
            let service = hyper::service::service_fn(move |mut req: axum::http::Request<hyper::body::Incoming>| {
                req.extensions_mut().insert(ConnectInfo(peer));
                let app = app.clone();
                async move { tower::ServiceExt::oneshot(app, req.map(axum::body::Body::new)).await }
            });
            // HTTP/1.1 only: an HTTP/2 connection would have no header timeout.
            let mut builder = hyper::server::conn::http1::Builder::new();
            builder.timer(TokioTimer::new()).header_read_timeout(limits.header_read_timeout);
            let conn = builder.serve_connection(TokioIo::new(io), service).with_upgrades();
            tokio::pin!(conn);
            let mut stopping = false;
            loop {
                tokio::select! {
                    r = conn.as_mut() => {
                        if let Err(e) = r {
                            tracing::trace!("connection from {peer}: {e}");
                        }
                        break;
                    }
                    r = stop.wait_for(|s| *s), if !stopping => {
                        stopping = true;
                        if r.is_ok() {
                            conn.as_mut().graceful_shutdown();
                        }
                    }
                }
            }
        });
    }
    drop(listener);
    let _ = stop_tx.send(true);
    drop(done_rx);
    done_tx.closed().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn start(limits: ConnLimits) -> (SocketAddr, tokio::sync::oneshot::Sender<()>) {
        let app = Router::new().route("/", axum::routing::get(|ConnectInfo(p): ConnectInfo<SocketAddr>| async move { format!("hi {}", p.ip()) }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(serve_with(
            l,
            app,
            async move {
                let _ = rx.await;
            },
            limits,
        ));
        (addr, tx)
    }

    /// Read until the server closes the connection (or `wait` passes: None).
    async fn closed_within(s: &mut tokio::net::TcpStream, wait: Duration) -> Option<String> {
        let mut buf = vec![];
        match tokio::time::timeout(wait, s.read_to_end(&mut buf)).await {
            Ok(_) => Some(String::from_utf8_lossy(&buf).into_owned()),
            Err(_) => None,
        }
    }

    #[tokio::test]
    async fn requests_are_served_with_the_peer_address() {
        let (addr, _stop) = start(ConnLimits::default()).await;
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
        let out = closed_within(&mut s, Duration::from_secs(5)).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 200") && out.ends_with("hi 127.0.0.1"), "{out}");
    }

    #[tokio::test]
    async fn slow_request_headers_are_cut_off() {
        let limits = ConnLimits { header_read_timeout: Duration::from_millis(300), ..Default::default() };
        let (addr, _stop) = start(limits).await;
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        // Half a request line, then nothing (slowloris).
        s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n").await.unwrap();
        let out = closed_within(&mut s, Duration::from_secs(5)).await;
        assert!(out.is_some(), "connection still open after the header timeout");
        assert!(!out.unwrap().contains("200 OK"));
    }

    /// HTTP/2 has no header timeout: its preface must not be a way around it.
    #[tokio::test]
    async fn http2_does_not_escape_the_header_timeout() {
        let limits = ConnLimits { header_read_timeout: Duration::from_millis(300), ..Default::default() };
        let (addr, _stop) = start(limits).await;
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0").await.unwrap();
        assert!(closed_within(&mut s, Duration::from_secs(3)).await.is_some(), "HTTP/2 connection still open");
    }

    #[tokio::test]
    async fn connections_are_capped_per_address() {
        let limits = ConnLimits { max_per_ip: 2, cap_loopback: true, ..Default::default() };
        let (addr, _stop) = start(limits).await;
        let mut held = vec![];
        for _ in 0..2 {
            let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
            // A complete keep-alive request: the connection stays open afterwards.
            s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
            let mut buf = [0u8; 256];
            let n = s.read(&mut buf).await.unwrap();
            assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"));
            held.push(s);
        }
        let mut third = tokio::net::TcpStream::connect(addr).await.unwrap();
        let _ = third.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await;
        let out = closed_within(&mut third, Duration::from_secs(5)).await.unwrap_or_default();
        assert!(!out.contains("200"), "third connection was served: {out}");
        // A slot frees up when a connection closes.
        drop(held.pop());
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut again = tokio::net::TcpStream::connect(addr).await.unwrap();
        again.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
        let out = closed_within(&mut again, Duration::from_secs(5)).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    }

    #[test]
    fn loopback_is_not_capped_per_address_by_default() {
        let open = Arc::new(Open { limits: ConnLimits { max_per_ip: 1, ..Default::default() }, state: Default::default() });
        let a = open.try_open("127.0.0.1".parse().unwrap());
        let b = open.try_open("127.0.0.1".parse().unwrap());
        assert!(a.is_some() && b.is_some(), "relay / tunnel traffic shares loopback");
        let c = open.try_open("192.168.1.5".parse().unwrap());
        assert!(c.is_some());
        assert!(open.try_open("192.168.1.5".parse().unwrap()).is_none());
        let v6 = open.try_open("2001:db8::1".parse().unwrap());
        assert!(v6.is_some());
        assert!(open.try_open("2001:db8::2".parse().unwrap()).is_none(), "same /64");
        drop(c);
        assert!(open.try_open("192.168.1.5".parse().unwrap()).is_some(), "released on drop");
    }
}
