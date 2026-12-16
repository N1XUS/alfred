//! HTTP Digest access authentication (RFC 7616 / 2617): MD5, MD5-sess,
//! SHA-256, SHA-256-sess; qop `auth` or none.

use md5::Md5;
use rand::RngCore;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestChallenge {
    pub realm: String,
    pub nonce: String,
    pub opaque: Option<String>,
    pub algorithm: String,
    /// `auth` when offered (auth-int is not supported).
    pub qop: Option<String>,
}

/// Split `k=v, k="v, with comma"` parameter lists.
pub fn parse_params(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i] == b',' || b[i].is_ascii_whitespace()) {
            i += 1;
        }
        let ks = i;
        while i < b.len() && b[i] != b'=' && b[i] != b',' {
            i += 1;
        }
        let key = s[ks..i].trim().to_ascii_lowercase();
        if i >= b.len() || b[i] == b',' {
            if !key.is_empty() {
                out.push((key, String::new()));
            }
            continue;
        }
        i += 1; // '='
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut val = String::new();
        if i < b.len() && b[i] == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 1;
                }
                val.push(b[i] as char);
                i += 1;
            }
            i += 1;
        } else {
            let vs = i;
            while i < b.len() && b[i] != b',' {
                i += 1;
            }
            val = s[vs..i].trim().to_owned();
        }
        out.push((key, val));
    }
    out
}

impl DigestChallenge {
    /// Parse one `WWW-Authenticate` header value; `None` unless it is a Digest challenge.
    pub fn parse(header: &str) -> Option<Self> {
        let h = header.trim();
        let rest = h.get(..7).filter(|p| p.eq_ignore_ascii_case("digest "))?;
        let params = parse_params(&h[rest.len()..]);
        let get = |k: &str| params.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone());
        let qop = get("qop").and_then(|q| q.split(',').map(str::trim).find(|x| x.eq_ignore_ascii_case("auth")).map(str::to_owned));
        Some(Self {
            realm: get("realm").unwrap_or_default(),
            nonce: get("nonce")?,
            opaque: get("opaque"),
            algorithm: get("algorithm").unwrap_or_else(|| "MD5".into()),
            qop,
        })
    }

    fn h(&self, s: &str) -> String {
        if self.algorithm.to_ascii_uppercase().starts_with("SHA-256") {
            hex::encode(Sha256::digest(s.as_bytes()))
        } else {
            hex::encode(Md5::digest(s.as_bytes()))
        }
    }

    /// The `Authorization` header value answering this challenge.
    pub fn respond(&self, method: &str, uri: &str, user: &str, pass: &str, nc: u32, cnonce: &str) -> String {
        let mut ha1 = self.h(&format!("{user}:{}:{pass}", self.realm));
        if self.algorithm.to_ascii_lowercase().ends_with("-sess") {
            ha1 = self.h(&format!("{ha1}:{}:{cnonce}", self.nonce));
        }
        let ha2 = self.h(&format!("{method}:{uri}"));
        let nc = format!("{nc:08x}");
        let response = match &self.qop {
            Some(q) => self.h(&format!("{ha1}:{}:{nc}:{cnonce}:{q}:{ha2}", self.nonce)),
            None => self.h(&format!("{ha1}:{}:{ha2}", self.nonce)),
        };
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let mut out = format!(
            "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", algorithm={}, response=\"{response}\"",
            esc(user),
            esc(&self.realm),
            esc(&self.nonce),
            esc(uri),
            self.algorithm
        );
        if let Some(q) = &self.qop {
            out.push_str(&format!(", qop={q}, nc={nc}, cnonce=\"{cnonce}\""));
        }
        if let Some(o) = &self.opaque {
            out.push_str(&format!(", opaque=\"{}\"", esc(o)));
        }
        out
    }
}

pub fn cnonce() -> String {
    let mut b = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc2617_example() {
        // RFC 2617 §3.5 (Mufasa / Circle Of Life).
        let ch = DigestChallenge::parse(
            r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#,
        )
        .unwrap();
        assert_eq!(ch.qop.as_deref(), Some("auth"));
        let h = ch.respond("GET", "/dir/index.html", "Mufasa", "Circle Of Life", 1, "0a4f113b");
        assert!(h.contains(r#"response="6629fae49393a05397450978507c4ef1""#), "{h}");
        assert!(h.contains("nc=00000001") && h.contains(r#"opaque="5ccc069c403ebaf9f0171e9517f40e41""#));
    }

    #[test]
    fn rfc7616_sha256() {
        // RFC 7616 §3.9.1.
        let ch = DigestChallenge::parse(r#"Digest realm="http-auth@example.org", qop="auth, auth-int", algorithm=SHA-256, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v", opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#).unwrap();
        let h = ch.respond("GET", "/dir/index.html", "Mufasa", "Circle of Life", 1, "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ");
        assert!(h.contains(r#"response="753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1""#), "{h}");
    }

    #[test]
    fn no_qop_and_non_digest() {
        let ch = DigestChallenge::parse(r#"Digest realm="cam", nonce="abc""#).unwrap();
        assert_eq!(ch.qop, None);
        let h = ch.respond("GET", "/snap.jpg", "admin", "pw", 1, "x");
        assert!(!h.contains("qop=") && h.contains("algorithm=MD5"));
        assert!(DigestChallenge::parse(r#"Basic realm="cam""#).is_none());
        assert_eq!(parse_params(r#"a="x, y", b=2"#), vec![("a".into(), "x, y".into()), ("b".into(), "2".into())]);
    }
}
