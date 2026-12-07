//! Serves the web UI: embedded at build time (feature `embed-ui`), or from a
//! directory. Unknown non-API paths fall back to index.html (SPA).

use axum::body::Body;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use std::convert::Infallible;
use std::path::PathBuf;

#[cfg(feature = "embed-ui")]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../ui/dist"]
struct Assets;

pub fn service(dir: Option<String>) -> axum::routing::MethodRouter {
    axum::routing::get(move |uri: Uri| {
        let dir = dir.clone().map(PathBuf::from);
        async move { Ok::<_, Infallible>(serve(uri, dir).await) }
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

async fn serve(uri: Uri, dir: Option<PathBuf>) -> Response {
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
    if let Some(d) = dir {
        let p = d.join(path);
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
    embedded(path)
}

#[cfg(feature = "embed-ui")]
fn embedded(path: &str) -> Response {
    if let Some(f) = Assets::get(path) {
        return file_response(path, path, f.data.into_owned());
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
fn embedded(_path: &str) -> Response {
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

#[cfg(test)]
mod tests {
    use super::spa_fallback;

    #[test]
    fn fallback_only_for_routes() {
        assert!(spa_fallback("automations/edit/x"));
        assert!(!spa_fallback("index.html"));
        assert!(!spa_fallback("assets/index-abc.js"));
        assert!(!spa_fallback("icon-192.png"));
        assert!(!spa_fallback("assets/sub"));
    }
}
