//! One-time import of device ids + local keys from the Tuya IoT Platform
//! (OpenAPI, "Cloud project" credentials). Mirrors tinytuya's `Cloud` class:
//! HMAC-SHA256 request signing, `GET /v1.0/token?grant_type=1`, then either
//! `/v1.0/devices/{id}` → `/v1.0/users/{uid}/devices` (when a device id is
//! given) or `/v1.0/iot-01/associated-users/devices` → paginated
//! `/v1.3/iot-03/devices?source_type=tuyaUser&source_id={uid}`.
//!
//! Local operation never depends on this: imported keys are stored in the
//! config entry.

use super::protocol::hmac_sha256;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;

pub const REGIONS: &[&str] = &["eu", "eu-w", "us", "us-e", "cn", "in", "sg"];

/// OpenAPI base URL for a data-center region (tinytuya `setregion`).
pub fn region_url(region: &str) -> Result<&'static str> {
    Ok(match region.trim().to_lowercase().as_str() {
        "eu" | "central europe" => "https://openapi.tuyaeu.com",
        "eu-w" | "we" => "https://openapi-weaz.tuyaeu.com",
        "us" | "az" => "https://openapi.tuyaus.com",
        "us-e" | "ue" => "https://openapi-ueaz.tuyaus.com",
        "cn" => "https://openapi.tuyacn.com",
        "in" => "https://openapi.tuyain.com",
        "sg" => "https://openapi-sg.iotbing.com",
        r => bail!("unknown Tuya region '{r}' (one of {})", REGIONS.join(", ")),
    })
}

/// Request signature (new algorithm): `HMAC-SHA256(secret, client_id + token + t +
/// METHOD\n + sha256(body)\n + \n + path?query)`, upper-case hex.
pub fn sign(client_id: &str, secret: &str, token: &str, t: u64, method: &str, path: &str, body: &str) -> String {
    let string_to_sign = format!("{method}\n{}\n\n{path}", hex::encode(Sha256::digest(body.as_bytes())));
    let msg = format!("{client_id}{token}{t}{string_to_sign}");
    hex::encode_upper(hmac_sha256(secret.as_bytes(), msg.as_bytes()))
}

/// Path with query parameters sorted by key (as signed).
pub fn path_with_query(path: &str, query: &[(&str, String)]) -> String {
    let mut q: Vec<_> = query.iter().filter(|(_, v)| !v.is_empty()).collect();
    q.sort_by(|a, b| a.0.cmp(b.0));
    if q.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", q.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&"))
    }
}

pub struct Cloud {
    base: String,
    client_id: String,
    secret: String,
    token: String,
}

impl Cloud {
    /// `base`: region URL (or a test server).
    pub async fn login(base: &str, client_id: &str, secret: &str) -> Result<Self> {
        let mut c = Self {
            base: base.trim_end_matches('/').to_owned(),
            client_id: client_id.trim().to_owned(),
            secret: secret.trim().to_owned(),
            token: String::new(),
        };
        let r = c.get("/v1.0/token", &[("grant_type", "1".into())]).await?;
        c.token = r["access_token"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("token response without access_token"))?.to_owned();
        Ok(c)
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let pq = path_with_query(path, query);
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let sig = sign(&self.client_id, &self.secret, &self.token, t, "GET", &pq, "");
        let mut rb = crate::integrations::public_http()
            .get(format!("{}{pq}", self.base))
            .timeout(Duration::from_secs(15))
            .header("client_id", &self.client_id)
            .header("sign", sig)
            .header("t", t.to_string())
            .header("sign_method", "HMAC-SHA256");
        if !self.token.is_empty() {
            rb = rb.header("access_token", &self.token);
        }
        let resp = rb.send().await.map_err(|e| anyhow!("Tuya cloud: {e}"))?;
        let v: Value = resp.json().await.map_err(|e| anyhow!("Tuya cloud: invalid response: {e}"))?;
        if v["success"].as_bool() != Some(true) {
            bail!("Tuya cloud {path}: {} (code {})", v["msg"].as_str().unwrap_or("request failed"), v["code"]);
        }
        Ok(v["result"].clone())
    }

    /// Follow `has_more`/`last_row_key` pagination; items under `list_key`.
    async fn paged(&self, path: &str, base_q: Vec<(&str, String)>, list_keys: &[&str]) -> Result<Vec<Value>> {
        let mut out = vec![];
        let mut last = String::new();
        for _ in 0..100 {
            let mut q = base_q.clone();
            q.push(("last_row_key", last.clone()));
            let r = self.get(path, &q).await?;
            let items = list_keys.iter().find_map(|k| r[*k].as_array()).cloned().or_else(|| r.as_array().cloned()).unwrap_or_default();
            out.extend(items);
            match (r["has_more"].as_bool(), r["last_row_key"].as_str()) {
                (Some(true), Some(k)) if !k.is_empty() && k != last => last = k.to_owned(),
                _ => break,
            }
        }
        Ok(out)
    }

    /// All devices of the linked app account(s).
    pub async fn devices(&self, any_device_id: Option<&str>) -> Result<Vec<Value>> {
        let mut uids: Vec<String> = vec![];
        if let Some(id) = any_device_id.filter(|s| !s.is_empty()) {
            let d = self.get(&format!("/v1.0/devices/{id}"), &[]).await?;
            uids.push(d["uid"].as_str().ok_or_else(|| anyhow!("device {id}: no uid in response"))?.to_owned());
            let mut out = vec![];
            for uid in uids {
                if let Some(a) = self.get(&format!("/v1.0/users/{uid}/devices"), &[]).await?.as_array() {
                    out.extend(a.iter().cloned());
                }
            }
            return Ok(out);
        }
        for u in self.paged("/v1.0/iot-01/associated-users/devices", vec![("size", "50".into())], &["devices", "list"]).await? {
            if let Some(uid) = u["uid"].as_str() {
                if !uids.iter().any(|x| x == uid) {
                    uids.push(uid.to_owned());
                }
            }
        }
        if uids.is_empty() {
            bail!("no app account linked to this cloud project (link your Smart Life account under Devices → Link App Account), or pass cloud_device_id");
        }
        let mut out: Vec<Value> = vec![];
        for uid in uids {
            for d in self
                .paged(
                    "/v1.3/iot-03/devices",
                    vec![("page_size", "75".into()), ("source_type", "tuyaUser".into()), ("source_id", uid.clone())],
                    &["list", "devices"],
                )
                .await?
            {
                if !out.iter().any(|o| o["id"] == d["id"]) {
                    out.push(d);
                }
            }
        }
        Ok(out)
    }

    /// Attach each device's DP schema (`/v1.1/devices/{id}/specifications`) as `_spec`.
    pub async fn attach_specs(&self, devices: &mut [Value]) {
        for d in devices.iter_mut() {
            let Some(id) = d["id"].as_str().map(str::to_owned) else { continue };
            match self.get(&format!("/v1.1/devices/{id}/specifications"), &[]).await {
                Ok(spec) => d["_spec"] = spec,
                Err(e) => tracing::debug!("tuya cloud: no specification for {id}: {e:#}"),
            }
        }
    }
}

/// Suggested alfred device type for a Tuya category code.
pub fn type_for_category(cat: &str) -> &'static str {
    match cat {
        "kg" | "tdq" => "switch",
        "cz" | "pc" => "plug",
        "dj" | "dd" | "xdd" | "fwd" => "light",
        "tgq" | "tgkg" => "dimmer",
        "cl" | "clkg" => "cover",
        "wk" | "wkf" | "kt" => "climate",
        "fs" | "fsd" => "fan",
        "wnykq" => "ir",
        _ => "generic",
    }
}

/// Normalise a cloud device record into our device-option shape.
pub fn to_option(d: &Value) -> Option<Map<String, Value>> {
    let id = d["id"].as_str()?;
    let s = |k: &str| d[k].as_str().filter(|x| !x.is_empty()).map(|x| json!(x));
    let mut m = Map::new();
    m.insert("device_id".into(), json!(id));
    for (dst, src) in [
        ("local_key", "local_key"),
        ("name", "name"),
        ("category", "category"),
        ("product_id", "product_id"),
        ("product_name", "product_name"),
        ("node_id", "node_id"),
        ("uuid", "uuid"),
        ("mac", "mac"),
    ] {
        if let Some(v) = s(src) {
            m.insert(dst.into(), v);
        }
    }
    // Cloud `ip` is the WAN address seen by Tuya; keep for reference only.
    if let Some(v) = s("ip") {
        m.insert("cloud_ip".into(), v);
    }
    if let Some(p) = s("gateway_id").or_else(|| s("parent_id")) {
        m.insert("parent".into(), p);
    }
    if let Some(b) = d["sub"].as_bool() {
        m.insert("sub".into(), json!(b));
    }
    let category = d["category"].as_str().unwrap_or("");
    m.insert("type".into(), json!(type_for_category(category)));
    let dps = super::schema::parse(&d["_spec"]);
    if !dps.is_empty() {
        m.insert("dp_schema".into(), super::schema::compact(&dps));
        if let Some(o) = super::schema::options_from_schema(category, &dps) {
            m.extend(o);
        }
    }
    Some(m)
}
