//! `image` entities: a still picture that changes now and then (a weather
//! map, a doorbell snapshot, a QR code). HA semantics: state = time the
//! image last changed, `entity_picture` = `/api/image_proxy/<id>?token=…`
//! with a per-entity `access_token` that rotates with each new image.
//!
//! Platforms push bytes ([`set_bytes`]) or a URL ([`set_url`]); the proxy
//! serves the bytes or fetches the URL on demand (image types only).

use anyhow::{anyhow, bail, Result};
use dashmap::DashMap;
use once_cell::sync::Lazy;
use serde_json::{json, Value};
use std::time::Duration;

/// Largest image the hub keeps or relays.
pub const MAX_BYTES: usize = 10 * 1024 * 1024;

#[derive(Clone)]
enum Data {
    Bytes { content_type: String, bytes: axum::body::Bytes },
    Url(String),
}

#[derive(Clone)]
struct Entry {
    token: String,
    data: Data,
}

static IMAGES: Lazy<DashMap<String, Entry>> = Lazy::new(DashMap::new);

fn new_token() -> String {
    use rand::RngCore;
    let mut b = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

fn put(entity_id: &str, data: Data) -> String {
    let token = new_token();
    IMAGES.insert(entity_id.to_owned(), Entry { token: token.clone(), data });
    token
}

/// Store raw image bytes; returns the attributes to merge into the entity.
pub fn set_bytes(entity_id: &str, content_type: &str, bytes: impl Into<axum::body::Bytes>) -> Result<serde_json::Map<String, Value>> {
    let bytes = bytes.into();
    if bytes.len() > MAX_BYTES {
        bail!("image larger than {} MB", MAX_BYTES / 1024 / 1024);
    }
    let token = put(entity_id, Data::Bytes { content_type: content_type.to_owned(), bytes });
    Ok(attrs(entity_id, &token))
}

/// Point the entity at a URL (http/https only); returns its attributes.
pub fn set_url(entity_id: &str, url: &str) -> Result<serde_json::Map<String, Value>> {
    let u = url::Url::parse(url.trim()).map_err(|e| anyhow!("invalid image url: {e}"))?;
    if !matches!(u.scheme(), "http" | "https") {
        bail!("image url must be http(s)");
    }
    let token = put(entity_id, Data::Url(u.to_string()));
    Ok(attrs(entity_id, &token))
}

fn attrs(entity_id: &str, token: &str) -> serde_json::Map<String, Value> {
    let mut a = serde_json::Map::new();
    a.insert("access_token".into(), json!(token));
    a.insert("entity_picture".into(), json!(format!("/api/image_proxy/{entity_id}?token={token}")));
    a
}

pub fn remove(entity_id: &str) {
    IMAGES.remove(entity_id);
}

pub fn exists(entity_id: &str) -> bool {
    IMAGES.contains_key(entity_id)
}

pub fn token_valid(entity_id: &str, token: &str) -> bool {
    IMAGES.get(entity_id).is_some_and(|e| !token.is_empty() && constant_eq(e.token.as_bytes(), token.as_bytes()))
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Current image: `(content_type, bytes)`.
pub async fn fetch(entity_id: &str) -> Result<(String, axum::body::Bytes)> {
    let data = IMAGES.get(entity_id).map(|e| e.data.clone()).ok_or_else(|| anyhow!("no image yet"))?;
    match data {
        Data::Bytes { content_type, bytes } => Ok((content_type, bytes)),
        Data::Url(url) => {
            // Device-supplied URL (MQTT discovery…): never the hub itself or link-local
            // / cloud-metadata addresses, also not via DNS or redirects.
            let u = url::Url::parse(&url)?;
            if crate::integrations::rest::url_blocked(&u) {
                bail!("image url points at a blocked address");
            }
            let mut resp = crate::integrations::rest::guarded_client(true)
                .get(u)
                .timeout(Duration::from_secs(10))
                .send()
                .await
                .map_err(|e| anyhow!("fetching image: {}", crate::integrations::rest::error_chain(&e.without_url())))?
                .error_for_status()
                .map_err(|e| anyhow!("fetching image: {}", e.without_url()))?;
            let ct = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("image/jpeg").to_owned();
            let mut buf = Vec::new();
            while let Some(chunk) = resp.chunk().await? {
                buf.extend_from_slice(&chunk);
                if buf.len() > MAX_BYTES {
                    bail!("image larger than {} MB", MAX_BYTES / 1024 / 1024);
                }
            }
            Ok((ct, buf.into()))
        }
    }
}

/// Minimal PNG encoder (8-bit RGB) for test pictures.
#[cfg(test)]
pub fn encode_png_rgb(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    use std::io::Write;
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut h = crc32fast::Hasher::new();
        h.update(kind);
        h.update(data);
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&h.finalize().to_be_bytes());
    }
    let mut raw = Vec::with_capacity(((width * 3 + 1) * height) as usize);
    for y in 0..height {
        raw.push(0); // filter: none
        for x in 0..width {
            raw.extend_from_slice(&pixel(x, y));
        }
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = z.write_all(&raw);
    let idat = z.finish().unwrap_or_default();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bytes_and_tokens() {
        let a = set_bytes("image.test_bytes", "image/png", vec![1u8, 2, 3]).unwrap();
        let t = a["access_token"].as_str().unwrap().to_owned();
        assert!(a["entity_picture"].as_str().unwrap().ends_with(&t));
        assert!(token_valid("image.test_bytes", &t));
        assert!(!token_valid("image.test_bytes", "nope"));
        assert_eq!(fetch("image.test_bytes").await.unwrap(), ("image/png".to_owned(), axum::body::Bytes::from_static(&[1, 2, 3])));
        let b = set_bytes("image.test_bytes", "image/png", vec![4u8]).unwrap();
        assert!(!token_valid("image.test_bytes", &t), "token rotates with the image");
        assert!(token_valid("image.test_bytes", b["access_token"].as_str().unwrap()));
        assert!(set_url("image.test_url", "file:///etc/passwd").is_err());
        assert!(set_url("image.test_url", "https://example.com/map.png").is_ok());
        remove("image.test_bytes");
        let png = encode_png_rgb(2, 2, |x, y| [x as u8 * 255, y as u8 * 255, 0]);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n") && png.ends_with(&[0xAE, 0x42, 0x60, 0x82]), "IEND crc");
        assert!(fetch("image.test_bytes").await.is_err());
    }

    /// Device-supplied image URLs cannot make the hub fetch itself or link-local /
    /// cloud-metadata addresses (SSRF), by literal or by name.
    #[tokio::test]
    async fn image_urls_cannot_reach_the_hub_or_metadata() {
        let srv = crate::testkit::serve_url(axum::Router::new().route("/x.png", axum::routing::get(|| async { "secret" }))).await;
        for url in [
            format!("{srv}/x.png"),
            "http://169.254.169.254/latest/meta-data/".into(),
            "http://[::1]:9/x".into(),
            format!("{}/x.png", srv.replace("127.0.0.1", "localhost")),
        ] {
            set_url("image.test_ssrf", &url).unwrap();
            let e = fetch("image.test_ssrf").await.unwrap_err();
            assert!(!e.to_string().contains("secret"), "{url}: {e}");
            let m = e.to_string();
            assert!(m.contains("blocked") || m.contains("loopback"), "{url}: {m}");
        }
        remove("image.test_ssrf");
    }
}
