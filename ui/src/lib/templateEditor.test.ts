// Unit tests for the template editor helpers and the template "Explain with Alfred" question (`npm test`).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import type { State } from "../api/types.ts";
import { EXPLAIN_ENTITY_CAP, templateExplainPrompt, templateRefs, type ExplainHome } from "./devExplain.ts";
import { setCatalog } from "./i18n.ts";
import { byteToIndex, completionContext, errorRange, helpFor, snippetFor, tagStart, tokenAt, type TemplateHelpEntry } from "./templateEditor.ts";

const en = JSON.parse(readFileSync(new URL("../locales/en/developer.json", import.meta.url), "utf8")) as Record<string, string>;
setCatalog("en", Object.fromEntries(Object.entries(en).map(([k, v]) => [`developer.${k}`, v])));

/** Context at the `|` marker (removed from the text). */
function ctxAt(src: string) {
  const pos = src.indexOf("|^");
  const marker = pos >= 0 ? pos : src.indexOf("^");
  const text = src.replace("|^", "|").replace("^", "");
  return completionContext(text, pos >= 0 ? pos + 1 : marker);
}

describe("completion context", () => {
  it("is null outside tags and in comments", () => {
    assert.equal(ctxAt("Hello sta^"), null);
    assert.equal(ctxAt("{# states('^ #}"), null);
    assert.equal(ctxAt("{{ 1 }} after^"), null);
    assert.equal(tagStart("{{ a }} {% b", 12), 8);
  });

  it("completes entity ids inside states('…'), is_state, expand", () => {
    assert.deepEqual(ctxAt("{{ states('light.ki^"), { kind: "entity", from: 11, prefix: "light.ki" });
    assert.equal(ctxAt("{{ is_state(\"sun.^")!.kind, "entity");
    assert.equal(ctxAt("{{ expand('a.b', 'li^")!.kind, "entity");
    assert.equal(ctxAt("{{ expand(['a.b', 'li^")!.kind, "entity");
    assert.equal(ctxAt("{% if has_value('^")!.kind, "entity");
    // A string that takes no id.
    assert.equal(ctxAt("{{ is_state('light.x', 'o^"), null);
    assert.equal(ctxAt("{{ 'plain ^"), null);
  });

  it("completes the attribute (second argument of state_attr) of the first argument's entity", () => {
    assert.deepEqual(ctxAt("{{ state_attr('sun.sun', 'ele^"), { kind: "attribute", from: 26, prefix: "ele", entityId: "sun.sun" });
    assert.equal(ctxAt("{{ is_state_attr('climate.hall', '^")!.kind, "attribute");
  });

  it("completes areas in area_entities('…')", () => {
    assert.deepEqual(ctxAt("{{ area_entities('kit^"), { kind: "area", from: 18, prefix: "kit" });
  });

  it("completes after `|`, `is`, `states.` and members", () => {
    assert.deepEqual(ctxAt("{{ x |^"), { kind: "filter", from: 6, prefix: "" });
    assert.deepEqual(ctxAt("{{ x | flo^"), { kind: "filter", from: 7, prefix: "flo" });
    assert.equal(ctxAt("{{ x is def^")!.kind, "test");
    assert.equal(ctxAt("{{ x is not ^")!.kind, "test");
    assert.deepEqual(ctxAt("{{ states.li^"), { kind: "domain", from: 10, prefix: "li" });
    assert.deepEqual(ctxAt("{{ states.light.^"), { kind: "object", from: 16, prefix: "", domain: "light" });
    assert.equal(ctxAt("{{ states.light.kitchen.st^")!.kind, "state_field");
    assert.equal(ctxAt("{{ now().ho^")!.kind, "member");
    assert.deepEqual(ctxAt("{{ sta^"), { kind: "name", from: 3, prefix: "sta" });
    assert.equal(ctxAt("{{ 12^"), null);
  });
});

describe("token at cursor", () => {
  const tpl = "{{ states('light.kitchen') | float(0) is number and states.sensor.temp.state and now().hour }}";
  it("finds entity ids in strings and states.domain.id paths", () => {
    assert.deepEqual(tokenAt(tpl, tpl.indexOf("kitchen")), { kind: "entity", id: "light.kitchen", from: 11, to: 24 });
    const p = tpl.indexOf("temp");
    assert.equal((tokenAt(tpl, p) as { id: string }).id, "sensor.temp");
    assert.equal((tokenAt(tpl, tpl.indexOf("sensor")) as { id: string }).id, "sensor.temp");
  });
  it("tells functions, filters, tests and members apart", () => {
    assert.deepEqual(tokenAt(tpl, 5), { kind: "name", name: "states", from: 3, to: 9 });
    assert.equal(tokenAt(tpl, tpl.indexOf("float") + 1)!.kind, "filter");
    assert.equal(tokenAt(tpl, tpl.indexOf("number"))!.kind, "test");
    assert.equal(tokenAt(tpl, tpl.indexOf("hour"))!.kind, "member");
    assert.equal(tokenAt("plain states", 8), null);
  });
  it("looks entries up by role", () => {
    const help = [entry("function", "now"), entry("filter", "float"), entry("test", "float")];
    assert.equal(helpFor(help, { kind: "filter", name: "float" })?.kind, "filter");
    assert.equal(helpFor(help, { kind: "test", name: "float" })?.kind, "test");
    assert.equal(helpFor(help, { kind: "name", name: "float" }), undefined);
  });
});

describe("error range", () => {
  it("maps the hub's byte range to text indexes", () => {
    const text = "é {{ 1 + }}";
    assert.equal(byteToIndex(text, 3), 2); // é is 2 bytes
    assert.deepEqual(errorRange(text, { start: 9, end: 12 }), [8, 11]);
    // Empty range: at least one character.
    assert.deepEqual(errorRange("ab", { start: 1, end: 1 }), [1, 2]);
  });
  it("falls back to the line (field or message)", () => {
    const text = "a\n{{ x | float }}\nc";
    assert.deepEqual(errorRange(text, { line: 2 }), [2, 17]);
    assert.deepEqual(errorRange(text, { message: "template error: invalid operation (in <string>:3)" }), [18, 19]);
    assert.equal(errorRange(text, { message: "boom" }), null);
    assert.equal(errorRange(text, { line: 9 }), null);
  });
  it("snippets put the cursor inside quotes for id arguments", () => {
    assert.deepEqual(snippetFor({ kind: "function", name: "states", signature: "" }), { text: "states('')", cursor: 8 });
    assert.deepEqual(snippetFor({ kind: "function", name: "now", signature: "" }), { text: "now()", cursor: 4 });
    assert.deepEqual(snippetFor({ kind: "filter", name: "float", signature: "" }), { text: " | float", cursor: 8 });
  });
});

function entry(kind: TemplateHelpEntry["kind"], name: string, hub = true): TemplateHelpEntry {
  return { kind, name, signature: `${name}(…)`, example: "", returns: "any", hub, description: `does ${name}` };
}

const st = (entity_id: string, state: string, name?: string): State => ({
  entity_id,
  state,
  attributes: name ? { friendly_name: name } : {},
  last_changed: "2026-12-13T08:00:00Z",
  last_updated: "2026-12-13T08:00:00Z",
});

function home(states: State[]): ExplainHome {
  return {
    state: (id) => states.find((s) => s.entity_id === id),
    domain: (d) => states.filter((s) => s.entity_id.startsWith(`${d}.`)),
    name: (id, s) => String(s?.attributes.friendly_name ?? id),
  };
}

describe("template explain prompt", () => {
  it("extracts quoted ids, states.domain.id and whole domains", () => {
    const r = templateRefs("{{ states('sun.sun') }} {{ states.sensor.temp.state }} {{ states.light | list }} {% set ns = namespace(n=0) %}{{ ns.n }} {{ states.sun.sun.attributes }}");
    assert.deepEqual(
      r.entities.map((e) => e.id),
      ["sun.sun", "sensor.temp"],
    );
    assert.deepEqual(r.domains, ["light"]);
  });

  it("describes the entities in this home, marks the ones the user can't see, adds the reference", () => {
    // lock.front exists in the house but is not in this user's (permission-filtered) store.
    const q = templateExplainPrompt({
      template: "{{ states.light | selectattr('state', 'eq', 'on') | list | count }} {{ states('lock.front') }} {{ ns.n }}",
      result: "2 unknown",
      error: "",
      help: [entry("function", "states"), entry("filter", "selectattr", false), entry("filter", "float"), entry("filter", "count", false), { ...entry("filter", "e", false), alias_of: "escape" }],
      home: home([st("light.kitchen", "on", "Kitchen"), st("light.hall", "on", "Hall"), st("light.bed", "off")]),
      language: "Українська",
    });
    assert.match(q, /Answer in Українська/);
    assert.match(q, /```jinja\n\{\{ states\.light/);
    assert.match(q, /Alfred rendered it as:\n```\n2 unknown/);
    assert.match(q, /states\.light: 3 entities \(2 on, 1 off\)/);
    assert.match(q, /light\.kitchen "Kitchen" = on/);
    assert.match(q, /lock\.front: not found, or not visible to me/);
    assert.doesNotMatch(q, /^- ns\.n/m);
    assert.match(q, /- filter selectattr\(…\): does selectattr/);
    assert.doesNotMatch(q, /filter float\(…\)/); // not used by the template
    assert.match(q, /Other Alfred template functions and filters: states, float\./);
    assert.match(q, /line by line/);
  });

  it("caps the entity list and counts the rest", () => {
    const many = Array.from({ length: 50 }, (_, i) => st(`sensor.s${i}`, String(i)));
    const tpl = many.map((s) => `{{ states('${s.entity_id}') }}`).join("");
    const q = templateExplainPrompt({ template: tpl, result: "", error: "", help: [], home: home(many), language: "English" });
    const listed = q.split("\n").filter((l) => /^- sensor\.s\d+ /.test(l));
    assert.equal(listed.length, EXPLAIN_ENTITY_CAP);
    assert.match(q, /and 20 more entities not listed/);
  });

  it("sends the error instead of a result", () => {
    const q = templateExplainPrompt({ template: "{{ 1 + }}", result: null, error: "template syntax: unexpected end", help: [], home: home([]), language: "English" });
    assert.match(q, /It failed with: template syntax: unexpected end/);
    assert.doesNotMatch(q, /rendered it as/);
  });
});
