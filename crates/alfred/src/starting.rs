//! Answers on the hub's port while the database is being checked.
//!
//! After a power cut (or a build that did not close the database) redb reads the whole file
//! before opening it: minutes on a Raspberry Pi with a week of history. Without this the hub
//! looks dead for that long, and the update helper, which waits a minute for `/api/health`,
//! would kill it and put the previous build back, starting the check over. Only used for that
//! check; a normal start never opens this.

use std::io::{Read, Write};
use std::net::{Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Serves until dropped; the port is free again afterwards.
pub struct Starting {
    stop: Arc<AtomicBool>,
    percent: Arc<AtomicU8>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Starting {
    pub fn serve(host: &str, port: u16) -> std::io::Result<Self> {
        let listener = listen(host, port)?;
        listener.set_nonblocking(true)?;
        let (stop, percent) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU8::new(0)));
        let (s, p) = (stop.clone(), percent.clone());
        let thread = std::thread::Builder::new().name("starting".into()).spawn(move || {
            while !s.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((c, _)) => {
                        let _ = answer(c, p.load(Ordering::Relaxed));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        })?;
        Ok(Self { stop, percent, thread: Some(thread) })
    }

    /// How far the check is, 0.0 to 1.0.
    pub fn progress(&self, p: f64) {
        self.percent.store((p.clamp(0.0, 1.0) * 100.0) as u8, Ordering::Relaxed);
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The same address the hub listens on later: `0.0.0.0` tries dual-stack first.
fn listen(host: &str, port: u16) -> std::io::Result<TcpListener> {
    if host == "0.0.0.0" {
        if let Ok(l) = TcpListener::bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, port))) {
            return Ok(l);
        }
    }
    TcpListener::bind((host.trim_matches(['[', ']']), port))
}

fn answer(mut c: TcpStream, percent: u8) -> std::io::Result<()> {
    c.set_nonblocking(false)?;
    c.set_read_timeout(Some(Duration::from_secs(1)))?;
    c.set_write_timeout(Some(Duration::from_secs(1)))?;
    let head = request_head(&mut c)?;
    let path = head.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/");
    let (status, kind, body) = if path == "/api/health" {
        // "ok": the build runs. An update helper that sees anything else rolls back.
        ("200 OK", "application/json", format!(r#"{{"status":"ok","starting":true,"percent":{percent}}}"#))
    } else if path.starts_with("/api/") {
        ("503 Service Unavailable", "application/json", r#"{"error":"starting","message":"Alfred is starting"}"#.to_owned())
    } else {
        ("503 Service Unavailable", "text/html; charset=utf-8", page(percent))
    };
    write!(
        c,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nRetry-After: 5\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    // Closing with unread input would reset the connection, and the client could lose the answer.
    c.shutdown(std::net::Shutdown::Write)?;
    c.set_read_timeout(Some(Duration::from_millis(200)))?;
    let mut rest = [0u8; 2048];
    for _ in 0..16 {
        if !matches!(c.read(&mut rest), Ok(n) if n > 0) {
            break;
        }
    }
    Ok(())
}

/// The request up to the empty line after its headers (16 KB at most): it can come in pieces.
fn request_head(c: &mut TcpStream) -> std::io::Result<String> {
    let (mut head, mut buf) = (Vec::new(), [0u8; 2048]);
    for _ in 0..32 {
        let n = c.read(&mut buf)?;
        head.extend_from_slice(&buf[..n]);
        if n == 0 || head.len() >= 16 * 1024 || head.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

fn page(percent: u8) -> String {
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width"><meta http-equiv="refresh" content="5"><title>Alfred is starting</title><style>:root{{color-scheme:light dark}}body{{font:16px/1.5 system-ui,sans-serif;display:grid;place-content:center;min-height:90vh;text-align:center;padding:1rem}}progress{{width:16rem;max-width:100%}}</style></head><body><h1>Alfred is starting</h1><p>Checking stored data after the hub was switched off without shutting down.<br>This can take several minutes. Please leave the hub plugged in.</p><p><progress max="100" value="{percent}"></progress></p></body></html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(port: u16, path: &str) -> String {
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(c, "GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n").unwrap();
        let mut s = String::new();
        c.read_to_string(&mut s).unwrap();
        s
    }

    #[test]
    fn answers_while_checking_and_frees_the_port() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let s = Starting::serve("127.0.0.1", port).unwrap();
        s.progress(0.42);
        // What deploy/apply-update.sh looks for.
        assert!(get(port, "/api/health").contains(r#""status":"ok""#));
        assert!(get(port, "/api/states").starts_with("HTTP/1.1 503"));
        assert!(get(port, "/").contains(r#"value="42""#));
        // A request that comes in pieces, with more headers than one read takes.
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        for part in ["GET /api/he", "alth HTTP/1.1\r\nCookie: ", &"x".repeat(5000), "\r\n\r\n"] {
            c.write_all(part.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut answer = String::new();
        c.read_to_string(&mut answer).unwrap();
        assert!(answer.contains(r#""status":"ok""#), "{answer}");
        drop(s);
        // Other tests start programs, which can hold a copy of the socket for a moment.
        let free = (0..50).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            TcpListener::bind(("127.0.0.1", port)).is_ok()
        });
        assert!(free, "the hub can listen afterwards");
    }
}
