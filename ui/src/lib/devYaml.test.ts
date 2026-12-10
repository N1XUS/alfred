// Unit tests for the developer tools' YAML subset (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { readFileSync } from "node:fs";
import { detectFormat, dumpYaml, formatData, parseAny, parseData, parseYaml, YamlError } from "./devYaml.ts";
import { setCatalog } from "./i18n.ts";

// The English developer catalog, so error messages read as in the UI (without it t() returns the keys).
const en = JSON.parse(readFileSync(new URL("../locales/en/developer.json", import.meta.url), "utf8")) as Record<string, string>;
setCatalog("en", Object.fromEntries(Object.entries(en).map(([k, v]) => [`developer.${k}`, v])));

describe("parseYaml", () => {
  it("reads flat mappings with typed scalars", () => {
    assert.deepEqual(parseYaml("entity_id: light.kitchen\nbrightness_pct: 40\nflash: true\nnote: null\nratio: 0.5"), {
      entity_id: "light.kitchen",
      brightness_pct: 40,
      flash: true,
      note: null,
      ratio: 0.5,
    });
  });

  it("keeps leading-zero numbers, times and urls as text", () => {
    assert.deepEqual(parseYaml("code: 007\nat: 08:00\nurl: http://x/y"), { code: "007", at: "08:00", url: "http://x/y" });
  });

  it("reads nested mappings and sequences, incl. a list at the key's indent", () => {
    const src = "target:\n  entity_id:\n    - light.a\n    - light.b\nrgb_color: [255, 0, 0]\nitems:\n- one\n- two";
    assert.deepEqual(parseYaml(src), { target: { entity_id: ["light.a", "light.b"] }, rgb_color: [255, 0, 0], items: ["one", "two"] });
  });

  it("reads `- key: value` items", () => {
    assert.deepEqual(parseYaml("- service: light.turn_on\n  data:\n    x: 1\n- delay: 5"), [{ service: "light.turn_on", data: { x: 1 } }, { delay: 5 }]);
  });

  it("reads quotes and comments", () => {
    assert.deepEqual(parseYaml("# header\na: \"x # not a comment\" # comment\nb: 'it''s'\nc: it's fine\n\"d e\": 1"), {
      a: "x # not a comment",
      b: "it's",
      c: "it's fine",
      "d e": 1,
    });
  });

  it("reads flow mappings and nested flow", () => {
    assert.deepEqual(parseYaml("data: {a: 1, b: [x, \"y\"], c: {}}"), { data: { a: 1, b: ["x", "y"], c: {} } });
  });

  it("reads block scalars", () => {
    assert.deepEqual(parseYaml("message: |\n  line 1\n  line 2\nnext: 1"), { message: "line 1\nline 2\n", next: 1 });
    assert.deepEqual(parseYaml("message: >-\n  a\n  b\n"), { message: "a b" });
  });

  it("refuses what it does not support, with a line number", () => {
    assert.throws(() => parseYaml("a: 1\na: 2"), /Line 2: duplicate key/);
    assert.throws(() => parseYaml("a: 1\n   b: 2"), /Line 2/);
    assert.throws(() => parseYaml("a: *ref"), /aliases/);
    assert.throws(() => parseYaml("a: [1, 2"), /expected/);
    assert.throws(() => parseYaml("a: 1\n---\nb: 2"), /one document/);
  });

  it("errors carry a code, params and line for translation", () => {
    assert.throws(
      () => parseYaml("a: 1\na: 2"),
      (e: unknown) => e instanceof YamlError && e.code === "duplicate_key" && e.params.key === "a" && e.line === 2,
    );
    // An inline value's error learns the line of the mapping entry.
    assert.throws(
      () => parseYaml("x: 1\na: *ref"),
      (e: unknown) => e instanceof YamlError && e.code === "unsupported" && e.line === 2 && e.message === "Line 2: anchors, aliases and tags are not supported (*ref)",
    );
  });

  it("empty text is null", () => {
    assert.equal(parseYaml("  \n# only a comment\n"), null);
  });
});

describe("dumpYaml", () => {
  it("round-trips nested data", () => {
    const v = {
      entity_id: ["light.a", "light.b"],
      data: { brightness_pct: 40, name: "08:00", empty: "", flag: false, list: [{ a: 1, b: [1, 2] }, "x"] },
      quoted: "yes: no",
      tricky: "true",
      none: null,
      obj: {},
      arr: [],
    };
    assert.deepEqual(parseYaml(dumpYaml(v)), v);
  });

  it("writes short scalar lists in flow style", () => {
    assert.equal(dumpYaml({ rgb_color: [255, 0, 0] }), "rgb_color: [255, 0, 0]");
  });

  it("quotes strings that would read back as another type", () => {
    assert.equal(dumpYaml({ a: "1", b: "null", c: "- x" }), 'a: "1"\nb: "null"\nc: "- x"');
  });
});

describe("data fields", () => {
  it("detects the format", () => {
    assert.equal(detectFormat('  {"a": 1}'), "json");
    assert.equal(detectFormat("a: 1"), "yaml");
  });

  it("parses JSON, YAML and YAML flow in braces", () => {
    assert.deepEqual(parseData('{"a": 1}'), { a: 1 });
    assert.deepEqual(parseData("a: 1"), { a: 1 });
    assert.deepEqual(parseData("{a: 1}"), { a: 1 });
    assert.deepEqual(parseData(""), {});
  });

  it("refuses lists and scalars as data", () => {
    assert.throws(() => parseData("[1, 2]"), /mapping/);
    assert.throws(() => parseData("hello"), /mapping/);
  });

  it("reports bad JSON", () => {
    assert.throws(() => parseAny('{"a": }'), /Invalid JSON/);
  });

  it("formats data in either format", () => {
    assert.equal(formatData({}, "json"), "");
    assert.equal(formatData({ a: 1 }, "json"), '{\n  "a": 1\n}');
    assert.equal(formatData({ a: 1 }, "yaml"), "a: 1");
  });
});
