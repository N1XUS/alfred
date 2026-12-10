//! Serves the web UI: embedded at build time (feature `embed-ui`), or from a
//! directory. Unknown non-API paths fall back to index.html (SPA).
//!
//! Language catalogs (`assets/i18n-<locale>-<hash>.json`, docs/i18n.md) exist only as
//! `….json.gz`: served gzip-encoded as is, or inflated for a client that does not accept
//! gzip. They stay compressed in the binary; every other file is served as before.

use axum::body::Body;
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use std::convert::Infallible;
use std::path::PathBuf;

#[cfg(feature = "embed-ui")]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../ui/dist"]
struct Assets;

pub fn service(dir: Option<String>) -> axum::routing::MethodRouter {
    axum::routing::get(move |uri: Uri, headers: HeaderMap| {
        let dir = dir.clone().map(PathBuf::from);
        async move { Ok::<_, Infallible>(serve(uri, &headers, dir).await) }
    })
}

fn cache_header(path: &str) -> &'static str {
    // Hashed assets are immutable; the shell and service worker must revalidate.
    if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

/// SPA routes fall back to index.html; missing files (hashed chunks after an
/// update, icons, …) must 404 so the browser never caches HTML as a script.
fn spa_fallback(path: &str) -> bool {
    !path.starts_with("assets/") && !path.rsplit('/').next().unwrap_or("").contains('.')
}

fn missing() -> Response {
    (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")], "not found").into_response()
}

/// Only the language catalogs are served from `.gz` (the rest of dist/ is embedded as is).
fn is_catalog(path: &str) -> bool {
    path.starts_with("assets/i18n-") && path.ends_with(".json")
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers.get_all(header::ACCEPT_ENCODING).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).any(|e| {
        let mut it = e.split(';');
        it.next().is_some_and(|n| n.trim().eq_ignore_ascii_case("gzip")) && !it.any(|q| q.trim().replace(' ', "") == "q=0")
    })
}

async fn serve(uri: Uri, headers: &HeaderMap, dir: Option<PathBuf>) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    // Relay serves us under /h/<id>/; the UI uses relative URLs so the prefix
    // is only ever seen in the browser, never here.
    let path = if path.is_empty() { "index.html" } else { path };
    if path.contains("..") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let gzip = accepts_gzip(headers);
    if let Some(d) = dir {
        let p = d.join(path);
        let gz = d.join(format!("{path}.gz"));
        if is_catalog(path) && !p.is_file() && gz.is_file() {
            return match tokio::fs::read(&gz).await {
                Ok(bytes) => gz_response(path, bytes, gzip),
                Err(_) => missing(),
            };
        }
        let (p, path) = if p.is_file() {
            (p, path)
        } else if spa_fallback(path) {
            (d.join("index.html"), "index.html")
        } else {
            return missing();
        };
        return match tokio::fs::read(&p).await {
            Ok(bytes) => file_response(&p.to_string_lossy(), path, bytes),
            Err(_) => (StatusCode::NOT_FOUND, "UI not built (run `npm run build` in ui/)").into_response(),
        };
    }
    embedded(path, gzip)
}

#[cfg(feature = "embed-ui")]
fn embedded(path: &str, gzip: bool) -> Response {
    if let Some(f) = Assets::get(path) {
        return file_response(path, path, f.data.into_owned());
    }
    if let Some(f) = Assets::get(&format!("{path}.gz")).filter(|_| is_catalog(path)) {
        return gz_response(path, f.data.into_owned(), gzip);
    }
    if !spa_fallback(path) {
        return missing();
    }
    match Assets::get("index.html") {
        Some(f) => file_response("index.html", "index.html", f.data.into_owned()),
        None => (StatusCode::NOT_FOUND, "UI not embedded in this build").into_response(),
    }
}

#[cfg(not(feature = "embed-ui"))]
fn embedded(_path: &str, _gzip: bool) -> Response {
    (StatusCode::NOT_FOUND, "UI not embedded; set ui_dir in alfred.toml").into_response()
}

fn file_response(name: &str, path: &str, bytes: Vec<u8>) -> Response {
    let mime = mime_guess::from_path(name).first_or_octet_stream();
    Response::builder()
        .header(header::CONTENT_TYPE, mime.as_ref())
        .header(header::CACHE_CONTROL, cache_header(path))
        .header("x-content-type-options", "nosniff")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// A precompressed file: sent as is (`Content-Encoding: gzip`) or inflated for old clients.
fn gz_response(path: &str, gz: Vec<u8>, gzip: bool) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let mut b = Response::builder()
        .header(header::CONTENT_TYPE, mime.as_ref())
        .header(header::CACHE_CONTROL, cache_header(path))
        .header(header::VARY, "accept-encoding")
        .header("x-content-type-options", "nosniff");
    let body = if gzip {
        b = b.header(header::CONTENT_ENCODING, "gzip");
        gz
    } else {
        use std::io::Read;
        let mut out = Vec::new();
        if flate2::read::GzDecoder::new(gz.as_slice()).read_to_end(&mut out).is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        out
    };
    b.body(Body::from(body)).unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    async fn body(r: Response) -> Vec<u8> {
        axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()
    }

    #[tokio::test]
    async fn serves_precompressed_catalogs() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("assets")).unwrap();
        let json = br#"{"shell.nav.home":"Home"}"#;
        std::fs::write(d.path().join("assets/i18n-uk-abc123.json.gz"), gz(json)).unwrap();
        let uri: Uri = "/assets/i18n-uk-abc123.json".parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT_ENCODING, "br, gzip;q=0.8".parse().unwrap());
        let r = serve(uri.clone(), &h, Some(d.path().to_path_buf())).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(r.headers()[header::CONTENT_TYPE], "application/json");
        assert!(r.headers()[header::CACHE_CONTROL].to_str().unwrap().contains("immutable"));
        assert_eq!(body(r).await, gz(json));
        // No gzip (or gzip;q=0): inflated on the hub.
        h.insert(header::ACCEPT_ENCODING, "gzip;q=0, identity".parse().unwrap());
        let r = serve(uri.clone(), &h, Some(d.path().to_path_buf())).await;
        assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(body(r).await, json);
        // Unknown catalogs 404 (never the SPA shell).
        let r = serve("/assets/i18n-xx-000.json".parse().unwrap(), &HeaderMap::new(), Some(d.path().to_path_buf())).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn fallback_only_for_routes() {
        assert!(spa_fallback("automations/edit/x"));
        assert!(!spa_fallback("index.html"));
        assert!(!spa_fallback("assets/index-abc.js"));
        assert!(!spa_fallback("icon-192.png"));
        assert!(!spa_fallback("assets/sub"));
    }
}
