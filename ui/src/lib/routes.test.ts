// Unit tests for legacy URL redirects and the nav role filter (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { legacyRedirect, visibleNav, type NavNode } from "./routes.ts";

describe("legacyRedirect", () => {
  it("moves the old pages", () => {
    assert.equal(legacyRedirect("/history"), "/logbook/history");
    assert.equal(legacyRedirect("/ai-mcp"), "/settings/assistant");
    assert.equal(legacyRedirect("/settings/ai"), "/settings/assistant");
    assert.equal(legacyRedirect("/settings/ai/models"), "/settings/assistant/models");
  });
  it("leaves current URLs alone", () => {
    for (const p of ["/", "", "/overview", "/heating", "/logbook", "/logbook/history", "/settings", "/settings/assistant", "/settings/system/backups", "/integrations", "/history/x"])
      assert.equal(legacyRedirect(p), null, p);
  });
});

describe("visibleNav", () => {
  interface N extends NavNode {
    id: string;
    items?: N[];
  }
  const tree: N[] = [
    { id: "a", items: [{ id: "a1" }, { id: "a2", admin: true }] },
    { id: "b", admin: true },
    { id: "d", items: [{ id: "d1", admin: true }, { id: "d2", admin: true }] },
    { id: "e" },
  ];
  const ids = (l: N[]): unknown => l.map((n) => (n.items ? [n.id, ids(n.items)] : n.id));
  it("shows everything to admins", () => {
    assert.deepEqual(ids(visibleNav(tree, true)), [["a", ["a1", "a2"]], "b", ["d", ["d1", "d2"]], "e"]);
  });
  it("drops admin entries and emptied groups for members", () => {
    assert.deepEqual(ids(visibleNav(tree, false)), [["a", ["a1"]], "e"]);
  });
  it("keeps label getters on filtered groups", () => {
    let lang = "en";
    const g = { id: "g", get label() { return lang; }, items: [{ id: "x" }, { id: "y", admin: true }] };
    const [out] = visibleNav([g], false) as (typeof g)[];
    lang = "de";
    assert.equal(out!.label, "de");
    assert.equal(g.items.length, 2);
  });
});
