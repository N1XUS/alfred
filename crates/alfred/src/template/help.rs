//! Reference of everything a template can call (`GET /api/template/help`): the hub's own
//! functions / filters, minijinja's builtins, tests, globals and the methods / fields of the
//! values they return. The editor's autocompletion and hover hints and the "Explain with Alfred"
//! prompt are built from it, so it is the single source of truth.
//!
//! Descriptions are hub catalog keys (`template.fn.*`, `template.filter.*`, `template.test.*`,
//! `template.prop.*`, `template.method.*` in `ui/src/locales/*/hub.json`); the English text is
//! sent next to the key. A test checks every function / filter / test the engine registers is
//! listed here (and nothing listed is missing from the engine).

use crate::i18n;
use serde_json::{json, Value};

/// What an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `name(args)`.
    Function,
    /// `value | name(args)`.
    Filter,
    /// `value is name`.
    Test,
    /// A variable in every template (`states`) or in automations (`trigger`).
    Global,
    /// `value.name` on a state or datetime.
    Property,
    /// `value.name(args)` on a datetime.
    Method,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Function => "function",
            Kind::Filter => "filter",
            Kind::Test => "test",
            Kind::Global => "global",
            Kind::Property => "property",
            Kind::Method => "method",
        }
    }
    fn key_prefix(self) -> &'static str {
        match self {
            Kind::Function | Kind::Global => "template.fn.",
            Kind::Filter => "template.filter.",
            Kind::Test => "template.test.",
            Kind::Property => "template.prop.",
            Kind::Method => "template.method.",
        }
    }
}

/// One reference entry. `alias_of`: same thing under another name (shares its description).
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub kind: Kind,
    pub name: &'static str,
    pub signature: &'static str,
    pub example: &'static str,
    pub returns: &'static str,
    /// Added by Alfred (Home Assistant flavour) rather than a Jinja builtin.
    pub hub: bool,
    pub alias_of: Option<&'static str>,
}

impl Entry {
    /// Catalog key of the description (relative to the `hub` namespace).
    pub fn key(&self) -> String {
        format!("{}{}", self.kind.key_prefix(), self.alias_of.unwrap_or(self.name))
    }
}

use Kind::*;

const fn e(kind: Kind, name: &'static str, signature: &'static str, example: &'static str, returns: &'static str, hub: bool) -> Entry {
    Entry { kind, name, signature, example, returns, hub, alias_of: None }
}

const fn alias(kind: Kind, name: &'static str, of: &'static str, signature: &'static str, example: &'static str, returns: &'static str) -> Entry {
    Entry { kind, name, signature, example, returns, hub: false, alias_of: Some(of) }
}

/// Every entry, grouped by kind.
pub const ENTRIES: &[Entry] = &[
    // ---- globals
    e(Global, "states", "states(entity_id) · states.<domain>.<object_id>", "{{ states('sun.sun') }} · {{ states.light | list | count }}", "string", true),
    e(Global, "trigger", "trigger.<field>", "{{ trigger.to_state.state }}", "mapping", true),
    // ---- hub functions
    e(Function, "state_attr", "state_attr(entity_id, attribute)", "{{ state_attr('sun.sun', 'elevation') }}", "any", true),
    e(Function, "is_state", "is_state(entity_id, state | [states])", "{{ is_state('light.kitchen', 'on') }}", "boolean", true),
    e(
        Function,
        "is_state_attr",
        "is_state_attr(entity_id, attribute, value)",
        "{{ is_state_attr('climate.hall', 'hvac_action', 'heating') }}",
        "boolean",
        true,
    ),
    e(Function, "has_value", "has_value(entity_id)", "{{ has_value('sensor.outdoor_temperature') }}", "boolean", true),
    e(Function, "now", "now()", "{{ now().strftime('%H:%M') }}", "datetime", true),
    e(Function, "utcnow", "utcnow()", "{{ utcnow().isoformat() }}", "datetime", true),
    e(
        Function,
        "as_timestamp",
        "as_timestamp(datetime | iso_text)",
        "{{ as_timestamp(now()) - as_timestamp(states.light.kitchen.last_changed) }}",
        "number",
        true,
    ),
    e(Function, "as_datetime", "as_datetime(iso_text)", "{{ as_datetime('2026-01-01T08:00:00+00:00').hour }}", "datetime", true),
    e(Function, "area_entities", "area_entities(area_id | area_name)", "{{ area_entities('kitchen') | count }}", "list", true),
    e(Function, "area_name", "area_name(entity_id | area_id)", "{{ area_name('light.kitchen') }}", "string", true),
    e(Function, "iif", "iif(condition, if_true, if_false)", "{{ iif(is_state('sun.sun', 'above_horizon'), 'day', 'night') }}", "any", true),
    e(Function, "expand", "expand(entity_id, …)", "{{ expand('light.kitchen', 'light.hall') | selectattr('state', 'eq', 'on') | list | count }}", "list", true),
    // ---- builtin functions
    e(Function, "range", "range([start,] stop[, step])", "{% for i in range(3) %}{{ i }}{% endfor %}", "list", false),
    e(Function, "dict", "dict(key=value, …)", "{{ dict(a=1, b=2) }}", "mapping", false),
    e(Function, "namespace", "namespace(name=value, …)", "{% set ns = namespace(n=0) %}{% set ns.n = ns.n + 1 %}", "mapping", false),
    e(Function, "debug", "debug()", "{{ debug() }}", "string", false),
    // ---- hub filters (replace the builtin float / int / bool)
    e(Filter, "float", "value | float(default)", "{{ states('sensor.outdoor_temperature') | float(0) }}", "number", true),
    e(Filter, "int", "value | int(default)", "{{ states('sensor.humidity') | int(0) }}", "number", true),
    e(Filter, "bool", "value | bool", "{{ states('input_boolean.guests') | bool }}", "boolean", true),
    e(Filter, "timestamp_custom", "timestamp | timestamp_custom(format)", "{{ as_timestamp(now()) | timestamp_custom('%H:%M') }}", "string", true),
    e(Filter, "multiply", "value | multiply(factor)", "{{ states('sensor.power') | float(0) | multiply(0.001) }}", "number", true),
    e(Filter, "is_defined", "value | is_defined", "{{ trigger.to_state | is_defined }}", "boolean", true),
    // ---- builtin filters
    e(Filter, "safe", "value | safe", "{{ '<b>' | safe }}", "string", false),
    e(Filter, "escape", "value | escape", "{{ '<b>' | escape }}", "string", false),
    alias(Filter, "e", "escape", "value | e", "{{ '<b>' | e }}", "string"),
    e(Filter, "lower", "text | lower", "{{ states('sun.sun') | lower }}", "string", false),
    e(Filter, "upper", "text | upper", "{{ states('sun.sun') | upper }}", "string", false),
    e(Filter, "title", "text | title", "{{ 'living room' | title }}", "string", false),
    e(Filter, "capitalize", "text | capitalize", "{{ 'hello world' | capitalize }}", "string", false),
    e(Filter, "replace", "text | replace(old, new[, count])", "{{ states('sun.sun') | replace('_', ' ') }}", "string", false),
    e(Filter, "length", "value | length", "{{ states.light | list | length }}", "number", false),
    alias(Filter, "count", "length", "value | count", "{{ states.light | list | count }}", "number"),
    e(Filter, "dictsort", "mapping | dictsort", "{{ dict(b=2, a=1) | dictsort }}", "list", false),
    e(Filter, "items", "mapping | items", "{% for k, v in states.sun.sun.attributes | items %}{{ k }} {% endfor %}", "list", false),
    e(Filter, "reverse", "value | reverse", "{{ [1, 2, 3] | reverse | list }}", "list", false),
    e(Filter, "trim", "text | trim([chars])", "{{ '  on ' | trim }}", "string", false),
    e(Filter, "join", "list | join([separator[, attribute]])", "{{ states.light | map(attribute='name') | join(', ') }}", "string", false),
    e(Filter, "split", "text | split([separator[, max]])", "{{ 'a,b' | split(',') | list }}", "list", false),
    e(Filter, "lines", "text | lines", "{{ 'a\\nb' | lines | count }}", "list", false),
    e(Filter, "default", "value | default(fallback[, boolean])", "{{ state_attr('sun.sun', 'nope') | default('n/a', true) }}", "any", false),
    alias(Filter, "d", "default", "value | d(fallback[, boolean])", "{{ trigger.from_state | d('none') }}", "any"),
    e(Filter, "round", "number | round([precision[, method]])", "{{ states('sensor.outdoor_temperature') | float(0) | round(1) }}", "number", false),
    e(Filter, "abs", "number | abs", "{{ -3 | abs }}", "number", false),
    e(Filter, "attr", "value | attr(name)", "{{ states.sun.sun | attr('state') }}", "any", false),
    e(Filter, "first", "list | first", "{{ states.light | first }}", "any", false),
    e(Filter, "last", "list | last", "{{ states.light | last }}", "any", false),
    e(Filter, "min", "list | min([attribute])", "{{ [3, 1, 2] | min }}", "any", false),
    e(Filter, "max", "list | max([attribute])", "{{ [3, 1, 2] | max }}", "any", false),
    e(
        Filter,
        "sort",
        "list | sort([reverse][, attribute])",
        "{{ states.sensor | sort(attribute='state') | map(attribute='entity_id') | list }}",
        "list",
        false,
    ),
    e(Filter, "list", "value | list", "{{ states.light | list | count }}", "list", false),
    e(Filter, "string", "value | string", "{{ 21 | string }}", "string", false),
    e(Filter, "batch", "list | batch(count[, fill])", "{{ [1, 2, 3] | batch(2) | list }}", "list", false),
    e(Filter, "slice", "list | slice(count[, fill])", "{{ [1, 2, 3] | slice(2) | list }}", "list", false),
    e(Filter, "sum", "list | sum([attribute])", "{{ [1, 2, 3] | sum }}", "number", false),
    e(Filter, "indent", "text | indent(width[, first[, blank]])", "{{ 'a\\nb' | indent(2) }}", "string", false),
    e(Filter, "select", "list | select(test[, arg])", "{{ [1, 2, 3] | select('odd') | list }}", "list", false),
    e(Filter, "reject", "list | reject(test[, arg])", "{{ [1, 2, 3] | reject('odd') | list }}", "list", false),
    e(
        Filter,
        "selectattr",
        "list | selectattr(attribute[, test[, arg]])",
        "{{ states.light | selectattr('state', 'eq', 'on') | list | count }}",
        "list",
        false,
    ),
    e(
        Filter,
        "rejectattr",
        "list | rejectattr(attribute[, test[, arg]])",
        "{{ states.light | rejectattr('state', 'eq', 'on') | list | count }}",
        "list",
        false,
    ),
    e(Filter, "map", "list | map(filter | attribute=name)", "{{ states.light | map(attribute='entity_id') | list }}", "list", false),
    e(
        Filter,
        "groupby",
        "list | groupby(attribute)",
        "{% for g in states.light | groupby('state') %}{{ g.grouper }}: {{ g.list | count }} {% endfor %}",
        "list",
        false,
    ),
    e(Filter, "unique", "list | unique([attribute])", "{{ [1, 1, 2] | unique | list }}", "list", false),
    e(Filter, "chain", "list | chain(other, …)", "{{ [1] | chain([2]) | list }}", "list", false),
    e(Filter, "zip", "list | zip(other, …)", "{{ [1, 2] | zip(['a', 'b']) | list }}", "list", false),
    e(Filter, "pprint", "value | pprint", "{{ states.sun.sun.attributes | pprint }}", "string", false),
    e(Filter, "format", "format_text | format(args…)", "{{ '%s is %s' | format('sun', states('sun.sun')) }}", "string", false),
    e(Filter, "tojson", "value | tojson([indent])", "{{ states.sun.sun.attributes | tojson }}", "string", false),
    // ---- tests (`value is name`)
    e(Test, "defined", "value is defined", "{{ trigger is defined }}", "boolean", false),
    e(Test, "undefined", "value is undefined", "{{ trigger is undefined }}", "boolean", false),
    e(Test, "none", "value is none", "{{ state_attr('sun.sun', 'nope') is none }}", "boolean", false),
    e(Test, "safe", "value is safe", "{{ '<b>' | safe is safe }}", "boolean", false),
    alias(Test, "escaped", "safe", "value is escaped", "{{ '<b>' | e is escaped }}", "boolean"),
    e(Test, "boolean", "value is boolean", "{{ true is boolean }}", "boolean", false),
    e(Test, "odd", "number is odd", "{{ 3 is odd }}", "boolean", false),
    e(Test, "even", "number is even", "{{ 4 is even }}", "boolean", false),
    e(Test, "divisibleby", "number is divisibleby(n)", "{{ 9 is divisibleby(3) }}", "boolean", false),
    e(Test, "number", "value is number", "{{ states('sensor.power') | float(none) is number }}", "boolean", false),
    e(Test, "integer", "value is integer", "{{ 3 is integer }}", "boolean", false),
    alias(Test, "int", "integer", "value is int", "{{ 3 is int }}", "boolean"),
    e(Test, "float", "value is float", "{{ 2.5 is float }}", "boolean", false),
    e(Test, "string", "value is string", "{{ states('sun.sun') is string }}", "boolean", false),
    e(Test, "sequence", "value is sequence", "{{ [1] is sequence }}", "boolean", false),
    e(Test, "iterable", "value is iterable", "{{ states.light is iterable }}", "boolean", false),
    e(Test, "mapping", "value is mapping", "{{ states.sun.sun.attributes is mapping }}", "boolean", false),
    e(Test, "startingwith", "text is startingwith(prefix)", "{{ 'light.kitchen' is startingwith('light.') }}", "boolean", false),
    e(Test, "endingwith", "text is endingwith(suffix)", "{{ 'sensor.power' is endingwith('power') }}", "boolean", false),
    e(Test, "lower", "text is lower", "{{ 'on' is lower }}", "boolean", false),
    e(Test, "upper", "text is upper", "{{ 'ON' is upper }}", "boolean", false),
    e(Test, "sameas", "value is sameas(other)", "{{ none is sameas(none) }}", "boolean", false),
    e(Test, "eq", "value is eq(other)", "{{ states.light | selectattr('state', 'eq', 'on') | list | count }}", "boolean", false),
    alias(Test, "equalto", "eq", "value is equalto(other)", "{{ 1 is equalto(1) }}", "boolean"),
    e(Test, "ne", "value is ne(other)", "{{ states.light | selectattr('state', 'ne', 'unavailable') | list | count }}", "boolean", false),
    e(Test, "lt", "value is lt(other)", "{{ 1 is lt(2) }}", "boolean", false),
    alias(Test, "lessthan", "lt", "value is lessthan(other)", "{{ 1 is lessthan(2) }}", "boolean"),
    e(Test, "le", "value is le(other)", "{{ 2 is le(2) }}", "boolean", false),
    e(Test, "gt", "value is gt(other)", "{{ 3 is gt(2) }}", "boolean", false),
    alias(Test, "greaterthan", "gt", "value is greaterthan(other)", "{{ 3 is greaterthan(2) }}", "boolean"),
    e(Test, "ge", "value is ge(other)", "{{ 2 is ge(2) }}", "boolean", false),
    e(Test, "in", "value is in(list)", "{{ states('sun.sun') is in(['above_horizon', 'below_horizon']) }}", "boolean", false),
    e(Test, "true", "value is true", "{{ is_state('light.kitchen', 'on') is true }}", "boolean", false),
    e(Test, "false", "value is false", "{{ is_state('light.kitchen', 'on') is false }}", "boolean", false),
    e(Test, "filter", "name is filter", "{{ 'float' is filter }}", "boolean", false),
    e(Test, "test", "name is test", "{{ 'odd' is test }}", "boolean", false),
    // ---- fields of a state (`states.light.x`, `expand(…)` items, `trigger.to_state`)
    e(Property, "state", "<state>.state", "{{ states.sun.sun.state }}", "string", true),
    e(Property, "attributes", "<state>.attributes", "{{ states.sun.sun.attributes.elevation }}", "mapping", true),
    e(Property, "entity_id", "<state>.entity_id", "{{ states.light | map(attribute='entity_id') | list }}", "string", true),
    e(Property, "last_changed", "<state>.last_changed", "{{ states.sun.sun.last_changed }}", "string", true),
    e(Property, "last_updated", "<state>.last_updated", "{{ states.sun.sun.last_updated }}", "string", true),
    // ---- datetime (`now()`, `utcnow()`, `as_datetime(…)`)
    e(Property, "year", "<datetime>.year", "{{ now().year }}", "number", true),
    e(Property, "month", "<datetime>.month", "{{ now().month }}", "number", true),
    e(Property, "day", "<datetime>.day", "{{ now().day }}", "number", true),
    e(Property, "hour", "<datetime>.hour", "{{ now().hour }}", "number", true),
    e(Property, "minute", "<datetime>.minute", "{{ now().minute }}", "number", true),
    e(Property, "second", "<datetime>.second", "{{ now().second }}", "number", true),
    e(Property, "weekday", "<datetime>.weekday", "{{ now().weekday }}", "number", true),
    e(Property, "isoweekday", "<datetime>.isoweekday", "{{ now().isoweekday }}", "number", true),
    e(Property, "date", "<datetime>.date", "{{ now().date }}", "string", true),
    e(Property, "time", "<datetime>.time", "{{ now().time }}", "string", true),
    e(Method, "strftime", "<datetime>.strftime(format)", "{{ now().strftime('%A %H:%M') }}", "string", true),
    e(Method, "isoformat", "<datetime>.isoformat()", "{{ now().isoformat() }}", "string", true),
    e(Method, "timestamp", "<datetime>.timestamp()", "{{ now().timestamp() }}", "number", true),
];

/// English description of an entry (the key itself when the catalog lacks it).
pub fn describe(entry: &Entry) -> String {
    let key = entry.key();
    i18n::en_catalog().get(&key).cloned().unwrap_or(key)
}

/// The JSON reference: `{ entries: [{kind, name, signature, example, returns, hub, alias_of?,
/// description, i18n: {description: key}}] }`.
pub fn reference() -> Value {
    let entries: Vec<Value> = ENTRIES
        .iter()
        .map(|en| {
            let key = en.key();
            let mut v = json!({
                "kind": en.kind.as_str(),
                "name": en.name,
                "signature": en.signature,
                "example": en.example,
                "returns": en.returns,
                "hub": en.hub,
                "description": describe(en),
                "i18n": { "description": key },
            });
            if let Some(a) = en.alias_of {
                v["alias_of"] = json!(a);
            }
            v
        })
        .collect();
    json!({ "entries": entries })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const SOURCE: &str = include_str!("../template.rs");

    /// Names registered in `build_env` via `env.add_<what>("name", …)`.
    fn registered(what: &str) -> BTreeSet<String> {
        let re = regex::Regex::new(&format!(r#"env\.add_{what}\("([a-z_]+)""#)).expect("regex");
        re.captures_iter(SOURCE).map(|c| c[1].to_owned()).collect()
    }

    fn listed(kind: Kind) -> BTreeSet<String> {
        ENTRIES.iter().filter(|e| e.kind == kind).map(|e| e.name.to_owned()).collect()
    }

    #[test]
    fn every_registered_function_is_listed() {
        // The engine's own registry: every global function (hub + minijinja builtins).
        let env_globals: BTreeSet<String> = super::super::env_globals().into_iter().collect();
        let fns = listed(Function);
        for g in &env_globals {
            assert!(fns.contains(g), "template function `{g}` is registered but missing from template/help.rs");
        }
        for f in &fns {
            assert!(env_globals.contains(f), "template/help.rs lists function `{f}` the engine does not have");
        }
        for f in registered("function") {
            assert!(fns.contains(&f), "{f}");
        }
    }

    #[test]
    fn every_registered_filter_and_test_is_listed() {
        let filters = listed(Filter);
        for f in registered("filter") {
            assert!(filters.contains(&f), "template filter `{f}` is registered but missing from template/help.rs");
        }
        let tests = listed(Test);
        for t in registered("test") {
            assert!(tests.contains(&t), "template test `{t}` is registered but missing from template/help.rs");
        }
        // Everything listed really exists in the engine (`is filter` / `is test`).
        for (kind, test) in [(Filter, "filter"), (Test, "test")] {
            for name in listed(kind) {
                let out = super::super::ENV.render_str(&format!("{{{{ '{name}' is {test} }}}}"), ()).expect("render");
                assert_eq!(out, "True", "{test} `{name}` is listed but not known to the engine");
            }
        }
    }

    #[test]
    fn globals_are_in_every_template() {
        let (h, _d) = crate::testkit::hub();
        let out = crate::template::render(&h, "{{ states is defined }}", &Default::default()).unwrap();
        assert_eq!(out, "True");
    }

    #[test]
    fn descriptions_have_keys_in_all_catalogs() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../ui/src/locales");
        for loc in crate::i18n::LOCALES {
            let path = format!("{root}/{}/hub.json", loc.code);
            let cat: std::collections::HashMap<String, String> = serde_json::from_str(&std::fs::read_to_string(&path).expect("catalog")).expect("json");
            for en in ENTRIES {
                let key = en.key();
                let text = cat.get(&key).unwrap_or_else(|| panic!("{path}: missing {key}"));
                assert!(!text.trim().is_empty(), "{path}: empty {key}");
                assert!(!text.contains('{') && !text.contains('}'), "{path}: {key} has braces");
            }
        }
        // No duplicate (kind, name).
        let mut seen = BTreeSet::new();
        for en in ENTRIES {
            assert!(seen.insert((en.kind.as_str(), en.name)), "duplicate {}", en.name);
            if let Some(a) = en.alias_of {
                assert!(ENTRIES.iter().any(|o| o.kind == en.kind && o.name == a && o.alias_of.is_none()), "alias {} of unknown {a}", en.name);
            }
        }
    }

    #[test]
    fn reference_json_shape() {
        let v = reference();
        let entries = v["entries"].as_array().unwrap();
        assert_eq!(entries.len(), ENTRIES.len());
        let st = entries.iter().find(|e| e["name"] == "state_attr").unwrap();
        assert_eq!(st["kind"], "function");
        assert_eq!(st["i18n"]["description"], "template.fn.state_attr");
        assert!(!st["description"].as_str().unwrap().starts_with("template."));
    }
}
