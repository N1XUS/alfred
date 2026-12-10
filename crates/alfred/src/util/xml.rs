//! A small, namespace-prefix-agnostic XML DOM reader shared by the SOAP / UPnP /
//! ONVIF / WebDAV integrations.
//!
//! Elements keep their local name (prefix stripped) plus the prefix, attributes
//! are keyed by local name, text is the concatenated direct character data.
//! `<?…?>`, comments and `<!DOCTYPE …>` are skipped (no entity definitions are
//! honoured), CDATA is kept as text. Only the five predefined entities and
//! numeric character references are unescaped. Depth and size are capped
//! against hostile input.
//!
//! Two flavours:
//! - [`parse`]: exact-case lookups, lenient end tags (`</a>` closes any
//!   unclosed children of `<a>`), `xmlns` declarations dropped. Used for ONVIF.
//! - [`parse_ci`]: case-insensitive lookups and end-tag matching, mismatched
//!   end tags are errors, `xmlns:p` declarations kept as attribute `p`. Used
//!   for UPnP and friends, whose devices are sloppy about case.

use anyhow::{anyhow, bail, Result};

pub use crate::util::{xml_escape as escape, xml_unescape as unescape};

/// Refuse pathological nesting.
const MAX_DEPTH: usize = 64;
const MAX_INPUT: usize = 8 << 20;

#[derive(Debug, Clone, Copy)]
struct Options {
    ignore_case: bool,
    /// Mismatched end tags are errors (otherwise they close up to the matching open element).
    strict_close: bool,
    keep_xmlns: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Element {
    /// Local name (without prefix).
    pub name: String,
    pub prefix: Option<String>,
    /// `(local name, value)`.
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Element>,
    /// Direct character data (unescaped, untrimmed).
    pub text: String,
    /// Lookups by name ignore ASCII case (set by [`parse_ci`]).
    ignore_case: bool,
}

fn local(qname: &str) -> &str {
    qname.rsplit_once(':').map(|(_, l)| l).unwrap_or(qname)
}

impl Element {
    fn is(&self, a: &str, b: &str) -> bool {
        if self.ignore_case {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    }

    /// Attribute by local name.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| self.is(k, name)).map(|(_, v)| v.as_str())
    }

    /// Trimmed text.
    pub fn text(&self) -> &str {
        self.text.trim()
    }

    /// First direct child with this local name.
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| self.is(&c.name, name))
    }

    /// Direct children with this local name.
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| self.is(&c.name, name))
    }

    /// Trimmed text of a direct child.
    pub fn child_text(&self, name: &str) -> Option<&str> {
        self.child(name).map(Element::text)
    }

    /// Trimmed text of a direct child, `None` when missing or empty.
    pub fn text_of(&self, name: &str) -> Option<String> {
        self.child_text(name).filter(|s| !s.is_empty()).map(str::to_owned)
    }

    /// First descendant (depth first, document order, excluding `self`).
    pub fn find(&self, name: &str) -> Option<&Element> {
        for c in &self.children {
            if self.is(&c.name, name) {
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
            if self.is(&c.name, name) {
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

fn is_name_char(b: u8) -> bool {
    !(b.is_ascii_whitespace() || matches!(b, b'>' | b'/' | b'=' | b'<' | b'"' | b'\''))
}

/// Parse a document (exact-case lookups, lenient end tags) and return its root element.
pub fn parse(src: &str) -> Result<Element> {
    parse_with(src, Options { ignore_case: false, strict_close: false, keep_xmlns: false })
}

/// Parse a document (case-insensitive lookups, strict end tags) and return its root element.
pub fn parse_ci(src: &str) -> Result<Element> {
    parse_with(src, Options { ignore_case: true, strict_close: true, keep_xmlns: true })
}

fn parse_with(src: &str, opts: Options) -> Result<Element> {
    if src.len() > MAX_INPUT {
        bail!("XML document too large");
    }
    let same = |a: &str, b: &str| if opts.ignore_case { a.eq_ignore_ascii_case(b) } else { a == b };
    let s = src.strip_prefix('\u{feff}').unwrap_or(src);
    let b = s.as_bytes();
    let mut i = 0;
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    while i < b.len() {
        if b[i] != b'<' {
            let end = s[i..].find('<').map(|e| i + e).unwrap_or(b.len());
            // Text outside the root element is ignored.
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&unescape(&s[i..end]));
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
            let pos = if opts.strict_close {
                match stack.last() {
                    Some(top) if same(&top.name, &name) => stack.len() - 1,
                    Some(top) => bail!("mismatched closing tag </{name}> for <{}>", top.name),
                    None => bail!("unexpected </{name}>"),
                }
            } else {
                // Lenient: close up to the matching open element.
                stack.iter().rposition(|e| same(&e.name, &name)).ok_or_else(|| anyhow!("unexpected </{name}>"))?
            };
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
            let mut el = Element { name, prefix, ignore_case: opts.ignore_case, ..Default::default() };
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
                if opts.keep_xmlns || (key != "xmlns" && !key.starts_with("xmlns:")) {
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
    if let Some(open) = stack.first() {
        bail!("unexpected end of document (unclosed <{}>)", open.name);
    }
    root.ok_or_else(|| anyhow!("no root element"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_lookup_and_lenient_close() {
        let d = parse(r#"<a:Root xmlns:a="urn:a" Id="1"><a:Item>x</a:Item><item>y</item><p><q>z</p></a:Root>"#).unwrap();
        assert_eq!((d.name.as_str(), d.prefix.as_deref()), ("Root", Some("a")));
        assert_eq!(d.attr("Id"), Some("1"));
        assert_eq!(d.attr("id"), None);
        assert_eq!(d.attr("a"), None, "xmlns declarations are dropped");
        assert_eq!(d.child_text("Item"), Some("x"));
        assert_eq!(d.child_text("item"), Some("y"));
        assert_eq!(d.children_named("ITEM").count(), 0);
        assert_eq!(d.find_text("q").as_deref(), Some("z"), "</p> closes the unclosed <q>");
        assert!(parse("<a><b></A></a>").is_err(), "end tags match case-sensitively");
    }

    #[test]
    fn case_insensitive_lookup_and_strict_close() {
        let d = parse_ci(r#"<s:Envelope xmlns:u="urn:svc" Id="1"><s:BODY><Item>x</Item><item>y</item></s:BODY></s:Envelope>"#).unwrap();
        assert_eq!((d.name.as_str(), d.prefix.as_deref()), ("Envelope", Some("s")));
        assert_eq!(d.attr("id"), Some("1"));
        assert_eq!(d.attr("u"), Some("urn:svc"), "xmlns declarations are kept");
        let body = d.child("body").unwrap();
        assert_eq!(body.children_named("ITEM").count(), 2);
        assert_eq!(d.find("item").map(Element::text), Some("x"));
        assert_eq!(d.find_all("item").len(), 2);
        assert_eq!(body.text_of("item").as_deref(), Some("x"));
        assert!(parse_ci("<a><B></b></A>").is_ok(), "end tags match case-insensitively");
        assert!(parse_ci("<r><p>x</r>").is_err(), "mismatched end tags are errors");
    }

    #[test]
    fn upnp_style_documents() {
        let x = r#"<?xml version="1.0"?>
<!-- c --><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="e">
 <s:Body><u:R xmlns:u="urn:x"><A>1 &amp; 2 &lt;3&gt; &#65;&#x42;</A><B attr='q"x' b=1/><C><![CDATA[<raw>&amp;]]></C></u:R></s:Body></s:Envelope>"#;
        let e = parse_ci(x).unwrap();
        assert_eq!(e.name, "Envelope");
        assert_eq!(e.prefix.as_deref(), Some("s"));
        assert_eq!(e.attr("encodingStyle"), Some("e"));
        let r = e.find("R").unwrap();
        assert_eq!(r.child_text("A"), Some("1 & 2 <3> AB"));
        assert_eq!(r.child("B").unwrap().attr("attr"), Some("q\"x"));
        assert_eq!(r.child("B").unwrap().attr("b"), Some("1"));
        assert_eq!(r.child_text("C"), Some("<raw>&amp;"));
        assert!(parse_ci("<a><b></a>").is_err());
        assert!(parse_ci("<a>").is_err());
        assert!(parse_ci("").is_err());
        assert_eq!(unescape("a &bogus; & b"), "a &bogus; & b");
        assert_eq!(escape("<a href=\"x\">&'"), "&lt;a href=&quot;x&quot;&gt;&amp;&apos;");
        let deep = "<a>".repeat(100) + &"</a>".repeat(100);
        assert!(parse_ci(&deep).is_err());
        assert!(parse(&deep).is_err());
    }
}
