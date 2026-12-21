//! Language tables of the offline intent engine and the voice grammar. One file per language
//! ([`super::en`], [`super::uk`], …): sentence patterns, number words, replies, word endings and the
//! spoken sentence templates. The engine itself (`intents.rs`) knows no language: to add one,
//! write its [`Lang`] table and list it in [`LANGS`]. Languages without a speech model take the
//! voice fields from [`TEXT_ONLY`] and work for typed commands.

use once_cell::sync::Lazy;
use regex::Regex;

/// State a yes/no question asks about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    On,
    Off,
    Open,
    Closed,
    Locked,
    Unlocked,
    Home,
    Away,
}

impl Want {
    pub fn word(self) -> &'static str {
        match self {
            Want::On => "on",
            Want::Off => "off",
            Want::Open => "open",
            Want::Closed => "closed",
            Want::Locked => "locked",
            Want::Unlocked => "unlocked",
            Want::Home => "home",
            Want::Away => "away",
        }
    }
}

/// What a sentence asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    LightsOn,
    TempIn,
    On,
    Off,
    Toggle,
    Brightness,
    Degrees,
    SetPlain,
    Open,
    Close,
    Lock,
    Unlock,
    Activate,
    /// One verb for "turn on" and "open" (Chinese 打开, Arabic افتح): covers open, the rest turn on.
    OnOpen,
    /// One verb for "turn off" and "close".
    OffClose,
    ActivateScene,
    ActivateScript,
    Is(Want),
    What,
}

/// Grammatical case a name is spoken in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Case {
    /// As written.
    Plain,
    /// Object of a command ("увімкни люстру").
    Object,
    /// Place ("у вітальні").
    Place,
}

/// Reply texts: `{w}` = name(s), `{n}` = number, `{u}` = unit, `{s}` = state, `{e}` = reason.
pub struct Replies {
    pub turned_on: &'static str,
    pub turned_off: &'static str,
    pub toggled: &'static str,
    pub set_percent: &'static str,
    pub set_unit: &'static str,
    pub set_value: &'static str,
    pub degrees: &'static str,
    pub opened: &'static str,
    pub closed: &'static str,
    pub locked: &'static str,
    pub unlocked: &'static str,
    pub activated: &'static str,
    pub failed: &'static str,
    /// The permission gate said no (`{e}` is its English reason).
    pub denied: &'static str,
    pub which: &'static str,
    pub or: &'static str,
    pub and: &'static str,
    pub no_lights_on: &'static str,
    pub one_light_on: &'static str,
    pub lights_on: &'static str,
    pub no_temperature: &'static str,
    pub temperature: &'static str,
    pub yes: &'static str,
    pub no: &'static str,
    pub state: &'static str,
    pub all_lights: &'static str,
    pub lights_in: &'static str,
    /// Understood, but the target matches nothing on this hub. `{w}`: the target as said.
    pub not_found: &'static str,
    pub not_understood: &'static str,
    /// State words; a state that is not listed is said as is.
    pub states: &'static [(&'static str, &'static str)],
    /// Spoken form of hub messages (`Refusal::msg`) that differ from the English catalog text.
    pub hub: &'static [(&'static str, &'static str)],
}

/// A spoken sentence template: `(a|b)`, `[optional]`, `{list}` or `{list@object}` / `{list@place}`.
pub struct Template {
    pub text: &'static str,
    /// Only for the built-in engine (the wyoming-vosk file keeps its known sentence set).
    pub built_in_only: bool,
}

pub const fn tpl(text: &'static str) -> Template {
    Template { text, built_in_only: false }
}

pub const fn tpl_built_in(text: &'static str) -> Template {
    Template { text, built_in_only: true }
}

pub struct Lang {
    pub code: &'static str,
    /// The sentence is written in this language's script.
    pub is_script: fn(char) -> bool,
    /// Letters only this language uses among those of its script ("ї", "ы", "ñ", kana), to tell
    /// apart languages that share one.
    pub marks: fn(char) -> bool,
    /// Polite openings / endings, removed once each, in this order.
    pub prefixes: &'static [&'static str],
    pub suffixes: &'static [&'static str],
    pub stopwords: &'static [&'static str],
    /// A sentence with one of these words is never a command ("не вмикай світло").
    pub negations: &'static [&'static str],
    /// Number words (apostrophes removed); also inflected forms. Empty: digits only.
    pub numbers: &'static [(&'static str, u32)],
    /// After a number: plus a half ("twenty one and a half").
    pub half: &'static [&'static str],
    /// Word lists usable as `<name>` in `patterns`, `all_lights`, `area_lights`.
    pub words: &'static [(&'static str, &'static [&'static str])],
    /// Tried in order on the normalized sentence. Groups: `t` = target, `n` = number.
    pub patterns: &'static [(Kind, &'static str)],
    /// "all lights" / "lights in <a>".
    pub all_lights: &'static str,
    /// "<a> lights".
    pub area_lights: &'static str,
    /// Words before a bare room that do not change its meaning ("all kitchen").
    pub all_prefix: &'static [&'static str],
    /// Word root, so inflected forms compare equal.
    pub stem: fn(&str) -> String,
    /// Spoken forms of a lowercase name (the first is the most likely one).
    pub forms: fn(&str, Case) -> Vec<String>,
    /// A device name with its room ("kitchen lamp").
    pub in_area: fn(&str, &str) -> Vec<String>,
    /// 0–100 in words.
    pub spell: fn(u32) -> String,
    /// "21 degrees" in words.
    pub spell_degrees: fn(u32) -> String,
    pub templates: &'static [Template],
    /// Common words that are in no command. With them in the grammar, small talk is heard as
    /// these instead of being squeezed into command words (and then refused as unknown).
    pub decoys: &'static [&'static str],
    /// Example commands by role (`{n}` = the name in its spoken form): onoff, light, climate, cover, scene, area.
    pub examples: &'static [(&'static str, Case, &'static [&'static str])],
    pub example_lights_on: &'static str,
    pub replies: Replies,
}

/// Every language with offline commands. Within a script the first one is the default.
pub static LANGS: &[&Lang] = &[
    &super::uk::LANG,
    &super::ru::LANG,
    &super::en::LANG,
    &super::es::LANG,
    &super::pt::LANG,
    &super::it::LANG,
    &super::pl::LANG,
    &super::ro::LANG,
    &super::zh::CN,
    // Before traditional Chinese: a Japanese sentence that starts with a kanji has kana.
    &super::ja::LANG,
    &super::zh::TW,
    &super::he::LANG,
    &super::ar::LANG,
    &super::hi::LANG,
];

impl Lang {
    /// It has a speech model and sentence templates (`voice/engine/manifest.rs`).
    pub fn has_voice(&self) -> bool {
        !self.templates.is_empty()
    }
}

/// The table for a language tag: the exact one (`zh-TW`), else by base language (`uk-UA` → `uk`).
pub fn lang(tag: &str) -> Option<&'static Lang> {
    let tag = tag.replace('_', "-");
    LANGS.iter().copied().find(|l| l.code.eq_ignore_ascii_case(&tag)).or_else(|| LANGS.iter().copied().find(|l| crate::voice::lang_match(l.code, &tag)))
}

/// The language of a sentence: the script of its first letter ("turn on Люстра" is English), and
/// among the languages of that script the one whose own letters it uses.
pub fn lang_of(text: &str) -> &'static Lang {
    let Some(c) = text.chars().find(|&c| LANGS.iter().any(|l| (l.is_script)(c))) else { return &super::en::LANG };
    let same: Vec<&'static Lang> = LANGS.iter().copied().filter(|l| (l.is_script)(c)).collect();
    same.iter().copied().find(|l| text.chars().any(l.marks)).unwrap_or(same[0])
}

/// Voice fields of a language with no speech model (`..TEXT_ONLY`).
pub const TEXT_ONLY: Lang = Lang {
    code: "",
    is_script: |_| false,
    marks: |_| false,
    prefixes: &[],
    suffixes: &[],
    stopwords: &[],
    negations: &[],
    numbers: &[],
    half: &[],
    words: &[],
    patterns: &[],
    all_lights: "^$",
    area_lights: "^$",
    all_prefix: &[],
    stem: |w| w.to_owned(),
    forms: |name, _| vec![name.to_owned()],
    in_area: |name, area| vec![format!("{area} {name}")],
    spell: |n| n.to_string(),
    spell_degrees: |n| n.to_string(),
    templates: &[],
    decoys: &[],
    examples: &[],
    example_lights_on: "",
    replies: super::en::REPLIES,
};

pub fn is_latin(c: char) -> bool {
    c.is_ascii_alphabetic() || (('\u{00c0}'..='\u{024f}').contains(&c) && c.is_alphabetic())
}

pub fn is_cyrillic(c: char) -> bool {
    ('\u{0400}'..='\u{052f}').contains(&c)
}

pub fn is_han(c: char) -> bool {
    matches!(c, '\u{4e00}'..='\u{9fff}' | '\u{3400}'..='\u{4dbf}' | '\u{f900}'..='\u{faff}' | '\u{3005}')
}

pub fn is_kana(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{ff66}'..='\u{ff9f}')
}

/// Scripts written without spaces: every character is a word of its own when names are compared.
pub fn is_cjk(c: char) -> bool {
    is_han(c) || is_kana(c)
}

pub fn is_hebrew(c: char) -> bool {
    ('\u{0590}'..='\u{05ff}').contains(&c)
}

pub fn is_devanagari(c: char) -> bool {
    ('\u{0900}'..='\u{097f}').contains(&c)
}

pub fn is_arabic(c: char) -> bool {
    matches!(c, '\u{0600}'..='\u{06ff}' | '\u{0750}'..='\u{077f}' | '\u{fb50}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}')
}

/// Word root for Spanish, Portuguese and Italian: plural and final vowel off ("luces" / "luz",
/// "lampade" / "lampada"). Words are folded to plain letters by `normalize`.
pub fn romance_stem(w: &str) -> String {
    let mut s = w.to_owned();
    if s.len() > 4 && s.ends_with("ces") {
        s.truncate(s.len() - 3);
        s.push('z');
        return s;
    }
    if s.len() > 3 && s.ends_with('s') && !s.ends_with("ss") {
        s.pop();
    }
    if s.len() > 3 && s.ends_with(['a', 'e', 'i', 'o']) && s.is_ascii() {
        s.pop();
    }
    s
}

/// Strip the longest of `endings` that leaves at least three letters.
pub fn strip_ending(w: &str, endings: &[&str]) -> String {
    let n = w.chars().count();
    endings
        .iter()
        .filter(|e| w.ends_with(*e) && n >= e.chars().count() + 3)
        .max_by_key(|e| e.len())
        .map(|e| w[..w.len() - e.len()].to_owned())
        .unwrap_or_else(|| w.to_owned())
}

pub struct Compiled {
    pub patterns: Vec<(Kind, Regex)>,
    pub all_lights: Regex,
    pub area_lights: Regex,
}

static COMPILED: Lazy<Vec<Compiled>> = Lazy::new(|| {
    LANGS
        .iter()
        .map(|l| {
            let re = |p: &str| {
                let mut s = p.to_owned();
                for (name, words) in l.words {
                    s = s.replace(&format!("<{name}>"), &format!("(?:{})", words.join("|")));
                }
                Regex::new(&s).expect("intent pattern")
            };
            Compiled { patterns: l.patterns.iter().map(|(k, p)| (*k, re(p))).collect(), all_lights: re(l.all_lights), area_lights: re(l.area_lights) }
        })
        .collect()
});

impl Lang {
    pub fn compiled(&self) -> &'static Compiled {
        let i = LANGS.iter().position(|l| l.code == self.code).unwrap_or(LANGS.len() - 1);
        &COMPILED[i]
    }
}

/// Fill `{name}` placeholders of a reply.
pub fn fill(tpl: &str, vals: &[(&str, &str)]) -> String {
    let mut s = String::with_capacity(tpl.len() + 16);
    let mut rest = tpl;
    while let Some(i) = rest.find('{') {
        s.push_str(&rest[..i]);
        let Some(end) = rest[i..].find('}') else { break };
        if let Some((_, v)) = vals.iter().find(|(k, _)| *k == &rest[i + 1..i + end]) {
            s.push_str(v);
        }
        rest = &rest[i + end + 1..];
    }
    s.push_str(rest);
    s
}

/// Number words of `l` → digits ("twenty one percent" → "21 percent"). `text` is normalized.
pub fn digits(text: &str, l: &Lang) -> String {
    if l.numbers.is_empty() {
        return text.to_owned();
    }
    let number = |word: &str| l.numbers.iter().find(|(w, _)| *w == word).map(|(_, n)| *n);
    let mut out: Vec<String> = vec![];
    // Open number and the place value the next word must stay below ("twenty" → 10).
    let mut open: Option<(u32, u32)> = None;
    for w in text.split(' ') {
        match (number(w), open) {
            (Some(100), Some((n, _))) if n < 10 && n > 0 => open = Some((n * 100, 100)),
            (Some(v), Some((n, below))) if v > 0 && v < below => open = Some((n + v, place(v))),
            (Some(v), prev) => {
                out.extend(prev.map(|p| p.0.to_string()));
                open = Some((v, place(v)));
            }
            (None, prev) => {
                out.extend(prev.map(|p| p.0.to_string()));
                open = None;
                out.push(w.to_owned());
            }
        }
    }
    out.extend(open.map(|p| p.0.to_string()));
    let mut s = out.join(" ");
    for h in l.half {
        if let Some(i) = s.find(h) {
            let end = i + h.len();
            if s[..i].ends_with(|c: char| c.is_ascii_digit()) && (end == s.len() || s[end..].starts_with(' ')) {
                s.replace_range(i..end, ".5");
            }
        }
    }
    s
}

fn place(v: u32) -> u32 {
    match v {
        100.. => 100,
        20..=99 => 10,
        _ => 0,
    }
}

/// 0–100 in words from a units table (0..=19) and a tens table (20, 30, …, 90).
pub fn spell_with(n: u32, units: &[&str; 20], tens: &[&str; 8], hundred: &str) -> String {
    match n {
        0..=19 => units[n as usize].to_owned(),
        20..=99 if n % 10 == 0 => tens[(n / 10 - 2) as usize].to_owned(),
        20..=99 => format!("{} {}", tens[(n / 10 - 2) as usize], units[(n % 10) as usize]),
        _ => hundred.to_owned(),
    }
}
