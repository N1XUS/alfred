//! `alfred mcp --url http://hub:8123 --token …`: bridge a stdio MCP client (Claude
//! Desktop, IDEs) to the hub's Streamable HTTP endpoint. Each stdin line is one
//! JSON-RPC message; responses and server notifications are written to stdout one
//! per line. Works with both protocol eras: legacy sessions (`Mcp-Session-Id` +
//! GET notification stream) and the stateless revision (`notifications/cancelled`
//! aborts the matching HTTP request).

use anyhow::{Context as _, Result};
use base64::Engine as _;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

#[derive(Default)]
struct Shared {
    session: Mutex<Option<String>>,
    version: Mutex<Option<String>>,
    inflight: Mutex<HashMap<String, tokio::task::AbortHandle>>,
    stream_started: Mutex<bool>,
}

pub fn endpoint(url: &str) -> String {
    let u = url.trim_end_matches('/');
    if u.ends_with("/api/mcp") {
        u.to_owned()
    } else {
        format!("{u}/api/mcp")
    }
}

fn id_key(v: &Value) -> String {
    v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())
}

/// `Mcp-Name` header value (base64 sentinel when not plain visible ASCII).
pub fn name_header(name: &str) -> String {
    if name.chars().all(|c| c.is_ascii_graphic() || c == ' ') && !name.starts_with("=?") {
        name.to_owned()
    } else {
        format!("=?base64?{}?=", base64::engine::general_purpose::STANDARD.encode(name.as_bytes()))
    }
}

/// Run the bridge on the process's stdin/stdout until stdin closes.
pub async fn run(url: &str, token: &str) -> Result<()> {
    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    bridge(url, token, stdin, stdout).await
}

/// Bridge over arbitrary streams (tests use in-memory pipes).
pub async fn bridge<R, W>(url: &str, token: &str, input: R, mut output: W) -> Result<()>
where
    R: tokio::io::AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let endpoint = endpoint(url);
    let client = reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(10)).build()?;
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if output.write_all(line.as_bytes()).await.is_err() || output.write_all(b"\n").await.is_err() || output.flush().await.is_err() {
                break;
            }
        }
    });
    let shared = Arc::new(Shared::default());
    let mut lines = input.lines();
    let mut tasks = vec![];
    while let Some(line) = lines.next_line().await? {
        let line = line.trim().to_owned();
        if line.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let _ = tx.send(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("parse error: {e}") } }).to_string());
                continue;
            }
        };
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_owned();
        if method == "notifications/cancelled" && shared.session.lock().is_none() {
            // Stateless protocol: cancelling = closing the request's stream.
            if let Some(rid) = msg.get("params").and_then(|p| p.get("requestId")) {
                if let Some(h) = shared.inflight.lock().remove(&id_key(rid)) {
                    h.abort();
                }
            }
            continue;
        }
        let (client, endpoint, token, tx, shared2) = (client.clone(), endpoint.clone(), token.to_owned(), tx.clone(), shared.clone());
        let id = msg.get("id").filter(|_| !method.is_empty()).cloned();
        let task = tokio::spawn(async move {
            if let Err(e) = forward(&client, &endpoint, &token, &msg, &tx, &shared2).await {
                if let Some(id) = msg.get("id").filter(|_| msg.get("method").is_some()) {
                    let _ = tx.send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": format!("bridge: {e:#}") } }).to_string());
                }
            }
            if let Some(id) = msg.get("id") {
                shared2.inflight.lock().remove(&id_key(id));
            }
        });
        if let Some(id) = id {
            shared.inflight.lock().insert(id_key(&id), task.abort_handle());
        }
        tasks.push(task);
        tasks.retain(|t| !t.is_finished());
    }
    // stdin closed: finish outstanding requests, end the session.
    for t in tasks {
        let _ = t.await;
    }
    let sid = shared.session.lock().clone();
    if let Some(sid) = sid {
        let _ = client.delete(&endpoint).bearer_auth(token).header("mcp-session-id", sid).send().await;
    }
    drop(tx);
    let _ = writer.await;
    Ok(())
}

async fn forward(client: &reqwest::Client, endpoint: &str, token: &str, msg: &Value, tx: &mpsc::UnboundedSender<String>, shared: &Arc<Shared>) -> Result<()> {
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let meta_version = params.get("_meta").and_then(|m| m.get(super::META_VERSION)).and_then(Value::as_str).map(str::to_owned);
    let mut req = client.post(endpoint).bearer_auth(token).header("accept", "application/json, text/event-stream").header("content-type", "application/json");
    let version = meta_version.clone().or_else(|| shared.version.lock().clone());
    if let Some(v) = &version {
        req = req.header("mcp-protocol-version", v.as_str());
    }
    let sid = shared.session.lock().clone();
    if let Some(sid) = &sid {
        if meta_version.is_none() {
            req = req.header("mcp-session-id", sid.as_str());
        }
    }
    if !method.is_empty() {
        req = req.header("mcp-method", method);
        let name = match method {
            "tools/call" | "prompts/get" => params.get("name").and_then(Value::as_str),
            "resources/read" => params.get("uri").and_then(Value::as_str),
            _ => None,
        };
        if let Some(n) = name {
            req = req.header("mcp-name", name_header(n));
        }
    }
    let resp = req.body(msg.to_string()).send().await.context("hub unreachable")?;
    let status = resp.status();
    if method == "initialize" {
        if let Some(s) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
            *shared.session.lock() = Some(s.to_owned());
        }
    }
    if status == reqwest::StatusCode::ACCEPTED {
        return Ok(());
    }
    if status == reqwest::StatusCode::UNAUTHORIZED {
        anyhow::bail!("the hub rejected the token (401): create one under Settings → AI & MCP");
    }
    let is_sse = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|c| c.starts_with("text/event-stream"));
    if is_sse {
        pump_sse(resp, tx).await?;
    } else {
        let body = resp.text().await?;
        if let Ok(v) = serde_json::from_str::<Value>(&body) {
            if method == "initialize" {
                if let Some(pv) = v.get("result").and_then(|r| r.get("protocolVersion")).and_then(Value::as_str) {
                    *shared.version.lock() = Some(pv.to_owned());
                }
            }
            let _ = tx.send(v.to_string());
        } else if msg.get("id").is_some() && !method.is_empty() {
            anyhow::bail!("HTTP {status}: {}", body.chars().take(200).collect::<String>());
        }
    }
    // Legacy session established: open the notification stream once.
    if method == "notifications/initialized" {
        let start = {
            let mut s = shared.stream_started.lock();
            let go = !*s && shared.session.lock().is_some();
            *s = true;
            go
        };
        if start {
            let (client, endpoint, token, tx, shared) = (client.clone(), endpoint.to_owned(), token.to_owned(), tx.clone(), shared.clone());
            tokio::spawn(async move {
                loop {
                    let Some(sid) = shared.session.lock().clone() else { break };
                    let mut r = client.get(&endpoint).bearer_auth(&token).header("accept", "text/event-stream").header("mcp-session-id", sid);
                    if let Some(v) = shared.version.lock().clone() {
                        r = r.header("mcp-protocol-version", v);
                    }
                    match r.send().await {
                        Ok(resp) if resp.status().is_success() => {
                            let _ = pump_sse(resp, &tx).await;
                        }
                        Ok(resp) if resp.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED || resp.status() == reqwest::StatusCode::NOT_FOUND => break,
                        _ => {}
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                }
            });
        }
    }
    Ok(())
}

/// Forward every SSE `data:` event as one stdout line.
async fn pump_sse(resp: reqwest::Response, tx: &mpsc::UnboundedSender<String>) -> Result<()> {
    use futures::StreamExt;
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut data = String::new();
    while let Some(chunk) = stream.next().await {
        buf.push_str(&String::from_utf8_lossy(&chunk?));
        while let Some(i) = buf.find('\n') {
            let line = buf[..i].trim_end_matches('\r').to_owned();
            buf.drain(..=i);
            if line.is_empty() {
                if !data.is_empty() {
                    let _ = tx.send(std::mem::take(&mut data));
                }
            } else if let Some(d) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(d.strip_prefix(' ').unwrap_or(d));
            }
        }
    }
    if !data.is_empty() {
        let _ = tx.send(data);
    }
    Ok(())
}

/// Markdown table of the static tools (`alfred mcp --list-tools`, docs).
pub fn list_tools_markdown() -> String {
    let mut s = String::from("| Tool | Scope | Description |\n|---|---|---|\n");
    for (name, level, _title, desc) in crate::ai::tools::Toolbox::catalog() {
        s.push_str(&format!("| `{name}` | {} | {} |\n", level.as_str(), desc.replace('|', "\\|")));
    }
    s.push_str("| `svc_<domain>[_<service>]` | control | Typed service tools generated from the hub's services (per service when few, else per domain). |\n");
    s
}
