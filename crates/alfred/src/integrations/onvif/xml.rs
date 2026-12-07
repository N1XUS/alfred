//! A small, namespace-prefix-agnostic XML reader for SOAP responses.
//!
//! Elements keep their local name (prefix stripped) plus the prefix, attributes
//! are keyed by local name, text is the concatenated direct character data.
//! `<?…?>`, comments and `<!DOCTYPE …>` are skipped (no entity definitions are
//! honoured), CDATA is kept as text. Only the five predefined entities and
//! numeric character references are unescaped.

use anyhow::{anyhow, bail, Result};

/// Refuse pathological nesting.
const MAX_DEPTH: usize = 128;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Element {
    /// Local name (without prefix).
    pub name: String,
    pub prefix: Option<String>,
    /// `(local name, value)`; `xmlns` declarations are dropped.
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Element>,
    /// Direct character data (unescaped, untrimmed).
    pub text: String,
}

fn local(qname: &str) -> &str {
    qname.rsplit_once(':').map(|(_, l)| l).unwrap_or(qname)
}

impl Element {
    /// Attribute by local name.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// Trimmed text.
    pub fn text(&self) -> &str {
        self.text.trim()
    }

    /// First direct child with this local name.
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name)
    }

    /// Direct children with this local name.
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// First descendant (depth first, document order, excluding `self`).
    pub fn find(&self, name: &str) -> Option<&Element> {
        for c in &self.children {
            if c.name == name {
                return Some(c);
            }
            if let Some(f) = c.find(name) {
                return Some(f);
            }
        }
        None
    }

    /// All descendants with this local name (document order; matches are not searched further).
    pub fn find_all<'a>(&'a self, name: &str) -> Vec<&'a Element> {
        let mut out = Vec::new();
        self.collect(name, &mut out);
        out
    }

    fn collect<'a>(&'a self, name: &str, out: &mut Vec<&'a Element>) {
        for c in &self.children {
            if c.name == name {
                out.push(c);
            } else {
                c.collect(name, out);
            }
        }
    }

    /// Follow direct children by local names.
    pub fn path(&self, names: &[&str]) -> Option<&Element> {
        names.iter().try_fold(self, |e, n| e.child(n))
    }

    /// Trimmed text of the first descendant `name` (non-empty).
    pub fn find_text(&self, name: &str) -> Option<String> {
        self.find(name).map(|e| e.text().to_owned()).filter(|s| !s.is_empty())
    }
}

/// Unescape predefined entities and numeric character references.
/// Unknown entities are kept verbatim.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|e| *e <= 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let rep = match ent {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
            _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match rep {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Escape text / attribute values for building requests.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn is_name_char(b: u8) -> bool {
    !(b.is_ascii_whitespace() || matches!(b, b'>' | b'/' | b'=' | b'<' | b'"' | b'\''))
}

/// Parse a document and return its root element.
pub fn parse(src: &str) -> Result<Element> {
    let s = src.strip_prefix('\u{feff}').unwrap_or(src);
    let b = s.as_bytes();
    let mut i = 0;
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    while i < b.len() {
        if b[i] != b'<' {
            let end = s[i..].find('<').map(|e| i + e).unwrap_or(b.len());
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&unescape(&s[i..end]));
            } else if !s[i..end].trim().is_empty() {
                bail!("text outside the root element");
            }
            i = end;
            continue;
        }
        let rest = &s[i..];
        if rest.starts_with("<?") {
            i += rest.find("?>").ok_or_else(|| anyhow!("unterminated processing instruction"))? + 2;
        } else if rest.starts_with("<!--") {
            i += rest.find("-->").ok_or_else(|| anyhow!("unterminated comment"))? + 3;
        } else if rest.starts_with("<![CDATA[") {
            let end = rest.find("]]>").ok_or_else(|| anyhow!("unterminated CDATA"))?;
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&rest[9..end]);
            }
            i += end + 3;
        } else if rest.starts_with("<!") {
            // DOCTYPE (possibly with an internal subset): skipped, entities are not defined.
            let mut depth = 0i32;
            let mut j = 2;
            let rb = rest.as_bytes();
            while j < rb.len() {
                match rb[j] {
                    b'[' => depth += 1,
                    b']' => depth -= 1,
                    b'>' if depth <= 0 => break,
                    _ => {}
                }
                j += 1;
            }
            if j >= rb.len() {
                bail!("unterminated declaration");
            }
            i += j + 1;
        } else if rest.starts_with("</") {
            let end = rest.find('>').ok_or_else(|| anyhow!("unterminated end tag"))?;
            let name = local(rest[2..end].trim()).to_owned();
            i += end + 1;
            // Lenient: close up to the matching open element.
            let pos = stack.iter().rposition(|e| e.name == name).ok_or_else(|| anyhow!("unexpected </{name}>"))?;
            while stack.len() > pos {
                let el = stack.pop().expect("non-empty");
                match stack.last_mut() {
                    Some(parent) => parent.children.push(el),
                    None => root = Some(el),
                }
            }
            if root.is_some() {
                break;
            }
        } else {
            // Start tag.
            let mut j = i + 1;
            while j < b.len() && is_name_char(b[j]) {
                j += 1;
            }
            let qname = &s[i + 1..j];
            if qname.is_empty() {
                bail!("invalid tag at byte {i}");
            }
            let (prefix, name) = match qname.rsplit_once(':') {
                Some((p, l)) => (Some(p.to_owned()), l.to_owned()),
                None => (None, qname.to_owned()),
            };
            let mut el = Element { name, prefix, ..Default::default() };
            let mut self_closing = false;
            loop {
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= b.len() {
                    bail!("unterminated start tag <{qname}>");
                }
                match b[j] {
                    b'>' => {
                        j += 1;
                        break;
                    }
                    b'/' if b.get(j + 1) == Some(&b'>') => {
                        self_closing = true;
                        j += 2;
                        break;
                    }
                    _ => {}
                }
                let ks = j;
                while j < b.len() && is_name_char(b[j]) {
                    j += 1;
                }
                let key = &s[ks..j];
                if key.is_empty() {
                    bail!("invalid attribute in <{qname}>");
                }
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let mut val = String::new();
                if j < b.len() && b[j] == b'=' {
                    j += 1;
                    while j < b.len() && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let q = *b.get(j).ok_or_else(|| anyhow!("unterminated attribute"))?;
                    if q == b'"' || q == b'\'' {
                        let vs = j + 1;
                        let ve = s[vs..].find(q as char).map(|e| vs + e).ok_or_else(|| anyhow!("unterminated attribute value"))?;
                        val = unescape(&s[vs..ve]);
                        j = ve + 1;
                    } else {
                        let vs = j;
                        while j < b.len() && is_name_char(b[j]) {
                            j += 1;
                        }
                        val = unescape(&s[vs..j]);
                    }
                }
                if key != "xmlns" && !key.starts_with("xmlns:") {
                    el.attrs.push((local(key).to_owned(), val));
                }
            }
            i = j;
            if self_closing {
                match stack.last_mut() {
                    Some(parent) => parent.children.push(el),
                    None => {
                        root = Some(el);
                        break;
                    }
                }
            } else {
                if stack.len() >= MAX_DEPTH {
                    bail!("XML nested too deeply");
                }
                stack.push(el);
            }
        }
    }
    if !stack.is_empty() {
        bail!("unexpected end of document (unclosed <{}>)", stack[0].name);
    }
    root.ok_or_else(|| anyhow!("no root element"))
}
