//! UI themes (docs/themes.md): named sets of CSS variable overrides (light + dark), like Home
//! Assistant's `frontend: themes:`. Built-ins ship with the hub; admins add custom ones as JSON or
//! YAML. Values are checked against an allow-list of semantic variables and must parse as a
//! colour or a length, so a theme can never inject CSS (`url(`, `;`, `}` …).
//!
//! Per-user choices live on the user ([`crate::auth::User::appearance`]); the hub default here.
//! Precedence (applied by the UI): this-device override > user > hub default > built-in.

use crate::core::storage::Storage;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const K_THEMES: &str = "frontend_themes";
/// Most custom themes a hub keeps.
pub const MAX_THEMES: usize = 32;
const MAX_VALUE: usize = 64;
const MAX_NAME: usize = 40;

/// Colour variables a theme may set (names without the leading `--`).
pub const COLOR_VARS: &[&str] = &[
    "accent",
    "accent-foreground",
    "focus",
    "link",
    "background",
    "foreground",
    "surface",
    "surface-foreground",
    "surface-secondary",
    "surface-secondary-foreground",
    "surface-tertiary",
    "surface-tertiary-foreground",
    "overlay",
    "overlay-foreground",
    "default",
    "default-foreground",
    "segment",
    "segment-foreground",
    "field-background",
    "field-foreground",
    "field-placeholder",
    "field-border",
    "muted",
    "border",
    "separator",
    "scrollbar",
    "success",
    "success-foreground",
    "warning",
    "warning-foreground",
    "danger",
    "danger-foreground",
    "shell-sidebar",
    "home-heat",
    "home-cool",
    "home-warn",
];
/// Length variables a theme may set.
pub const LENGTH_VARS: &[&str] = &["radius", "field-radius", "border-width"];

/// Built-in theme ids (`default` = the stock look, no overrides).
pub const BUILTIN: &[&str] = &["default", "high_contrast", "nord"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    System,
    Light,
    Dark,
}

/// A theme / accent / mode choice; each `None` falls through to the next level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Appearance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// `#rrggbb`; `""` = the theme's own accent (explicitly); `None` = the next level's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
}

impl Appearance {
    pub fn is_empty(&self) -> bool {
        self.theme.is_none() && self.accent.is_none() && self.mode.is_none()
    }
}

/// CSS variable overrides of one theme (names without `--`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeVars {
    #[serde(default)]
    pub light: BTreeMap<String, String>,
    #[serde(default)]
    pub dark: BTreeMap<String, String>,
}

/// What the hub stores: its default appearance and the admins' custom themes (name → vars).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThemesConfig {
    #[serde(default)]
    pub default: Appearance,
    #[serde(default)]
    pub custom: BTreeMap<String, ThemeVars>,
}

pub fn load(storage: &Storage) -> ThemesConfig {
    storage.get::<ThemesConfig>(K_THEMES).ok().flatten().unwrap_or_default()
}

pub fn save(storage: &Storage, cfg: &ThemesConfig) -> Result<()> {
    storage.set(K_THEMES, cfg)
}

/// Is `id` a built-in or custom theme of `cfg`?
pub fn exists(cfg: &ThemesConfig, id: &str) -> bool {
    BUILTIN.contains(&id) || cfg.custom.contains_key(id)
}

/// Checks an appearance choice: known theme, `#rrggbb` accent (lower-cased).
pub fn validate_appearance(cfg: &ThemesConfig, a: &Appearance) -> std::result::Result<Appearance, String> {
    let mut out = a.clone();
    if let Some(t) = &a.theme {
        if !exists(cfg, t) {
            return Err(format!("unknown theme \"{t}\""));
        }
    }
    if let Some(c) = &a.accent {
        let c = c.trim().to_ascii_lowercase();
        if !c.is_empty() && !(c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err(format!("accent must be a #rrggbb colour, not \"{c}\""));
        }
        out.accent = Some(c);
    }
    Ok(out)
}

/// The built-in themes as `(id, vars)`.
pub fn builtins() -> Vec<(&'static str, ThemeVars)> {
    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }
    // Every *-foreground of a surface gets the same text colour.
    fn with_fg(fg: &str, rest: &[(&'static str, &'static str)]) -> BTreeMap<String, String> {
        let mut m = vars(rest);
        for k in [
            "foreground",
            "surface-foreground",
            "surface-secondary-foreground",
            "surface-tertiary-foreground",
            "overlay-foreground",
            "default-foreground",
            "segment-foreground",
            "field-foreground",
        ] {
            m.insert(k.to_owned(), fg.to_owned());
        }
        m
    }
    vec![
        ("default", ThemeVars::default()),
        (
            "high_contrast",
            ThemeVars {
                light: with_fg(
                    "#000000",
                    &[
                        ("background", "#ffffff"),
                        ("surface", "#ffffff"),
                        ("surface-secondary", "#f0f0f0"),
                        ("surface-tertiary", "#e4e4e4"),
                        ("overlay", "#ffffff"),
                        ("default", "#e4e4e4"),
                        ("segment", "#ffffff"),
                        ("field-background", "#ffffff"),
                        ("field-placeholder", "#4a4a4a"),
                        ("muted", "#3d3d3d"),
                        ("border", "#5c5c5c"),
                        ("separator", "#767676"),
                        ("scrollbar", "#5c5c5c"),
                        ("shell-sidebar", "#f0f0f0"),
                        ("accent", "#0047ab"),
                        ("accent-foreground", "#ffffff"),
                        ("focus", "#000000"),
                    ],
                ),
                dark: with_fg(
                    "#ffffff",
                    &[
                        ("background", "#000000"),
                        ("surface", "#000000"),
                        ("surface-secondary", "#141414"),
                        ("surface-tertiary", "#242424"),
                        ("overlay", "#0a0a0a"),
                        ("default", "#242424"),
                        ("segment", "#333333"),
                        ("field-background", "#000000"),
                        ("field-placeholder", "#c4c4c4"),
                        ("muted", "#d4d4d4"),
                        ("border", "#a3a3a3"),
                        ("separator", "#8a8a8a"),
                        ("scrollbar", "#a3a3a3"),
                        ("shell-sidebar", "#0a0a0a"),
                        ("accent", "#ffd60a"),
                        ("accent-foreground", "#000000"),
                        ("focus", "#ffd60a"),
                    ],
                ),
            },
        ),
        (
            "nord",
            ThemeVars {
                light: with_fg(
                    "#2e3440",
                    &[
                        ("background", "#eceff4"),
                        ("surface", "#f8f9fb"),
                        ("surface-secondary", "#e5e9f0"),
                        ("surface-tertiary", "#d8dee9"),
                        ("overlay", "#f8f9fb"),
                        ("default", "#e5e9f0"),
                        ("segment", "#f8f9fb"),
                        ("field-background", "#f8f9fb"),
                        ("field-placeholder", "#5b6579"),
                        ("muted", "#4c566a"),
                        ("border", "#d8dee9"),
                        ("separator", "#e5e9f0"),
                        ("scrollbar", "#c2cad8"),
                        ("shell-sidebar", "#e5e9f0"),
                        ("accent", "#45648c"),
                        ("accent-foreground", "#ffffff"),
                        ("focus", "#5e81ac"),
                        ("home-heat", "#d08770"),
                        ("home-cool", "#5e81ac"),
                        ("home-warn", "#ebcb8b"),
                    ],
                ),
                dark: with_fg(
                    "#eceff4",
                    &[
                        ("background", "#2e3440"),
                        ("surface", "#3b4252"),
                        ("surface-secondary", "#434c5e"),
                        ("surface-tertiary", "#4c566a"),
                        ("overlay", "#3b4252"),
                        ("default", "#434c5e"),
                        ("segment", "#4c566a"),
                        ("field-background", "#3b4252"),
                        ("field-placeholder", "#a9b2c3"),
                        ("muted", "#b4bccc"),
                        ("border", "#4c566a"),
                        ("separator", "#434c5e"),
                        ("scrollbar", "#4c566a"),
                        ("shell-sidebar", "#292e39"),
                        ("accent", "#96cbd9"),
                        ("accent-foreground", "#2e3440"),
                        ("focus", "#96cbd9"),
                        ("home-heat", "#d08770"),
                        ("home-cool", "#81a1c1"),
                        ("home-warn", "#ebcb8b"),
                    ],
                ),
            },
        ),
    ]
}

/// Parses an admin's custom themes (JSON or YAML: `name: {light: {var: value}, dark: {…}}`) and
/// validates them. Variable names may carry the `--` prefix; it is stripped. Every problem is
/// reported (one line each), so the editor can show them all at once.
pub fn parse_custom(text: &str) -> std::result::Result<BTreeMap<String, ThemeVars>, Vec<String>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(BTreeMap::new());
    }
    // YAML is a superset of JSON: one parser reads both.
    let raw: BTreeMap<String, ThemeVars> = serde_yaml_ng::from_str(text).map_err(|e| vec![format!("not valid JSON / YAML: {e}")])?;
    validate_custom(raw)
}

/// Validates (and normalises) custom themes. See [`parse_custom`].
pub fn validate_custom(raw: BTreeMap<String, ThemeVars>) -> std::result::Result<BTreeMap<String, ThemeVars>, Vec<String>> {
    let mut errors = Vec::new();
    if raw.len() > MAX_THEMES {
        errors.push(format!("at most {MAX_THEMES} themes"));
    }
    let mut out = BTreeMap::new();
    for (name, vars) in raw {
        let id = name.trim().to_owned();
        if let Err(e) = check_name(&id) {
            errors.push(e);
            continue;
        }
        let mut clean = ThemeVars::default();
        for (mode, src, dst) in [("light", &vars.light, &mut clean.light), ("dark", &vars.dark, &mut clean.dark)] {
            for (k, v) in src {
                let key = k.trim().trim_start_matches("--").to_owned();
                match check_var(&key, v) {
                    Ok(v) => {
                        dst.insert(key, v);
                    }
                    Err(e) => errors.push(format!("{id} › {mode} › {k}: {e}")),
                }
            }
        }
        out.insert(id, clean);
    }
    if errors.is_empty() {
        Ok(out)
    } else {
        Err(errors)
    }
}

fn check_name(id: &str) -> std::result::Result<(), String> {
    if id.is_empty() || id.chars().count() > MAX_NAME {
        return Err(format!("theme name \"{id}\": 1 to {MAX_NAME} characters"));
    }
    if BUILTIN.contains(&id) {
        return Err(format!("theme name \"{id}\" is a built-in theme"));
    }
    if !id.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-' | '.')) {
        return Err(format!("theme name \"{id}\": letters, digits, spaces, _ - . only"));
    }
    Ok(())
}

/// Checks one variable: allow-listed name, value parses as its kind. Returns the trimmed value.
pub fn check_var(name: &str, value: &str) -> std::result::Result<String, String> {
    let v = value.trim();
    if v.len() > MAX_VALUE {
        return Err(format!("value longer than {MAX_VALUE} characters"));
    }
    let lower = v.to_ascii_lowercase();
    // Explicit refusals first, for a clear message (the grammars below reject these too).
    for bad in ["url(", "expression", "javascript:", "var(", "@", "/*", "\\", ";", "{", "}", "<", ">", "\"", "'", "!"] {
        if lower.contains(bad) {
            return Err(format!("\"{bad}\" is not allowed"));
        }
    }
    if COLOR_VARS.contains(&name) {
        if is_color(&lower) {
            Ok(v.to_owned())
        } else {
            Err(format!("\"{v}\" is not a colour (#hex, rgb(), hsl(), oklch(), oklab(), lab(), lch(), hwb() or a colour name)"))
        }
    } else if LENGTH_VARS.contains(&name) {
        if is_length(&lower) {
            Ok(v.to_owned())
        } else {
            Err(format!("\"{v}\" is not a length (e.g. 8px, 0.5rem)"))
        }
    } else {
        Err("not a theme variable (see docs/themes.md for the list)".into())
    }
}

fn is_number(s: &str) -> bool {
    let s = s.strip_prefix(['-', '+']).unwrap_or(s);
    let mut dot = false;
    let mut digits = 0;
    for c in s.chars() {
        match c {
            '0'..='9' => digits += 1,
            '.' if !dot => dot = true,
            _ => return false,
        }
    }
    digits > 0
}

fn is_length(s: &str) -> bool {
    let num_end = s.find(|c: char| c.is_ascii_alphabetic() || c == '%').unwrap_or(s.len());
    let (n, unit) = s.split_at(num_end);
    !n.starts_with('-') && is_number(n) && matches!(unit, "" | "px" | "rem" | "em" | "%")
}

fn is_color(s: &str) -> bool {
    if let Some(hex) = s.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if let Some(open) = s.find('(') {
        let (func, rest) = s.split_at(open);
        let Some(args) = rest.strip_prefix('(').and_then(|r| r.strip_suffix(')')) else { return false };
        if !matches!(func, "rgb" | "rgba" | "hsl" | "hsla" | "hwb" | "lab" | "lch" | "oklab" | "oklch") {
            return false;
        }
        let parts: Vec<&str> = args.split(|c: char| c.is_whitespace() || c == ',' || c == '/').filter(|p| !p.is_empty()).collect();
        return (3..=4).contains(&parts.len())
            && parts.iter().all(|p| {
                if *p == "none" {
                    return true;
                }
                let end = p.find(|c: char| c.is_ascii_alphabetic() || c == '%').unwrap_or(p.len());
                let (n, unit) = p.split_at(end);
                is_number(n) && matches!(unit, "" | "%" | "deg" | "rad" | "grad" | "turn")
            });
    }
    // Named colours (`transparent`, `currentcolor`, `navy` …): letters only.
    (3..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_and_lengths() {
        for ok in [
            "#fff",
            "#A1b2C3",
            "#11223344",
            "oklch(0.55 0.13 42)",
            "oklch(55% 0.13 42deg / 0.5)",
            "rgb(10, 20, 30)",
            "rgba(0 0 0 / 50%)",
            "hsl(200 50% 40%)",
            "transparent",
            "navy",
        ] {
            assert!(check_var("accent", ok).is_ok(), "{ok}");
        }
        for ok in ["8px", "0.5rem", "0", "1.25em", "50%"] {
            assert!(check_var("radius", ok).is_ok(), "{ok}");
        }
        for bad in [
            "#ggg",
            "#12345",
            "red; background: url(x)",
            "url(https://x/y.png)",
            "expression(alert(1))",
            "oklch(1 2 3) }",
            "rgb(1,2)",
            "rgb(a,b,c)",
            "calc(1px)",
            "var(--accent)",
            "x\\65",
            "\"red\"",
            "red !important",
            "<script>",
            "@import",
        ] {
            assert!(check_var("accent", bad).is_err(), "{bad}");
        }
        for bad in ["-1px", "1vw", "8 px", "red"] {
            assert!(check_var("radius", bad).is_err(), "{bad}");
        }
        assert!(check_var("background-image", "#fff").is_err(), "not on the allow-list");
        assert!(check_var("radius", "#fff").is_err(), "a colour is not a length");
    }

    #[test]
    fn custom_themes_parse_json_and_yaml_and_report_every_error() {
        let json = r##"{"Ocean": {"light": {"--accent": "#0066cc", "surface": "#f5faff"}, "dark": {"accent": "oklch(0.75 0.12 230)"}}}"##;
        let t = parse_custom(json).unwrap();
        assert_eq!(t["Ocean"].light["accent"], "#0066cc", "the -- prefix is stripped");
        let yaml = "Forest:\n  light:\n    accent: '#2f7d32'\n  dark:\n    radius: 12px\n";
        assert_eq!(parse_custom(yaml).unwrap()["Forest"].dark["radius"], "12px");
        assert!(parse_custom("").unwrap().is_empty());
        let errs = parse_custom(r##"{"Bad": {"light": {"accent": "red;}", "content": "#fff"}}, "default": {}, "x<y": {}}"##).unwrap_err();
        assert_eq!(errs.len(), 4, "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("built-in")));
        assert!(parse_custom(r#"{"A": {"light": {}, "extra": {}}}"#).is_err(), "unknown keys refused");
        assert!(parse_custom("[1, 2]").is_err());
    }

    #[test]
    fn builtins_pass_their_own_validation() {
        let all: BTreeMap<String, ThemeVars> = builtins().into_iter().map(|(id, v)| (format!("copy {id}"), v)).collect();
        assert!(validate_custom(all).is_ok());
        assert_eq!(builtins().iter().map(|(id, _)| *id).collect::<Vec<_>>(), BUILTIN);
    }

    #[test]
    fn appearance_validation() {
        let mut cfg = ThemesConfig::default();
        cfg.custom.insert("Ocean".into(), ThemeVars::default());
        let a = Appearance { theme: Some("Ocean".into()), accent: Some("#AABBCC".into()), mode: Some(Mode::Dark) };
        assert_eq!(validate_appearance(&cfg, &a).unwrap().accent.as_deref(), Some("#aabbcc"));
        assert!(validate_appearance(&cfg, &Appearance { theme: Some("nope".into()), ..Default::default() }).is_err());
        assert!(validate_appearance(&cfg, &Appearance { accent: Some("red".into()), ..Default::default() }).is_err());
        assert!(validate_appearance(&cfg, &Appearance { theme: Some("nord".into()), ..Default::default() }).is_ok());
        assert_eq!(
            validate_appearance(&cfg, &Appearance { accent: Some(String::new()), ..Default::default() }).unwrap().accent.as_deref(),
            Some(""),
            "the theme's own accent"
        );
    }
}
