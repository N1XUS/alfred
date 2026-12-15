//! v2 eventstream (SSE): parser, light updates and the long-lived connection.

use super::*;

/// Split one SSE stream into `data:` payloads (one per event).
#[derive(Default)]
pub struct SseParser {
    buf: String,
    data: String,
}

impl SseParser {
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.buf.push_str(chunk);
        let mut out = vec![];
        while let Some(i) = self.buf.find('\n') {
            let line = self.buf[..i].trim_end_matches('\r').to_owned();
            self.buf.drain(..=i);
            if line.is_empty() {
                if !self.data.is_empty() {
                    out.push(std::mem::take(&mut self.data));
                }
            } else if let Some(d) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(d.strip_prefix(' ').unwrap_or(d));
            }
        }
        // Guard against a peer that never ends a line.
        if self.buf.len() > 1 << 20 {
            self.buf.clear();
        }
        out
    }
}

/// Light objects from one eventstream `data:` payload (`[{type: update, data: [...]}]`).
pub fn event_light_updates(payload: &str) -> Vec<Value> {
    let Ok(v) = serde_json::from_str::<Value>(payload) else { return vec![] };
    v.as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["type"].as_str() == Some("update"))
        .flat_map(|e| e["data"].as_array().cloned().unwrap_or_default())
        .filter(|d| d["type"].as_str() == Some("light") && d["id"].is_string())
        .collect()
}

impl Bridge {
    /// Merge a v2 light object (eventstream update or a sent body) into the
    /// cache and refresh the entity's gradient attributes when they changed.
    pub(super) fn apply_v2_update(&self, hub: &Hub, rid: &str, upd: &Value) {
        let changed = {
            let mut g = self.v2.lock();
            let Some(m) = g.as_mut() else { return };
            let Some((lid, v)) = m.iter_mut().find(|(_, v)| v.id == rid) else { return };
            v.merge_gradient(upd).then(|| (lid.clone(), v.clone()))
        };
        let Some((lid, v)) = changed else { return };
        let eid = self.lights.lock().iter().find(|(_, l)| **l == lid).map(|(e, _)| e.clone());
        if let Some(s) = eid.and_then(|e| hub.states.get(&e)) {
            let mut a = s.attributes.clone();
            gradient_attrs(&mut a, &v);
            hub.set_state(&s.entity_id, &s.state, a, Context::new());
        }
    }

    /// Follow the v2 eventstream until it ends or fails.
    pub(super) async fn eventstream(&self, hub: &Hub) -> Result<()> {
        use futures::StreamExt;
        let url = format!("{}/eventstream/clip/v2", self.v2_base.trim_end_matches("/clip/v2"));
        let resp = super::super::rest::client(false)
            .get(&url)
            .header("hue-application-key", &self.key)
            .header("accept", "text/event-stream")
            .timeout(EVENTSTREAM_MAX)
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("HTTP {}", resp.status());
        }
        let mut stream = resp.bytes_stream();
        let mut sse = SseParser::default();
        while let Some(chunk) = stream.next().await {
            for payload in sse.push(&String::from_utf8_lossy(&chunk?)) {
                for upd in event_light_updates(&payload) {
                    if let Some(rid) = upd["id"].as_str() {
                        self.apply_v2_update(hub, rid, &upd);
                    }
                }
            }
        }
        Ok(())
    }
}
