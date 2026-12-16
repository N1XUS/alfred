//! Streaming uploads (#52): a request body goes to a temp file chunk by chunk with a size cap
//! and its SHA-256 computed on the way, so a large upload (backup, hub build) never sits in RAM
//! (the hub runs on a 1 GiB Pi 2).

use super::MsgApiError;
use axum::body::Body;
use axum::http::StatusCode;
use futures::StreamExt as _;
use sha2::Digest as _;
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt as _;

/// A body written to disk. The temp file is removed on drop unless it was moved away.
pub struct Upload {
    pub path: PathBuf,
    pub len: u64,
    /// Hex SHA-256 of the whole body.
    pub sha256: String,
}

impl Drop for Upload {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Stream `body` into `path` (created or truncated), at most `max` bytes. Over the cap →
/// 413 with `too_large`; the partial file is removed on any error.
pub async fn to_file(body: Body, path: &Path, max: u64, too_large: crate::i18n::Msg) -> Result<Upload, MsgApiError> {
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(io_err)?;
    }
    let mut up = Upload { path: path.to_owned(), len: 0, sha256: String::new() };
    let mut file = tokio::fs::File::create(path).await.map_err(io_err)?;
    let mut hash = sha2::Sha256::new();
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| MsgApiError(StatusCode::BAD_REQUEST, anyhow::anyhow!("upload interrupted: {e}")))?;
        up.len += chunk.len() as u64;
        if up.len > max {
            return Err(MsgApiError::msg(StatusCode::PAYLOAD_TOO_LARGE, too_large));
        }
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(io_err)?;
    }
    file.sync_all().await.map_err(io_err)?;
    up.sha256 = hex::encode(hash.finalize());
    Ok(up)
}

fn io_err(e: std::io::Error) -> MsgApiError {
    MsgApiError(StatusCode::INTERNAL_SERVER_ERROR, anyhow::anyhow!("saving the upload: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Msg;

    fn chunked(parts: Vec<Vec<u8>>) -> Body {
        Body::from_stream(futures::stream::iter(parts.into_iter().map(Ok::<_, std::io::Error>)))
    }

    #[tokio::test]
    async fn streams_to_disk_with_hash_and_cap() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub/x.part");
        let Ok(up) = to_file(chunked(vec![b"hello ".to_vec(), b"world".to_vec()]), &p, 11, Msg::new("update.error.too_large").p("mb", 0)).await else {
            panic!("upload failed")
        };
        assert_eq!((up.len, std::fs::read(&p).unwrap()), (11, b"hello world".to_vec()));
        assert_eq!(up.sha256, hex::encode(sha2::Sha256::digest(b"hello world")));
        drop(up);
        assert!(!p.exists(), "temp file removed on drop");
        // One byte over the cap: 413, nothing left behind.
        let e = to_file(chunked(vec![vec![1; 8], vec![2; 4]]), &p, 11, Msg::new("update.error.too_large").p("mb", 0)).await.err().unwrap();
        assert_eq!(e.0, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(crate::i18n::msg_of(&e.1).unwrap().key, "update.error.too_large");
        assert!(!p.exists());
    }
}
