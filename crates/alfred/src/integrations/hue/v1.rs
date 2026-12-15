//! API v1 client (`http://<host>/api/<user>`): the bridge handle, GET / PUT
//! and the v1 error shape.

use super::*;

/// Hue API errors come back as HTTP 200 with `[{"error": {...}}]`.
pub(super) fn api_error(v: &Value) -> Option<String> {
    v.as_array()?.iter().find_map(|i| i.get("error")?.get("description")?.as_str().map(str::to_owned))
}

pub(super) struct Bridge {
    /// `http://<host>/api/<user>`
    pub(super) base: String,
    /// `https://<host>/clip/v2` (overridable in tests)
    pub(super) v2_base: String,
    pub(super) key: String,
    /// entity id → v1 light id
    pub(super) lights: Mutex<HashMap<String, String>>,
    /// v1 light id → v2 data; `None` = API v2 not available.
    pub(super) v2: Mutex<Option<HashMap<String, V2Light>>>,
    /// scene entity id → scene
    pub(super) scenes: Mutex<HashMap<String, HueScene>>,
}

impl Bridge {
    pub(super) async fn get_v1(&self, path: &str) -> Result<Value> {
        let (status, body) = super::super::rest::request("GET", &format!("{}/{path}", self.base), &[], None, true, Some(TIMEOUT)).await?;
        if status != 200 {
            bail!("HTTP {status}");
        }
        let v: Value = serde_json::from_str(&body).map_err(|e| anyhow!("bridge returned invalid JSON: {e}"))?;
        if let Some(e) = api_error(&v) {
            bail!("bridge: {e}");
        }
        Ok(v)
    }

    pub(super) async fn get_lights(&self) -> Result<Map<String, Value>> {
        self.get_v1("lights").await?.as_object().cloned().ok_or_else(|| anyhow!("unexpected bridge response"))
    }

    pub(super) async fn put_v1(&self, path: &str, body: &Value) -> Result<()> {
        let url = format!("{}/{path}", self.base);
        let (status, resp) = super::super::rest::request("PUT", &url, &[], Some(body.to_string()), true, Some(TIMEOUT)).await?;
        if status != 200 {
            bail!("Hue bridge HTTP {status}");
        }
        if let Some(e) = api_error(&serde_json::from_str(&resp).unwrap_or(Value::Null)) {
            bail!("Hue bridge: {e}");
        }
        Ok(())
    }
}
