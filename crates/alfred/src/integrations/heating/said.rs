//! Translatable texts of heating, savings and smart charging (docs/i18n.md "Hub messages").
//!
//! A [`Said`] keeps the English text the API has always sent next to the message key + params the
//! UI renders in the reader's language. English comes from the hub catalog (`ui/src/locales/en/hub.json`);
//! `en` overrides only change how a param is written in that English field (house-local "07:30"
//! instead of the RFC 3339 time the UI formats itself, "21.0" with a fixed number of decimals).

use crate::i18n::Msg;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Said {
    pub en: String,
    /// Catalog key (namespace `hub`); `None`: English only.
    pub key: Option<String>,
    pub params: Map<String, Value>,
}

impl Said {
    /// English straight from the catalog.
    pub fn new(m: Msg) -> Self {
        Self { en: m.en(), key: Some(m.key.to_owned()), params: m.params }
    }

    /// English from the catalog with some params written differently (`(name, value)`).
    pub fn with_en(m: Msg, en: &[(&str, Value)]) -> Self {
        let mut e = m.clone();
        for (k, v) in en {
            e.params.insert((*k).to_owned(), v.clone());
        }
        Self { en: e.en(), key: Some(m.key.to_owned()), params: m.params }
    }

    /// Back from a stored `{<field>: key, params}` object (e.g. a plan decision's `i18n`).
    pub fn stored(en: &str, i18n: &Value, field: &str) -> Self {
        Self { en: en.to_owned(), key: i18n[field].as_str().map(str::to_owned), params: i18n["params"].as_object().cloned().unwrap_or_default() }
    }

    /// The `i18n` object for one field (`{field: key, params}`), `null` without a key.
    pub fn i18n(&self, field: &str) -> Value {
        Self::fields(&[(field, self)])
    }

    /// Several fields of one object (`[("title", a), ("why", b)]`, params merged); `null` when none has a key.
    pub fn fields(pairs: &[(&str, &Said)]) -> Value {
        let mut o = Map::new();
        let mut params = Map::new();
        for (f, s) in pairs {
            if let Some(k) = &s.key {
                o.insert((*f).to_owned(), Value::String(k.clone()));
                params.extend(s.params.clone());
            }
        }
        if o.is_empty() {
            return Value::Null;
        }
        if !params.is_empty() {
            o.insert("params".into(), Value::Object(params));
        }
        Value::Object(o)
    }

    /// The `i18n` of a list rendered item by item (`[{text: key, params}, …]`, `null` items without a key).
    pub fn list(items: &[Said]) -> Value {
        Value::Array(items.iter().map(|s| s.i18n("text")).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn english_overrides_change_only_the_english_field() {
        let m = Msg::new("heating.dhw.ready_next").p("at", "2026-01-05T23:30:00+02:00");
        let s = Said::with_en(m, &[("at", json!("23:30"))]);
        assert_eq!(s.en, "Ready; next charge 23:30");
        assert_eq!(s.i18n("reason"), json!({"reason": "heating.dhw.ready_next", "params": {"at": "2026-01-05T23:30:00+02:00"}}));
        assert_eq!(Said { en: "x".into(), ..Default::default() }.i18n("text"), Value::Null);
        let back = Said::stored(&s.en, &s.i18n("text"), "text");
        assert_eq!(back, s);
    }
}
