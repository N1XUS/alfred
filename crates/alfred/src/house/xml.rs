//! Minimal XML reader (elements, attributes, text) for SVG / Magicplan
//! imports. No DTDs, no namespaces resolution (prefixes are kept in names).

use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub struct Node {
    pub name: String,
    pub attrs: BTreeMap<String, String>,
    pub children: Vec<Node>,
    pub text: String,
}

impl Node {
    pub fn attr(&self, k: &str) -> Option<&str> {
        self.attrs.get(k).map(String::as_str)
    }
    pub fn local(&self) -> &str {
        self.name.rsplit(':').next().unwrap_or(&self.name)
    }
    /// Depth-first walk with the ancestor chain.
    pub fn walk<'a>(&'a self, f: &mut impl FnMut(&'a Node, &[&'a Node])) {
        fn go<'a>(n: &'a Node, stack: &mut Vec<&'a Node>, f: &mut impl FnMut(&'a Node, &[&'a Node])) {
            f(n, stack);
            stack.push(n);
            for c in &n.children {
                go(c, stack, f);
            }
            stack.pop();
        }
        go(self, &mut vec![], f);
    }
    /// All text below this node.
    pub fn all_text(&self) -> String {
        let mut s = self.text.clone();
        for c in &self.children {
            s.push_str(&c.all_text());
        }
        s
    }
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#39;", "'").replace("&amp;", "&")
}

fn parse_attrs(s: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i] as char).is_whitespace() {
            i += 1;
        }
        let start = i;
        while i < b.len() && b[i] != b'=' && !(b[i] as char).is_whitespace() && b[i] != b'/' {
            i += 1;
        }
        let key = s[start..i].to_owned();
        while i < b.len() && (b[i] as char).is_whitespace() {
            i += 1;
        }
        if i < b.len() && b[i] == b'=' {
            i += 1;
            while i < b.len() && (b[i] as char).is_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                i += 1;
                let vs = i;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                out.insert(key, unescape(&s[vs..i.min(b.len())]));
                i += 1;
            }
        } else {
            i += 1;
            if !key.is_empty() {
                out.insert(key, String::new());
            }
        }
    }
    out
}

/// Parse a document into a synthetic root node.
pub fn parse(src: &str) -> Result<Node, String> {
    let mut stack: Vec<Node> = vec![Node { name: "#root".into(), ..Default::default() }];
    let mut rest = src;
    while !rest.is_empty() {
        match rest.find('<') {
            None => {
                stack.last_mut().unwrap().text.push_str(&unescape(rest));
                break;
            }
            Some(p) => {
                if p > 0 {
                    stack.last_mut().unwrap().text.push_str(&unescape(&rest[..p]));
                }
                rest = &rest[p..];
                if let Some(r) = rest.strip_prefix("<!--") {
                    rest = r.find("-->").map(|e| &r[e + 3..]).unwrap_or("");
                    continue;
                }
                if let Some(r) = rest.strip_prefix("<![CDATA[") {
                    let e = r.find("]]>").unwrap_or(r.len());
                    stack.last_mut().unwrap().text.push_str(&r[..e]);
                    rest = r.get(e + 3..).unwrap_or("");
                    continue;
                }
                if rest.starts_with("<?") || rest.starts_with("<!") {
                    rest = rest.find('>').map(|e| &rest[e + 1..]).unwrap_or("");
                    continue;
                }
                let end = rest.find('>').ok_or("unterminated tag")?;
                let tag = &rest[1..end];
                rest = &rest[end + 1..];
                if let Some(name) = tag.strip_prefix('/') {
                    let name = name.trim();
                    if stack.len() < 2 {
                        return Err(format!("unexpected </{name}>"));
                    }
                    let n = stack.pop().unwrap();
                    stack.last_mut().unwrap().children.push(n);
                    continue;
                }
                let self_close = tag.ends_with('/');
                let tag = tag.trim_end_matches('/');
                let (name, attrs) = match tag.find(|c: char| c.is_whitespace()) {
                    Some(i) => (&tag[..i], &tag[i..]),
                    None => (tag, ""),
                };
                let node = Node { name: name.to_owned(), attrs: parse_attrs(attrs), ..Default::default() };
                if self_close {
                    stack.last_mut().unwrap().children.push(node);
                } else {
                    stack.push(node);
                }
            }
        }
    }
    while stack.len() > 1 {
        let n = stack.pop().unwrap();
        stack.last_mut().unwrap().children.push(n);
    }
    Ok(stack.pop().unwrap())
}
