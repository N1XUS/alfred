//! MJPEG (`multipart/x-mixed-replace`) framing: an incremental parser for
//! upstream streams and the writer side for the stream proxy.

use axum::body::Bytes;

/// Max buffered bytes before the parser gives up on a frame (corrupt stream).
const MAX_FRAME: usize = 8 * 1024 * 1024;

/// Boundary from a `multipart/x-mixed-replace; boundary=...` content type.
pub fn boundary_of(content_type: &str) -> Option<String> {
    let lower = content_type.to_ascii_lowercase();
    if !lower.starts_with("multipart/") {
        return None;
    }
    let i = lower.find("boundary=")?;
    let raw = content_type[i + 9..].split(';').next()?.trim().trim_matches('"');
    let b = raw.trim_start_matches("--");
    (!b.is_empty()).then(|| b.to_owned())
}

/// Incremental multipart parser yielding part bodies (JPEG frames).
pub struct MjpegParser {
    delim: Vec<u8>,
    buf: Vec<u8>,
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() || from > hay.len() - needle.len() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

impl MjpegParser {
    pub fn new(boundary: &str) -> Self {
        Self { delim: format!("--{}", boundary.trim_start_matches("--")).into_bytes(), buf: Vec::new() }
    }

    /// Feed bytes; returns every complete frame.
    pub fn push(&mut self, data: &[u8]) -> Vec<Bytes> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        while let Some(f) = self.next_frame() {
            out.push(f);
        }
        if self.buf.len() > MAX_FRAME {
            self.buf.clear();
        }
        out
    }

    fn next_frame(&mut self) -> Option<Bytes> {
        let start = find(&self.buf, &self.delim, 0)?;
        // Headers end at the first blank line after the delimiter line.
        let hstart = start + self.delim.len();
        let (hend, sep) = match (find(&self.buf, b"\r\n\r\n", hstart), find(&self.buf, b"\n\n", hstart)) {
            (Some(a), Some(b)) if b < a => (b, 2),
            (Some(a), _) => (a, 4),
            (None, Some(b)) => (b, 2),
            (None, None) => return None,
        };
        let headers = String::from_utf8_lossy(&self.buf[hstart..hend]).to_ascii_lowercase();
        let body_start = hend + sep;
        let len = headers
            .lines()
            .find_map(|l| l.trim().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()));
        let (body_end, consumed) = match len {
            // A part claiming more than a frame can be (or an overflowing
            // length) is corrupt: drop its headers and resync on the next
            // delimiter rather than waiting forever or overflowing.
            Some(n) if n > MAX_FRAME || body_start.checked_add(n).is_none() => {
                self.buf.drain(..body_start);
                return self.next_frame();
            }
            Some(n) if self.buf.len() >= body_start + n => (body_start + n, body_start + n),
            Some(_) => return None,
            None => {
                let next = find(&self.buf, &self.delim, body_start)?;
                let mut end = next;
                while end > body_start && matches!(self.buf[end - 1], b'\r' | b'\n') {
                    end -= 1;
                }
                (end, next)
            }
        };
        let frame = Bytes::copy_from_slice(&self.buf[body_start..body_end]);
        self.buf.drain(..consumed);
        Some(frame)
    }
}

/// One part of the proxy's own MJPEG output (boundary `frame`).
pub const OUT_BOUNDARY: &str = "frame";

pub fn part(content_type: &str, body: &[u8]) -> Vec<u8> {
    let mut v = format!("--{OUT_BOUNDARY}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    v.extend_from_slice(body);
    v.extend_from_slice(b"\r\n");
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huge_content_length_is_rejected_not_panicking() {
        let mut p = MjpegParser::new("b");
        let evil = format!("--b\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\nxx", usize::MAX);
        assert!(p.push(evil.as_bytes()).is_empty());
        let big = format!("--b\r\nContent-Length: {}\r\n\r\nxx", MAX_FRAME + 1);
        assert!(p.push(big.as_bytes()).is_empty());
        // The stream resyncs on the next well-formed part.
        let frames = p.push(b"--b\r\nContent-Length: 3\r\n\r\nabc\r\n");
        assert_eq!(frames, vec![Bytes::from_static(b"abc")]);
    }

    #[test]
    fn boundary_header() {
        assert_eq!(boundary_of("multipart/x-mixed-replace; boundary=myboundary").as_deref(), Some("myboundary"));
        assert_eq!(boundary_of("multipart/x-mixed-replace;boundary=\"--frame\"").as_deref(), Some("frame"));
        assert_eq!(boundary_of("image/jpeg"), None);
    }

    #[test]
    fn parses_frames_with_and_without_length_across_chunks() {
        let jpeg1 = b"\xff\xd8one\xff\xd9";
        let jpeg2 = b"\xff\xd8second frame\xff\xd9";
        let mut s = Vec::new();
        s.extend_from_slice(b"--myb\r\nContent-Type: image/jpeg\r\nContent-Length: 7\r\n\r\n");
        s.extend_from_slice(jpeg1);
        s.extend_from_slice(b"\r\n--myb\r\nContent-Type: image/jpeg\r\n\r\n");
        s.extend_from_slice(jpeg2);
        s.extend_from_slice(b"\r\n--myb\r\n");
        let mut p = MjpegParser::new("myb");
        let mut frames = Vec::new();
        for chunk in s.chunks(5) {
            frames.extend(p.push(chunk));
        }
        assert_eq!(frames.len(), 2);
        assert_eq!(&frames[0][..], jpeg1);
        assert_eq!(&frames[1][..], jpeg2);
    }

    #[test]
    fn bare_lf_headers_and_roundtrip() {
        let mut p = MjpegParser::new("--frame");
        let mut out = part("image/jpeg", b"AAA");
        out.extend(part("image/jpeg", b"BBBB"));
        let frames = p.push(&out);
        assert_eq!(frames.iter().map(|f| f.len()).collect::<Vec<_>>(), vec![3, 4]);
        let mut p = MjpegParser::new("x");
        let f = p.push(b"--x\nContent-Type: image/jpeg\n\nJPEGDATA\n--x\n");
        assert_eq!(&f[0][..], b"JPEGDATA");
    }
}
