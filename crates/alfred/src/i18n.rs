//! Languages and translatable hub messages (docs/i18n.md).
//!
//! - [`LOCALES`]: the UI languages Alfred ships (same set as `ui/src/locales/<code>/`).
//! - [`enabled`]: the languages the admin turned on (`config.languages`, Settings › General); `en`
//!   and the hub language are always on. Every built-in catalog stays embedded and servable.
//! - [`resolve`]: which language a person sees: their own choice (when enabled) → the hub's
//!   `config.language` → the browser's `Accept-Language` (among enabled ones) → English.
//! - [`Msg`]: a user-facing text the hub generates (repair, notification, flow step). It carries a
//!   message key + params next to the English text, so the UI renders it in the reader's language
//!   (`t("hub." + key, params)`) and older clients keep showing the English field. The English text
//!   is rendered from `ui/src/locales/en/hub.json` (one source of truth, embedded at build time).

use anyhow::{bail, Result};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

/// A shipped UI language: code (BCP 47, as in `ui/src/locales/<code>`), English name (AI prompt),
/// own name (picker), right-to-left.
pub struct Locale {
    pub code: &'static str,
    pub english: &'static str,
    pub native: &'static str,
    pub rtl: bool,
}

const fn l(code: &'static str, english: &'static str, native: &'static str, rtl: bool) -> Locale {
    Locale { code, english, native, rtl }
}

/// Every shipped language; `en` is the source and fallback.
pub const LOCALES: &[Locale] = &[
    l("en", "English", "English", false),
    l("es", "Spanish", "Español", false),
    l("uk", "Ukrainian", "Українська", false),
    l("ru", "Russian", "Русский", false),
    l("zh-CN", "Simplified Chinese", "简体中文", false),
    l("zh-TW", "Traditional Chinese", "繁體中文", false),
    l("hi", "Hindi", "हिन्दी", false),
    l("he", "Hebrew", "עברית", true),
    l("pt", "Portuguese", "Português", false),
    l("pl", "Polish", "Polski", false),
    l("ro", "Romanian", "Română", false),
    l("it", "Italian", "Italiano", false),
    l("ja", "Japanese", "日本語", false),
    l("ar", "Arabic", "العربية", true),
];

pub const DEFAULT: &str = "en";

pub fn locale(code: &str) -> Option<&'static Locale> {
    LOCALES.iter().find(|l| l.code == code)
}

/// The shipped locale for a language tag (`uk-UA` → `uk`, `zh-Hant-HK` → `zh-TW`, `iw` → `he`,
/// `pt-BR` → `pt`); `None` when Alfred has no such language.
pub fn normalize(tag: &str) -> Option<&'static str> {
    let tag = tag.trim().replace('_', "-");
    if tag.is_empty() || tag.len() > 35 {
        return None;
    }
    let lower = tag.to_ascii_lowercase();
    let mut parts = lower.split('-');
    let lang = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    let lang = match lang {
        "iw" => "he",
        "in" => "id",
        "zh" => {
            let traditional = rest.iter().any(|p| matches!(*p, "hant" | "tw" | "hk" | "mo"));
            return Some(if traditional { "zh-TW" } else { "zh-CN" });
        }
        other => other,
    };
    LOCALES.iter().find(|l| l.code == lang).map(|l| l.code)
}

/// A language setting from a client: empty / `None` clears it, an unknown language is an error.
pub fn normalize_opt(tag: Option<&str>) -> Result<Option<String>> {
    match tag.map(str::trim).filter(|t| !t.is_empty()) {
        None => Ok(None),
        Some(t) => match normalize(t) {
            Some(code) => Ok(Some(code.to_owned())),
            None => bail!("unsupported language '{t}' (one of: {})", LOCALES.iter().map(|l| l.code).collect::<Vec<_>>().join(", ")),
        },
    }
}

/// Enabled languages: `en`, the hub language, then the configured list (unknown codes dropped,
/// no duplicates, shipped codes).
pub fn enabled(configured: &[String], hub: Option<&str>) -> Vec<&'static str> {
    let mut v = vec![DEFAULT];
    for code in hub.and_then(normalize).into_iter().chain(configured.iter().filter_map(|c| normalize(c))) {
        if !v.contains(&code) {
            v.push(code);
        }
    }
    v
}

/// Normalize a configured language list (admin input): unknown codes are an error; `en` and
/// duplicates are dropped (always on).
pub fn normalize_list(list: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for t in list {
        if let Some(code) = normalize_opt(Some(t))? {
            if code != DEFAULT && !out.contains(&code) {
                out.push(code);
            }
        }
    }
    Ok(out)
}

/// The best enabled locale of an `Accept-Language` header (`uk-UA,uk;q=0.9,en;q=0.8`), by weight.
pub fn from_accept_language(header: &str, enabled: &[&str]) -> Option<&'static str> {
    let mut tags: Vec<(f32, usize, &str)> = header
        .split(',')
        .enumerate()
        .filter_map(|(i, part)| {
            let mut it = part.split(';');
            let tag = it.next()?.trim();
            let q = it.find_map(|p| p.trim().strip_prefix("q=").and_then(|q| q.trim().parse::<f32>().ok())).unwrap_or(1.0);
            (!tag.is_empty() && tag != "*" && q > 0.0).then_some((q, i, tag))
        })
        .collect();
    tags.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
    tags.into_iter().find_map(|(_, _, t)| normalize(t).filter(|c| enabled.contains(c)))
}

/// The language someone sees: their own choice (if still enabled; a disabled choice is kept but
/// skipped), else the hub's, else the browser's (enabled ones only), else English.
pub fn resolve(user: Option<&str>, config: Option<&str>, accept_language: Option<&str>, enabled: &[&str]) -> &'static str {
    user.and_then(normalize)
        .filter(|c| enabled.contains(c))
        .or_else(|| config.and_then(normalize))
        .or_else(|| accept_language.and_then(|a| from_accept_language(a, enabled)))
        .unwrap_or(DEFAULT)
}

/// English name of a language for prompts ("Ukrainian"); the tag itself when unknown.
pub fn english_name(code: &str) -> String {
    normalize(code).and_then(locale).map(|l| l.english.to_owned()).unwrap_or_else(|| code.to_owned())
}

// ---------------------------------------------------------------- hub messages

const EN_HUB: &str = include_str!("../../../ui/src/locales/en/hub.json");

pub(crate) fn en_catalog() -> &'static HashMap<String, String> {
    static C: OnceLock<HashMap<String, String>> = OnceLock::new();
    C.get_or_init(|| serde_json::from_str(EN_HUB).unwrap_or_default())
}

/// Whether `key` exists in the English hub catalog.
pub fn has_key(key: &str) -> bool {
    en_catalog().contains_key(key)
}

/// A translatable hub text: catalog key (namespace `hub`) + params.
#[derive(Debug, Clone, PartialEq)]
pub struct Msg {
    pub key: &'static str,
    pub params: Map<String, Value>,
}

impl Msg {
    pub fn new(key: &'static str) -> Self {
        debug_assert!(has_key(key), "missing hub message key {key} in ui/src/locales/en/hub.json");
        Self { key, params: Map::new() }
    }
    pub fn p(mut self, name: &str, v: impl Into<Value>) -> Self {
        self.params.insert(name.into(), v.into());
        self
    }
    /// English text (the catalog template with params filled in; the key when it is missing).
    pub fn en(&self) -> String {
        match en_catalog().get(self.key) {
            Some(t) => format(t, &self.params),
            None => self.key.to_owned(),
        }
    }
}

/// The `i18n` object sent next to English fields: `{ "<field>": "<key>", …, "params": {…} }` (the
/// UI shows `t("hub." + key, params)` for a known key, else the English field).
pub fn fields(pairs: &[(&str, &Msg)]) -> Value {
    let mut o = Map::new();
    let mut params = Map::new();
    for (field, m) in pairs {
        o.insert((*field).into(), Value::String(m.key.into()));
        params.extend(m.params.clone());
    }
    if !params.is_empty() {
        o.insert("params".into(), Value::Object(params));
    }
    Value::Object(o)
}

/// "5 minutes ago" for an ISO time (English; the UI formats it in the reader's language).
fn ago_en(iso: &str) -> String {
    let Ok(t) = chrono::DateTime::parse_from_rfc3339(iso) else { return iso.to_owned() };
    let m = (chrono::Utc::now() - t.with_timezone(&chrono::Utc)).num_minutes().max(0);
    match m {
        0..=1 => "just now".into(),
        2..=89 => format!("{m} minutes ago"),
        90..=2879 => format!("{} hours ago", (m + 30) / 60),
        _ => format!("{} days ago", (m + 720) / 1440),
    }
}

fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

/// English rendering of the ICU subset the UI supports (docs/i18n.md): `{name}`, `{n, number}`,
/// `{t, ago}`, `{n, plural, =0 {…} one {…} other {…}}` (`#` = the number),
/// `{x, select, a {…} other {…}}`. Unknown params render empty.
pub fn format(template: &str, params: &Map<String, Value>) -> String {
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::new();
    render(&chars, params, None, &mut out);
    out
}

fn render(s: &[char], params: &Map<String, Value>, hash: Option<&str>, out: &mut String) {
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            '{' => {
                let end = matching(s, i);
                arg(&s[i + 1..end], params, out);
                i = end + 1;
            }
            '#' if hash.is_some() => {
                out.push_str(hash.unwrap_or_default());
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
}

/// Index of the `}` closing the `{` at `open` (the end of the text when unbalanced).
fn matching(s: &[char], open: usize) -> usize {
    let mut depth = 0;
    for (j, c) in s.iter().enumerate().skip(open) {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return j;
                }
            }
            _ => {}
        }
    }
    s.len().saturating_sub(1).max(open)
}

fn arg(body: &[char], params: &Map<String, Value>, out: &mut String) {
    let text: String = body.iter().collect();
    let mut head = text.splitn(3, ',');
    let name = head.next().unwrap_or_default().trim();
    let kind = head.next().map(str::trim);
    let v = params.get(name).cloned().unwrap_or(Value::Null);
    match kind {
        None | Some("number") => out.push_str(&plain(&v)),
        Some("ago") => out.push_str(&ago_en(&plain(&v))),
        Some("date" | "time" | "datetime") => out.push_str(&plain(&v)),
        Some(k @ ("plural" | "select")) => {
            // Options start after the second comma.
            let start = body.iter().enumerate().filter(|(_, c)| **c == ',').nth(1).map(|(i, _)| i + 1).unwrap_or(body.len());
            let opts = options(&body[start..]);
            let n = v.as_f64();
            let pick = if k == "plural" {
                let exact = n.map(|n| format!("={}", plain(&serde_json::json!(n))));
                let cat = if n == Some(1.0) { "one" } else { "other" };
                opts.iter().find(|(sel, _)| Some(sel) == exact.as_ref()).or_else(|| opts.iter().find(|(sel, _)| sel == cat)).or_else(|| opts.iter().find(|(sel, _)| sel == "other"))
            } else {
                let s = plain(&v);
                opts.iter().find(|(sel, _)| *sel == s).or_else(|| opts.iter().find(|(sel, _)| sel == "other"))
            };
            if let Some((_, body)) = pick {
                let h = (k == "plural").then(|| plain(&v));
                render(body, params, h.as_deref(), out);
            }
        }
        Some(_) => out.push_str(&plain(&v)),
    }
}

/// `sel {body} sel {body}` → pairs.
fn options(s: &[char]) -> Vec<(String, Vec<char>)> {
    let mut v = Vec::new();
    let mut i = 0;
    while i < s.len() {
        while i < s.len() && s[i].is_whitespace() {
            i += 1;
        }
        let start = i;
        while i < s.len() && s[i] != '{' && !s[i].is_whitespace() {
            i += 1;
        }
        let sel: String = s[start..i].iter().collect();
        while i < s.len() && s[i] != '{' {
            i += 1;
        }
        if i >= s.len() {
            break;
        }
        let end = matching(s, i);
        v.push((sel, s[i + 1..end].to_vec()));
        i = end + 1;
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_tags() {
        assert_eq!(normalize("uk-UA"), Some("uk"));
        assert_eq!(normalize("en_US"), Some("en"));
        assert_eq!(normalize("iw"), Some("he"));
        assert_eq!(normalize("zh"), Some("zh-CN"));
        assert_eq!(normalize("zh-Hans-CN"), Some("zh-CN"));
        assert_eq!(normalize("zh-Hant"), Some("zh-TW"));
        assert_eq!(normalize("zh-HK"), Some("zh-TW"));
        assert_eq!(normalize("pt-BR"), Some("pt"));
        assert_eq!(normalize("de-DE"), None);
        assert_eq!(normalize(""), None);
        assert!(normalize_opt(Some("xx")).is_err());
        assert_eq!(normalize_opt(Some(" ")).unwrap(), None);
        assert_eq!(normalize_opt(Some("he-IL")).unwrap().as_deref(), Some("he"));
    }

    const ALL: &[&str] = &["en", "es", "uk", "ru", "zh-CN", "zh-TW", "hi", "he", "pt", "pl", "ro", "it", "ja", "ar"];

    #[test]
    fn accept_language_by_weight() {
        assert_eq!(from_accept_language("de-DE,de;q=0.9,uk;q=0.8,en;q=0.7", ALL), Some("uk"));
        assert_eq!(from_accept_language("en;q=0.5, ar;q=0.9", ALL), Some("ar"));
        assert_eq!(from_accept_language("de, fr;q=0.8", ALL), None);
        assert_eq!(from_accept_language("*", ALL), None);
        assert_eq!(from_accept_language("uk;q=0, pl", ALL), Some("pl"));
        // Only enabled languages count.
        assert_eq!(from_accept_language("ar, uk;q=0.8, en;q=0.5", &["en", "uk"]), Some("uk"));
        assert_eq!(from_accept_language("ar", &["en"]), None);
    }

    #[test]
    fn resolution_order() {
        // user → config → Accept-Language → en
        assert_eq!(resolve(Some("he"), Some("uk"), Some("pl"), ALL), "he");
        assert_eq!(resolve(None, Some("uk"), Some("pl"), ALL), "uk");
        assert_eq!(resolve(Some("xx"), Some("uk-UA"), None, ALL), "uk");
        assert_eq!(resolve(None, None, Some("pl-PL,en;q=0.5"), ALL), "pl");
        assert_eq!(resolve(None, Some("klingon"), Some("de"), ALL), "en");
        assert_eq!(resolve(None, None, None, ALL), "en");
    }

    #[test]
    fn enabled_languages_filter() {
        // Default: en + the hub language.
        assert_eq!(enabled(&[], None), vec!["en"]);
        assert_eq!(enabled(&[], Some("uk-UA")), vec!["en", "uk"]);
        assert_eq!(enabled(&["he".into(), "xx".into(), "uk".into(), "en".into()], Some("uk")), vec!["en", "uk", "he"]);
        let on = enabled(&["he".into()], Some("uk"));
        // A disabled saved choice is skipped (falls back to the hub language), not erased.
        assert_eq!(resolve(Some("pl"), Some("uk"), None, &on), "uk");
        assert_eq!(resolve(Some("pl"), None, None, &enabled(&[], None)), "en");
        assert_eq!(resolve(Some("he"), Some("uk"), None, &on), "he");
        // Accept-Language picks only among enabled ones.
        assert_eq!(resolve(None, None, Some("pl, he;q=0.5"), &enabled(&["he".into()], None)), "he");
        assert_eq!(resolve(None, None, Some("pl"), &enabled(&["he".into()], None)), "en");
        // Admin input: unknown codes refused, en and duplicates dropped.
        assert_eq!(normalize_list(&["uk-UA".into(), "en".into(), "uk".into()]).unwrap(), vec!["uk"]);
        assert!(normalize_list(&["xx".into()]).is_err());
    }

    #[test]
    fn english_names() {
        assert_eq!(english_name("uk"), "Ukrainian");
        assert_eq!(english_name("zh-Hant"), "Traditional Chinese");
        assert_eq!(english_name("xx"), "xx");
    }

    #[test]
    fn formats_icu_subset() {
        let p = |v: Value| v.as_object().cloned().unwrap();
        assert_eq!(format("{name} is offline", &p(json!({"name": "Lamp"}))), "Lamp is offline");
        let t = "{n, plural, =0 {none} one {# entity} other {# entities}}";
        assert_eq!(format(t, &p(json!({"n": 0}))), "none");
        assert_eq!(format(t, &p(json!({"n": 1}))), "1 entity");
        assert_eq!(format(t, &p(json!({"n": 3}))), "3 entities");
        let s = "{kind, select, mfa {two-factor codes} other {{source}}}";
        assert_eq!(format(s, &p(json!({"kind": "mfa"}))), "two-factor codes");
        assert_eq!(format(s, &p(json!({"kind": "ip", "source": "10.0.0.2"}))), "10.0.0.2");
        assert_eq!(format("{a} and {missing}.", &p(json!({"a": 1.5}))), "1.5 and .");
        assert_eq!(format("Pct {v, number} %", &p(json!({"v": 12}))), "Pct 12 %");
    }

    #[test]
    fn msg_renders_english_from_catalog() {
        let m = Msg::new("repairs.offline.title").p("name", "Hall lamp");
        assert_eq!(m.en(), "Hall lamp is offline");
        let f = fields(&[("title", &m)]);
        assert_eq!(f, json!({ "title": "repairs.offline.title", "params": { "name": "Hall lamp" } }));
    }

    #[test]
    fn en_hub_catalog_parses() {
        assert!(en_catalog().len() > 10, "ui/src/locales/en/hub.json must be a flat string map");
    }

    /// The Rust list and the UI locale folders must agree.
    #[test]
    fn locales_match_ui_tree() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/src/locales");
        let mut ui: Vec<String> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        ui.sort();
        let mut ours: Vec<String> = LOCALES.iter().map(|l| l.code.to_owned()).collect();
        ours.sort();
        assert_eq!(ui, ours);
    }
}
