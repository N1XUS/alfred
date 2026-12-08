//! Sentence templates of the `conversation` trigger (subset of HA's hassil
//! syntax): `[optional]`, `(alt|ernatives)`, `{slot}` wildcards. Matching
//! ignores case and punctuation; apostrophes are dropped (`it's` = `its`).

use anyhow::{bail, Result};
use regex::Regex;
use serde_json::{Map, Value};

/// One compiled sentence template.
#[derive(Debug, Clone)]
pub struct Sentence {
    pub template: String,
    re: Regex,
    slots: Vec<String>,
}

/// Lowercase-insensitive normal form of user text: apostrophes dropped,
/// other punctuation → space, whitespace collapsed. Case is kept (slot
/// values keep the user's spelling; matching is case-insensitive).
pub fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\'' | '’' | '`' => {}
            c if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Regex for literal template text: words separated by "space or word
/// boundary" so optional parts may swallow or leave their spaces.
fn literal(text: &str, out: &mut String) {
    let mut gap = false;
    for c in text.chars() {
        match c {
            '\'' | '’' | '`' => {}
            c if c.is_alphanumeric() => {
                if gap {
                    out.push_str(r"(?:\s+|\b)");
                    gap = false;
                }
                out.push_str(&regex::escape(&c.to_string()));
            }
            _ => gap = true,
        }
    }
    if gap {
        out.push_str(r"(?:\s+|\b)");
    }
}

struct Parser<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    slots: Vec<String>,
}

impl Parser<'_> {
    /// Parse until `end` (one of `)`, `]`, `|` or end of input) → regex.
    fn seq(&mut self, depth: usize) -> Result<String> {
        if depth > 16 {
            bail!("sentence nested too deeply");
        }
        let mut out = String::new();
        let mut text = String::new();
        while let Some(&c) = self.chars.peek() {
            match c {
                ')' | ']' | '|' => break,
                '(' | '[' => {
                    self.chars.next();
                    literal(&std::mem::take(&mut text), &mut out);
                    let mut alts = vec![self.seq(depth + 1)?];
                    while self.chars.peek() == Some(&'|') {
                        self.chars.next();
                        alts.push(self.seq(depth + 1)?);
                    }
                    let close = if c == '(' { ')' } else { ']' };
                    if self.chars.next() != Some(close) {
                        bail!("missing '{close}'");
                    }
                    out.push_str(&format!("(?:{}){}", alts.join("|"), if c == '[' { "?" } else { "" }));
                }
                '{' => {
                    self.chars.next();
                    literal(&std::mem::take(&mut text), &mut out);
                    let mut name = String::new();
                    loop {
                        match self.chars.next() {
                            Some('}') => break,
                            Some(c) => name.push(c),
                            None => bail!("missing '}}'"),
                        }
                    }
                    let name = name.trim();
                    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                        bail!("invalid slot name '{{{name}}}'");
                    }
                    if self.slots.iter().any(|s| s == name) {
                        bail!("slot '{{{name}}}' used twice");
                    }
                    out.push_str(&format!("(?P<s{}>.+?)", self.slots.len()));
                    self.slots.push(name.to_owned());
                }
                '}' => bail!("unexpected '}}'"),
                _ => {
                    text.push(c);
                    self.chars.next();
                }
            }
        }
        literal(&text, &mut out);
        Ok(out)
    }
}

impl Sentence {
    pub fn parse(template: &str) -> Result<Self> {
        let mut p = Parser { chars: template.chars().peekable(), slots: vec![] };
        let body = p.seq(0)?;
        if let Some(c) = p.chars.next() {
            bail!("unexpected '{c}' in sentence '{template}'");
        }
        if normalize(&template.replace(['[', ']', '(', ')', '|'], " ")).is_empty() {
            bail!("empty sentence");
        }
        let re = Regex::new(&format!(r"(?i)^\s*{body}\s*$"))?;
        Ok(Self { template: template.to_owned(), re, slots: p.slots })
    }

    /// Slot values when `text` matches.
    pub fn matches(&self, text: &str) -> Option<Map<String, Value>> {
        let norm = normalize(text);
        let caps = self.re.captures(&norm)?;
        let mut slots = Map::new();
        for (i, name) in self.slots.iter().enumerate() {
            if let Some(m) = caps.name(&format!("s{i}")) {
                let v = m.as_str().trim();
                if v.is_empty() {
                    return None;
                }
                slots.insert(name.clone(), Value::String(v.to_owned()));
            }
        }
        Some(slots)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn m(t: &str, text: &str) -> Option<Value> {
        Sentence::parse(t).unwrap().matches(text).map(Value::Object)
    }

    #[test]
    fn plain_case_and_punctuation() {
        assert_eq!(m("turn on the party", "Turn on the party!"), Some(json!({})));
        assert_eq!(m("turn on the party", "turn  on, the party?"), Some(json!({})));
        assert!(m("turn on the party", "turn on the party now").is_none());
        assert!(m("party time", "partytime").is_none());
    }

    #[test]
    fn optional_and_alternatives() {
        let t = "[it's ]party time";
        assert!(m(t, "party time").is_some());
        assert!(m(t, "It's party time").is_some());
        assert!(m(t, "its party time").is_some());
        assert!(m(t, "is party time").is_none());
        let t = "(start|begin) [the] (party|fiesta)";
        assert!(m(t, "begin fiesta").is_some());
        assert!(m(t, "start the party").is_some());
        assert!(m(t, "stop the party").is_none());
        assert!(m("turn on the light[s]", "turn on the lights").is_some());
        assert!(m("turn on the light[s]", "turn on the light").is_some());
        assert!(m("[please] (open|raise) [the] [living room] blinds", "Please raise the living room blinds.").is_some());
    }

    #[test]
    fn slots_capture_words() {
        assert_eq!(m("play {album} by {artist}", "Play Abbey Road by The Beatles"), Some(json!({"album": "Abbey Road", "artist": "The Beatles"})));
        // A slot boundary needs the whole word: "nearby" does not split at "by".
        assert_eq!(m("play {album} by {artist}", "play stand by me nearby by x"), Some(json!({"album": "stand", "artist": "me nearby by x"})));
        assert!(m("play {album} by {artist}", "play by x").is_none());
        assert_eq!(m("set mood to {mood}[ please]", "set mood to cozy please"), Some(json!({"mood": "cozy"})));
    }

    #[test]
    fn bad_templates() {
        for t in ["(a|b", "[a", "a]", "{}", "{a b}", "{x} and {x}", "[]", "a}", "{x"] {
            assert!(Sentence::parse(t).is_err(), "{t}");
        }
    }
}
