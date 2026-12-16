//! Translatable texts built from parts (brief items, smart moves, mowing reasons, house issues).
//!
//! A [`Text`] is a hub message key (see [`crate::i18n::Msg`]) whose params may themselves be texts
//! ("Turned on {name}" with `name` = "{a} and {b}"). It renders the English text the hub has always
//! sent ([`Text::en`]) and the JSON the UI renders in the reader's language ([`Text::json`]):
//! `{"key": "…", "params": {…}, "lower": true?}`, a nested param being such an object, and a raw
//! text (no key) a plain string. `ui/src/lib/hubText.ts` renders it.
//!
//! Times are sent as RFC 3339 (`{t, time}` in the catalog) and shown in English as "HH:MM" in the
//! hub's time zone; fixed-precision numbers are sent as numbers and shown in English with their
//! precision ("8.70"), so the English fields stay exactly as before.

use crate::i18n::Msg;
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, PartialEq)]
enum Arg {
    Val(Value),
    Text(Text),
    /// RFC 3339 for the UI, "HH:MM" (hub time zone) in English.
    Time(DateTime<Utc>, Tz),
    /// A number for the UI, `prec` decimals in English.
    Fixed(f64, usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    key: Option<&'static str>,
    raw: String,
    args: Vec<(&'static str, Arg)>,
    lower: bool,
    /// A stored UI form (see [`Text::stored`]).
    node: Option<Value>,
}

impl Text {
    pub fn new(key: &'static str) -> Self {
        debug_assert!(crate::i18n::has_key(key), "missing hub message key {key} in ui/src/locales/en/hub.json");
        Self { key: Some(key), raw: String::new(), args: vec![], lower: false, node: None }
    }
    /// A text with no key (user words, AI notes, other features' English): shown as is.
    pub fn raw(s: impl Into<String>) -> Self {
        Self { key: None, raw: s.into(), args: vec![], lower: false, node: None }
    }
    /// A text saved earlier: its English and its [`Text::json`] (`None`: English only).
    pub fn stored(en: impl Into<String>, json: Option<Value>) -> Self {
        Self { node: json, ..Self::raw(en) }
    }
    pub fn p(mut self, name: &'static str, v: impl Into<Value>) -> Self {
        self.args.push((name, Arg::Val(v.into())));
        self
    }
    pub fn t(mut self, name: &'static str, v: Text) -> Self {
        self.args.push((name, Arg::Text(v)));
        self
    }
    pub fn time(mut self, name: &'static str, at: DateTime<Utc>, tz: Tz) -> Self {
        self.args.push((name, Arg::Time(at, tz)));
        self
    }
    pub fn fixed(mut self, name: &'static str, v: f64, prec: usize) -> Self {
        self.args.push((name, Arg::Fixed(v, prec)));
        self
    }
    /// Shown with a lower-case first letter (the second part of "Turned on X, closed Y").
    pub fn lower(mut self) -> Self {
        self.lower = true;
        self
    }
    pub fn key(&self) -> Option<&'static str> {
        self.key
    }

    pub fn en(&self) -> String {
        let s = match self.key {
            None => self.raw.clone(),
            Some(key) => {
                let mut m = Msg::new(key);
                for (name, a) in &self.args {
                    m = match a {
                        Arg::Val(v) => m.p(name, v.clone()),
                        Arg::Text(t) => m.p(name, t.en()),
                        Arg::Time(at, tz) => m.p(name, at.with_timezone(tz).format("%H:%M").to_string()),
                        Arg::Fixed(v, prec) => m.p(name, format!("{v:.prec$}")),
                    };
                }
                m.en()
            }
        };
        if self.lower {
            lower_first(&s)
        } else {
            s
        }
    }

    fn params(&self) -> Map<String, Value> {
        self.args
            .iter()
            .map(|(name, a)| {
                let v = match a {
                    Arg::Val(v) => v.clone(),
                    Arg::Text(t) => t.json(),
                    Arg::Time(at, tz) => json!(at.with_timezone(tz).to_rfc3339()),
                    Arg::Fixed(v, prec) => {
                        let f = 10f64.powi(*prec as i32);
                        json!((v * f).round() / f)
                    }
                };
                ((*name).to_owned(), v)
            })
            .collect()
    }

    /// The UI form: `{key, params, lower?}`, or the plain string of a raw text.
    pub fn json(&self) -> Value {
        if let Some(n) = &self.node {
            return n.clone();
        }
        let Some(key) = self.key else { return json!(self.en()) };
        let mut o = Map::new();
        o.insert("key".into(), json!(key));
        let params = self.params();
        if !params.is_empty() {
            o.insert("params".into(), Value::Object(params));
        }
        if self.lower {
            o.insert("lower".into(), json!(true));
        }
        Value::Object(o)
    }
}

/// The `i18n` object of a payload, like [`crate::i18n::fields`]: `{ "<field>": "<key>", "params": {…} }`
/// (params of all fields merged; nested params are text objects). A stored text's field holds its whole
/// `{key, params}` object instead of a key. Raw texts get no entry; `None` when no field has a key.
pub fn fields(pairs: &[(&str, &Text)]) -> Option<Value> {
    let mut o = Map::new();
    let mut params = Map::new();
    for (field, t) in pairs {
        if let Some(n) = t.node.as_ref().filter(|n| n.is_object()) {
            // a stored text: the whole object (its params are its own)
            o.insert((*field).into(), n.clone());
        } else if let Some(key) = t.key {
            o.insert((*field).into(), json!(key));
            params.extend(t.params());
        }
    }
    if o.is_empty() {
        return None;
    }
    if !params.is_empty() {
        o.insert("params".into(), Value::Object(params));
    }
    Some(Value::Object(o))
}

pub fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or_default()
}

/// "A", "A and B", "A, B and C", "A, B and 3 more".
pub fn list(names: &[String]) -> Text {
    match names.len() {
        0 => Text::raw(""),
        1 => Text::raw(names[0].clone()),
        2 => Text::new("brief.list.two").p("a", names[0].clone()).p("b", names[1].clone()),
        3 => Text::new("brief.list.three").p("a", names[0].clone()).p("b", names[1].clone()).p("c", names[2].clone()),
        n => Text::new("brief.list.more").p("a", names[0].clone()).p("b", names[1].clone()).p("n", n - 2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_text_renders_english_and_json() {
        let t = Text::new("brief.change.turned_on").t("name", list(&["Hall".into(), "Porch".into()]));
        assert_eq!(t.en(), "Turned on Hall and Porch");
        assert_eq!(
            t.json(),
            json!({ "key": "brief.change.turned_on", "params": { "name": { "key": "brief.list.two", "params": { "a": "Hall", "b": "Porch" } } } })
        );
        let f = fields(&[("text", &t)]).unwrap();
        assert_eq!(f["text"], "brief.change.turned_on");
        assert_eq!(f["params"]["name"]["key"], "brief.list.two");
        assert!(fields(&[("text", &Text::raw("x"))]).is_none());
        let at = DateTime::parse_from_rfc3339("2026-06-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let tz: Tz = "Europe/Kyiv".parse().unwrap();
        let w = Text::new("mow.reason.wet").time("until", at, tz).lower();
        assert_eq!(w.en(), "grass wet until 13:00");
        assert_eq!(w.json()["params"]["until"], "2026-06-01T13:00:00+03:00");
        assert_eq!(w.json()["lower"], true);
        assert_eq!(Text::new("brief.heating.cost").fixed("cost", 8.7, 2).p("unit", "€").en(), "Heating cost 8.70 € today.");
    }
}
