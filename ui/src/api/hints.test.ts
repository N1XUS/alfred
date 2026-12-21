// Unit tests for AI answer-card hints: kind guards, tool parsing, de-dupe and per-kind caps (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { answerHints, chipEntities, HINT_KINDS, hintsFromTools, isHint, MAX_CARDS_PER_KIND, MAX_ENTITY_CHIPS } from "./hints.ts";

const tool = (ui_hint: unknown) => ({ output: { ok: true, ui_hint } });

describe("isHint", () => {
  it("knows every answer-card kind", () => {
    for (const k of ["entities", "chart", "camera", "agenda", "weather", "firmware", "location", "prices", "media", "diagnostics"]) assert.ok(HINT_KINDS.has(k), k);
  });

  it("accepts well-formed answer cards", () => {
    const ok = [
      { kind: "entities", entities: [{ entity_id: "light.a", name: "A" }] },
      { kind: "chart", source: "history", entity_ids: ["sensor.t"], hours: 24 },
      { kind: "chart", source: "statistics", entity_ids: ["sensor.t"], period: "5minute", start: "2026-12-10T00:00:00Z", end: "2026-12-11T00:00:00Z" },
      { kind: "camera", entity_id: "camera.door" },
      { kind: "agenda", entity_id: "calendar.family", start: null, end: null },
      { kind: "weather", entity_id: "weather.home", forecast_type: "daily" },
      { kind: "firmware", entity_ids: ["update.a"] },
      { kind: "location", entity_ids: ["person.anna"] },
      { kind: "prices", entity_id: "sensor.price" },
      { kind: "prices", entity_id: "sensor.price", window: { start: "a", end: "b" } },
      { kind: "media", entity_id: "media_player.tv" },
      { kind: "diagnostics", scope: "hub", id: null },
      { kind: "diagnostics", scope: "device", id: "dev1" },
    ];
    for (const h of ok) assert.ok(isHint(h), JSON.stringify(h));
  });

  it("accepts a setup card for a known step only", () => {
    assert.ok(isHint({ kind: "setup", step: "ai" }));
    assert.ok(isHint({ kind: "setup", step: "zones" }));
    assert.ok(!isHint({ kind: "setup" }));
    assert.ok(!isHint({ kind: "setup", step: "teleporter" }));
    // A reply-level setup hint survives answerHints (it is not a tool result).
    assert.deepEqual(answerHints([], [{ kind: "setup", step: "ai" }, { kind: "setup", step: "ai" }]), [{ kind: "setup", step: "ai" }]);
  });

  it("rejects unknown kinds and shapes a card cannot render", () => {
    const bad = [
      null,
      "chart",
      { kind: "nope" },
      { kind: "entities", entities: [] },
      { kind: "chart", source: "history", entity_ids: [], hours: 24 },
      { kind: "chart", source: "history", entity_ids: ["sensor.t"] },
      { kind: "chart", source: "statistics", entity_ids: ["sensor.t"], period: "year", start: "a", end: "b" },
      { kind: "camera" },
      { kind: "camera", entity_id: "" },
      { kind: "firmware", entity_ids: "update.a" },
      { kind: "prices", entity_id: "sensor.price", window: { start: "a" } },
      { kind: "diagnostics", scope: "device", id: null },
      { kind: "diagnostics", scope: "everything", id: null },
    ];
    for (const h of bad) assert.equal(isHint(h), false, JSON.stringify(h));
  });
});

describe("hintsFromTools", () => {
  it("reads ui_hint and MCP structuredContent.ui_hint, skips the rest", () => {
    const tools = [
      tool({ kind: "camera", entity_id: "camera.door" }),
      { output: { structuredContent: { ui_hint: { kind: "media", entity_id: "media_player.tv" } } } },
      { output: "truncated text" },
      { output: null },
      tool({ kind: "camera" }),
    ];
    assert.deepEqual(
      hintsFromTools(tools).map((h) => h.kind),
      ["camera", "media"],
    );
  });

  it("keeps only the latest house plan preview", () => {
    const tools = [tool({ kind: "house_plan", draft_id: "a" }), tool({ kind: "house_plan", draft_id: "b" })];
    assert.deepEqual(hintsFromTools(tools), [{ kind: "house_plan", draft_id: "b" }]);
  });
});

describe("answerHints", () => {
  it("de-duplicates the same card from tools and reply hints", () => {
    const cam = { kind: "camera", entity_id: "camera.door" };
    const out = answerHints([tool(cam), tool(cam)], [cam, { kind: "bogus" }]);
    assert.deepEqual(out, [cam]);
  });

  it("treats the same chart asked twice as one card", () => {
    const a = { kind: "chart", source: "history", entity_ids: ["sensor.t"], hours: 24 };
    const b = { kind: "chart", source: "history", entity_ids: ["sensor.t"], hours: 48 };
    assert.equal(answerHints([tool(a), tool(b)]).length, 1);
  });

  it(`caps every answer-card kind at ${MAX_CARDS_PER_KIND}`, () => {
    const tools = ["a", "b", "c", "d"].map((x) => tool({ kind: "camera", entity_id: `camera.${x}` }));
    tools.push(tool({ kind: "weather", entity_id: "weather.home" }));
    const out = answerHints(tools);
    assert.deepEqual(
      out.map((h) => (h as { entity_id: string }).entity_id),
      ["camera.a", "camera.b", "weather.home"],
    );
  });

  it("does not cap change chips", () => {
    const tools = [1, 2, 3].map((i) => tool({ kind: "config_changed", summary: `s${i}`, undo_id: null }));
    assert.equal(answerHints(tools).length, 3);
  });
});

describe("chipEntities", () => {
  it("merges changed and answered entities by id, answered ones capped", () => {
    const many = Array.from({ length: 9 }, (_, i) => ({ entity_id: `light.l${i}`, name: `L${i}` }));
    const hints = answerHints([
      tool({ kind: "entities_changed", entities: [{ entity_id: "light.l0", name: "L0", state: "on" }] }),
      tool({ kind: "entities", entities: many }),
    ]);
    const chips = chipEntities(hints);
    assert.equal(chips[0].entity_id, "light.l0");
    assert.equal(new Set(chips.map((c) => c.entity_id)).size, chips.length);
    assert.ok(chips.length <= MAX_ENTITY_CHIPS + 1);
  });
});
