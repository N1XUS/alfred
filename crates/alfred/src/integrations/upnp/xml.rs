//! Minimal, allocation-light XML reader for UPnP: SOAP envelopes, device
//! descriptions, GENA property sets, LastChange and DIDL-Lite.
//!
//! Not a validating parser: namespaces are dropped from element and
//! attribute names (`s:Body` → `Body`, `dc:title` → `title`), DTDs are
//! skipped, entity references (`&amp;`, `&#38;`, `&#x26;`) are decoded,
//! CDATA is text. Depth and size are capped against hostile input.

use anyhow::{bail, Result};

const MAX_DEPTH: usize = 64;
const MAX_INPUT: usize = 8 << 20;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Element {
    /// Local name (namespace prefix removed).
    pub name: String,
    /// Original qualified name (e.g. `dc:title`).
    pub qname: String,
    /// (local name, value).
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Element>,
    /// Concatenated text content directly inside this element.
    pub text: String,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    /// First direct child with this local name (case-insensitive).
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name.eq_ignore_ascii_case(name))
    }
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.name.eq_ignore_ascii_case(name))
    }
    /// Trimmed text of a direct child.
    pub fn child_text(&self, name: &str) -> Option<&str> {
        self.child(name).map(|c| c.text.trim())
    }
    /// Child text, None when empty.
    pub fn text_of(&self, name: &str) -> Option<String> {
        self.child_text(name).filter(|s| !s.is_empty()).map(str::to_owned)
    }
    /// Depth-first search for the first element with this local name.
    pub fn find(&self, name: &str) -> Option<&Element> {
        if self.name.eq_ignore_ascii_case(name) {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(name))
    }
    /// All descendants (and self) with this local name, document order.
    pub fn find_all<'a>(&'a self, name: &str, out: &mut Vec<&'a Element>) {
        if self.name.eq_ignore_ascii_case(name) {
            out.push(self);
        }
        for c in &self.children {
            c.find_all(name, out);
        }
    }
}

/// Decode XML entity references.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let Some(end) = after.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = after;
            continue;
        };
        let ent = &after[..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
            _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Escape text / attribute values.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn local(q: &str) -> &str {
    q.rsplit(':').next().unwrap_or(q)
}

fn parse_attrs(s: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        let ks = i;
        while i < b.len() && b[i] != b'=' && !(b[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        let key = &s[ks..i];
        while i < b.len() && (b[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' {
            if !key.is_empty() {
                out.push((local(key).to_owned(), String::new()));
            }
            continue;
        }
        i += 1;
        while i < b.len() && (b[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let q = b[i];
        if q != b'"' && q != b'\'' {
            let vs = i;
            while i < b.len() && !(b[i] as char).is_ascii_whitespace() {
                i += 1;
            }
            out.push((local(key).to_owned(), unescape(&s[vs..i])));
            continue;
        }
        i += 1;
        let vs = i;
        while i < b.len() && b[i] != q {
            i += 1;
        }
        out.push((local(key).to_owned(), unescape(&s[vs..i.min(b.len())])));
        i += 1;
    }
    out
}

/// Parse a document; returns the root element.
pub fn parse(xml: &str) -> Result<Element> {
    if xml.len() > MAX_INPUT {
        bail!("XML document too large");
    }
    let xml = xml.trim_start_matches('\u{feff}');
    let mut stack: Vec<Element> = vec![Element::default()];
    let mut rest = xml;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&unescape(rest));
            }
            break;
        };
        if lt > 0 {
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&unescape(&rest[..lt]));
            }
        }
        rest = &rest[lt..];
        if let Some(r) = rest.strip_prefix("<!--") {
            let end = r.find("-->").map(|e| e + 3).unwrap_or(r.len());
            rest = &r[end.min(r.len())..];
            continue;
        }
        if let Some(r) = rest.strip_prefix("<![CDATA[") {
            let end = r.find("]]>").unwrap_or(r.len());
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&r[..end]);
            }
            rest = &r[(end + 3).min(r.len())..];
            continue;
        }
        if rest.starts_with("<?") || rest.starts_with("<!") {
            let end = rest.find('>').map(|e| e + 1).unwrap_or(rest.len());
            rest = &rest[end..];
            continue;
        }
        // Tag: find the closing '>' outside quotes.
        let b = rest.as_bytes();
        let mut i = 1;
        let mut quote = 0u8;
        while i < b.len() {
            let c = b[i];
            if quote != 0 {
                if c == quote {
                    quote = 0;
                }
            } else if c == b'"' || c == b'\'' {
                quote = c;
            } else if c == b'>' {
                break;
            }
            i += 1;
        }
        if i >= b.len() {
            bail!("unterminated tag");
        }
        let inner = &rest[1..i];
        rest = &rest[i + 1..];
        if let Some(name) = inner.strip_prefix('/') {
            let name = local(name.trim());
            if stack.len() < 2 {
                bail!("unexpected closing tag </{name}>");
            }
            let el = stack.pop().unwrap_or_default();
            if !el.name.eq_ignore_ascii_case(name) {
                bail!("mismatched closing tag </{name}> for <{}>", el.name);
            }
            if let Some(parent) = stack.last_mut() {
                parent.children.push(el);
            }
            continue;
        }
        let self_closing = inner.ends_with('/');
        let inner = inner.trim_end_matches('/');
        let (qname, attrs) = match inner.find(|c: char| c.is_ascii_whitespace()) {
            Some(p) => (&inner[..p], parse_attrs(&inner[p..])),
            None => (inner, vec![]),
        };
        if qname.is_empty() {
            bail!("empty tag name");
        }
        let el = Element { name: local(qname).to_owned(), qname: qname.to_owned(), attrs, children: vec![], text: String::new() };
        if self_closing {
            if let Some(parent) = stack.last_mut() {
                parent.children.push(el);
            }
        } else {
            if stack.len() > MAX_DEPTH {
                bail!("XML nested too deeply");
            }
            stack.push(el);
        }
    }
    if stack.len() != 1 {
        bail!("unclosed element <{}>", stack.last().map(|e| e.name.as_str()).unwrap_or(""));
    }
    let doc = stack.pop().unwrap_or_default();
    doc.children.into_iter().next().ok_or_else(|| anyhow::anyhow!("empty XML document"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_namespaces_entities_cdata() {
        let x = r#"<?xml version="1.0"?>
<!-- c --><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="e">
 <s:Body><u:R xmlns:u="urn:x"><A>1 &amp; 2 &lt;3&gt; &#65;&#x42;</A><B attr='q"x' b=1/><C><![CDATA[<raw>&amp;]]></C></u:R></s:Body></s:Envelope>"#;
        let e = parse(x).unwrap();
        assert_eq!(e.name, "Envelope");
        assert_eq!(e.qname, "s:Envelope");
        assert_eq!(e.attr("encodingStyle"), Some("e"));
        let r = e.find("R").unwrap();
        assert_eq!(r.child_text("A"), Some("1 & 2 <3> AB"));
        assert_eq!(r.child("B").unwrap().attr("attr"), Some("q\"x"));
        assert_eq!(r.child("B").unwrap().attr("b"), Some("1"));
        assert_eq!(r.child_text("C"), Some("<raw>&amp;"));
        assert!(parse("<a><b></a>").is_err());
        assert!(parse("<a>").is_err());
        assert!(parse("").is_err());
        assert_eq!(unescape("a &bogus; & b"), "a &bogus; & b");
        assert_eq!(escape("<a href=\"x\">&'"), "&lt;a href=&quot;x&quot;&gt;&amp;&apos;");
        let deep = "<a>".repeat(100) + &"</a>".repeat(100);
        assert!(parse(&deep).is_err());
    }
}
