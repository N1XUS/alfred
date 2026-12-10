//! Serves the web UI: embedded at build time (feature `embed-ui`), or from a
//! directory. Unknown non-API paths fall back to index.html (SPA).
//!
//! Text assets are precompressed at UI build time (`ui/scripts/precompress.mjs`): every
//! `x.js` / `.css` / `.json` / `.svg` / … has `x.js.br` (brotli 11) and `x.js.gz` (gzip 9)
//! next to it; language catalogs (docs/i18n.md) exist only as `….json.gz` + `….json.br`.
//! The embedded build ships only the compressed forms of those (see `Assets`), so the hub
//! never compresses anything: a browser gets the `.br` (it advertises br on HTTPS) or the
//! `.gz` (plain HTTP) bytes straight from the binary. A client that accepts neither gets the
//! `.gz` inflated on the fly (rare). From `ui_dir` the raw file is served when present.
//! Images are stored and served as is.

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use std::convert::Infallible;
use std::path::PathBuf;

/// Raw text files are left out: only their `.br` / `.gz` siblings are embedded (the extension
/// list matches `TEXT` in ui/scripts/precompress.mjs). index.html stays raw as well: it is
/// tiny, and build.rs writes a raw placeholder when the UI has not been built.
#[cfg(feature = "embed-ui")]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../ui/dist"]
#[exclude = "*.js"]
#[exclude = "*.mjs"]
#[exclude = "*.css"]
#[exclude = "*.json"]
#[exclude = "*.svg"]
#[exclude = "*.webmanifest"]
#[exclude = "*.txt"]
#[exclude = "*.map"]
#[exclude = "*.xml"]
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

/// Files the UI build precompresses (their response depends on Accept-Encoding → `Vary`).
fn compressible(path: &str) -> bool {
    const EXT: [&str; 11] = ["js", "mjs", "css", "html", "json", "svg", "webmanifest", "txt", "map", "xml", "htm"];
    path.rsplit_once('.').is_some_and(|(_, ext)| EXT.contains(&ext))
}

/// Which of br / gzip the client accepts (`q=0` refuses; `*` covers the unnamed ones).
fn accepted(headers: &HeaderMap) -> (bool, bool) {
    let (mut br, mut gzip, mut star) = (None, None, None);
    for item in headers.get_all(header::ACCEPT_ENCODING).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')) {
        let mut parts = item.split(';');
        let name = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        let q = parts
            .filter_map(|p| p.trim().strip_prefix("q=").or_else(|| p.trim().strip_prefix("Q=")))
            .find_map(|q| q.trim().parse::<f32>().ok())
            .unwrap_or(1.0);
        match name.as_str() {
            "br" => br = Some(q),
            "gzip" | "x-gzip" => gzip = Some(q),
            "*" => star = Some(q),
            _ => {}
        }
    }
    let ok = |q: Option<f32>| q.or(star).is_some_and(|q| q > 0.0);
    (ok(br), ok(gzip))
}

/// One stored file: its bytes and a validator that changes when they do.
struct Stored {
    bytes: Bytes,
    tag: String,
}

enum Source {
    Dir(PathBuf),
    #[cfg(feature = "embed-ui")]
    Embedded,
}

impl Source {
    async fn get(&self, name: &str) -> Option<Stored> {
        match self {
            Source::Dir(d) => {
                let p = d.join(name);
                let meta = tokio::fs::metadata(&p).await.ok().filter(|m| m.is_file())?;
                let bytes = tokio::fs::read(&p).await.ok()?;
                let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
                Some(Stored { tag: format!("{:x}-{mtime:x}", bytes.len()), bytes: bytes.into() })
            }
            #[cfg(feature = "embed-ui")]
            Source::Embedded => {
                let f = Assets::get(name)?;
                let tag = hex::encode(&f.metadata.sha256_hash()[..12]);
                // Release builds borrow the bytes from the binary: no copy per request.
                let bytes = match f.data {
                    std::borrow::Cow::Borrowed(b) => Bytes::from_static(b),
                    std::borrow::Cow::Owned(v) => Bytes::from(v),
                };
                Some(Stored { bytes, tag })
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Encoding {
    Br,
    Gzip,
    Identity,
    /// Only a `.gz` is stored and the client refuses gzip: inflate here.
    Inflate,
}

/// The best stored form of `name` for this client: br, gzip, raw, else the gzip inflated.
async fn pick(src: &Source, name: &str, br: bool, gzip: bool) -> Option<(Stored, Encoding)> {
    if compressible(name) {
        if br {
            if let Some(s) = src.get(&format!("{name}.br")).await {
                return Some((s, Encoding::Br));
            }
        }
        if gzip {
            if let Some(s) = src.get(&format!("{name}.gz")).await {
                return Some((s, Encoding::Gzip));
            }
        }
    }
    if let Some(s) = src.get(name).await {
        return Some((s, Encoding::Identity));
    }
    if compressible(name) {
        if let Some(s) = src.get(&format!("{name}.gz")).await {
            return Some((s, Encoding::Inflate));
        }
    }
    None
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
    let src = match dir {
        Some(d) => Source::Dir(d),
        None => {
            #[cfg(feature = "embed-ui")]
            {
                Source::Embedded
            }
            #[cfg(not(feature = "embed-ui"))]
            return (StatusCode::NOT_FOUND, "UI not embedded; set ui_dir in alfred.toml").into_response();
        }
    };
    let (br, gzip) = accepted(headers);
    let (name, found) = match pick(&src, path, br, gzip).await {
        Some(f) => (path, f),
        None if spa_fallback(path) => match pick(&src, "index.html", br, gzip).await {
            Some(f) => ("index.html", f),
            None => return (StatusCode::NOT_FOUND, "UI not built (run `npm run build` in ui/)").into_response(),
        },
        None => return missing(),
    };
    respond(name, found, headers)
}

fn respond(name: &str, (stored, enc): (Stored, Encoding), req: &HeaderMap) -> Response {
    let suffix = match enc {
        Encoding::Br => "br",
        Encoding::Gzip => "gz",
        Encoding::Identity => "id",
        Encoding::Inflate => "inflated",
    };
    let etag = format!("\"{}-{suffix}\"", stored.tag);
    let mime = mime_guess::from_path(name).first_or_octet_stream();
    let mut h = HeaderMap::new();
    let mut set = |k: header::HeaderName, v: &str| {
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    set(header::CACHE_CONTROL, cache_header(name));
    set(header::ETAG, &etag);
    if compressible(name) {
        set(header::VARY, "accept-encoding");
    }
    let fresh = req
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|t| t.trim() == "*" || t.trim().trim_start_matches("W/") == etag);
    if fresh {
        return (StatusCode::NOT_MODIFIED, h).into_response();
    }
    set(header::CONTENT_TYPE, mime.as_ref());
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    let body = match enc {
        Encoding::Br => {
            set(header::CONTENT_ENCODING, "br");
            stored.bytes
        }
        Encoding::Gzip => {
            set(header::CONTENT_ENCODING, "gzip");
            stored.bytes
        }
        Encoding::Identity => stored.bytes,
        Encoding::Inflate => {
            use std::io::Read;
            let mut out = Vec::new();
            if flate2::read::GzDecoder::new(&stored.bytes[..]).read_to_end(&mut out).is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            out.into()
        }
    };
    (h, Body::from(body)).into_response()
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

    fn accept(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT_ENCODING, v.parse().unwrap());
        h
    }

    async fn get(d: &tempfile::TempDir, path: &str, h: &HeaderMap) -> Response {
        serve(path.parse().unwrap(), h, Some(d.path().to_path_buf())).await
    }

    /// A dist/ laid out like the embedded build: text only as `.br` + `.gz`, images raw.
    fn dist() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, b: &[u8]| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        };
        w("assets/index-abc.js.br", b"BR-JS");
        w("assets/index-abc.js.gz", &gz(b"console.log(1)"));
        w("index.html.br", b"BR-HTML");
        w("index.html.gz", &gz(b"<!doctype html>"));
        w("sw.js.br", b"BR-SW");
        w("sw.js.gz", &gz(b"self.x=1"));
        w("weather/sunny-day.webp", b"RIFF....WEBP");
        w("assets/i18n-uk-abc123.json.gz", &gz(br#"{"shell.nav.home":"Home"}"#));
        d
    }

    #[test]
    fn parses_accept_encoding() {
        assert_eq!(accepted(&accept("gzip, deflate, br, zstd")), (true, true));
        assert_eq!(accepted(&accept("gzip, deflate")), (false, true));
        assert_eq!(accepted(&accept("br;q=0, gzip;q=0.5")), (false, true));
        assert_eq!(accepted(&accept("gzip;q=0, identity")), (false, false));
        assert_eq!(accepted(&accept("*")), (true, true));
        assert_eq!(accepted(&accept("*;q=0, br")), (true, false));
        assert_eq!(accepted(&HeaderMap::new()), (false, false));
    }

    #[tokio::test]
    async fn negotiates_br_gzip_identity() {
        let d = dist();
        // Modern browser over HTTPS: brotli, as stored.
        let r = get(&d, "/assets/index-abc.js", &accept("gzip, deflate, br")).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "br");
        assert_eq!(r.headers()[header::VARY], "accept-encoding");
        assert_eq!(r.headers()[header::CONTENT_TYPE], "text/javascript");
        assert!(r.headers()[header::CACHE_CONTROL].to_str().unwrap().contains("immutable"));
        assert_eq!(body(r).await, b"BR-JS");
        // Plain HTTP (no br advertised): gzip, as stored.
        let r = get(&d, "/assets/index-abc.js", &accept("gzip, deflate")).await;
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(r.headers()[header::VARY], "accept-encoding");
        assert_eq!(body(r).await, gz(b"console.log(1)"));
        // Neither: inflated on the hub.
        let r = get(&d, "/assets/index-abc.js", &HeaderMap::new()).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(r.headers()[header::VARY], "accept-encoding");
        assert_eq!(body(r).await, b"console.log(1)");
        // Raw file present (ui_dir after `npm run build`): served as is to such a client.
        std::fs::write(d.path().join("assets/index-abc.js"), b"RAW").unwrap();
        let r = get(&d, "/assets/index-abc.js", &accept("identity")).await;
        assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(body(r).await, b"RAW");
    }

    #[tokio::test]
    async fn index_and_service_worker_revalidate() {
        let d = dist();
        for path in ["/", "/index.html", "/automations/edit/x"] {
            let r = get(&d, path, &accept("br, gzip")).await;
            assert_eq!(r.status(), StatusCode::OK, "{path}");
            assert_eq!(r.headers()[header::CONTENT_TYPE], "text/html", "{path}");
            assert_eq!(r.headers()[header::CONTENT_ENCODING], "br");
            assert_eq!(r.headers()[header::CACHE_CONTROL], "no-cache");
            assert_eq!(body(r).await, b"BR-HTML");
        }
        let r = get(&d, "/index.html", &HeaderMap::new()).await;
        assert_eq!(body(r).await, b"<!doctype html>");
        let r = get(&d, "/sw.js", &accept("gzip")).await;
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-cache");
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "gzip");
        // ETag per stored form: a revalidation of the same form is a 304, another form is not.
        let tag = r.headers()[header::ETAG].clone();
        let mut h = accept("gzip");
        h.insert(header::IF_NONE_MATCH, tag.clone());
        let r = get(&d, "/sw.js", &h).await;
        assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(r.headers()[header::ETAG], tag);
        assert_eq!(r.headers()[header::VARY], "accept-encoding");
        assert!(body(r).await.is_empty());
        h.insert(header::ACCEPT_ENCODING, "br".parse().unwrap());
        let r = get(&d, "/sw.js", &h).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_ne!(r.headers()[header::ETAG], tag);
    }

    #[tokio::test]
    async fn images_served_as_is() {
        let d = dist();
        let r = get(&d, "/weather/sunny-day.webp", &accept("br, gzip")).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_TYPE], "image/webp");
        assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
        assert!(r.headers().get(header::VARY).is_none());
        assert_eq!(body(r).await, b"RIFF....WEBP");
        // Missing files 404 (never the SPA shell).
        assert_eq!(get(&d, "/weather/nope.webp", &HeaderMap::new()).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(get(&d, "/assets/gone-123.js", &accept("br")).await.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn serves_precompressed_catalogs() {
        let d = dist();
        let json = br#"{"shell.nav.home":"Home"}"#;
        let uri = "/assets/i18n-uk-abc123.json";
        // br accepted but only the .gz exists: gzip.
        let r = get(&d, uri, &accept("br, gzip;q=0.8")).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(r.headers()[header::CONTENT_TYPE], "application/json");
        assert!(r.headers()[header::CACHE_CONTROL].to_str().unwrap().contains("immutable"));
        assert_eq!(body(r).await, gz(json));
        std::fs::write(d.path().join("assets/i18n-uk-abc123.json.br"), b"BR-CAT").unwrap();
        let r = get(&d, uri, &accept("br, gzip;q=0.8")).await;
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "br");
        assert_eq!(body(r).await, b"BR-CAT");
        // No gzip (or gzip;q=0): inflated on the hub.
        let r = get(&d, uri, &accept("gzip;q=0, identity")).await;
        assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(body(r).await, json);
        // Unknown catalogs 404 (never the SPA shell).
        assert_eq!(get(&d, "/assets/i18n-xx-000.json", &HeaderMap::new()).await.status(), StatusCode::NOT_FOUND);
    }

    /// The embedded set holds no raw text when the UI is built (only `.br` / `.gz`).
    #[cfg(feature = "embed-ui")]
    #[tokio::test]
    async fn embedded_holds_only_compressed_text() {
        if Assets::get("index.html.gz").is_none() {
            return; // UI not built (placeholder index.html).
        }
        for f in Assets::iter() {
            let ok = !compressible(&f) || f.ends_with(".html") || f.ends_with(".br") || f.ends_with(".gz");
            assert!(ok, "raw text embedded: {f}");
        }
        let r = serve("/".parse().unwrap(), &accept("gzip, br"), None).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_ENCODING], "br");
        let r = serve("/sw.js".parse().unwrap(), &HeaderMap::new(), None).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert!(body(r).await.starts_with(b"//"));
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
