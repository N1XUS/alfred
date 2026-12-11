// Unit tests for nested hub texts (`npm test`).
import assert from "node:assert/strict";
import { beforeEach, describe, it } from "node:test";
import { hubDeep, renderHubNode } from "./hubDeep.ts";
import { locale, setCatalog } from "./i18n.ts";

beforeEach(() => {
  setCatalog("en", {
    "hub.brief.list.two": "{a} and {b}",
    "hub.brief.change.turned_on": "Turned on {name}",
    "hub.brief.change.closed": "Closed {name}",
    "hub.brief.entry.join": "{first}, {rest}",
    "hub.brief.headline.did": "Alfred did {n, plural, one {# thing} other {# things}} for you since yesterday.",
  });
  setCatalog("uk", {
    "hub.brief.list.two": "{a} і {b}",
    "hub.brief.change.turned_on": "Увімкнено: {name}",
    "hub.brief.change.closed": "Закрито: {name}",
    "hub.brief.entry.join": "{first}, {rest}",
  });
  locale.set("en");
});

describe("hubDeep", () => {
  const item = {
    text: "Turned on Hall and Porch, closed Blinds",
    i18n: {
      text: "brief.entry.join",
      params: {
        first: { key: "brief.change.turned_on", params: { name: { key: "brief.list.two", params: { a: "Hall", b: "Porch" } } } },
        rest: { key: "brief.change.closed", params: { name: "Blinds" }, lower: true },
      },
      why: { key: "brief.unknown" },
    },
    why: "Someone walked in",
  };

  it("renders nested params and lower-cases the joined part", () => {
    assert.equal(hubDeep(item, "text"), "Turned on Hall and Porch, closed Blinds");
    locale.set("uk");
    assert.equal(hubDeep(item, "text"), "Увімкнено: Hall і Porch, закрито: Blinds");
  });

  it("falls back to the English field", () => {
    assert.equal(hubDeep(item, "why"), "Someone walked in");
    const bare: { why: string } = { why: "plain" };
    assert.equal(hubDeep(bare, "why"), "plain");
  });

  it("renders parts with a separator and plain strings", () => {
    assert.equal(renderHubNode({ parts: ["One.", { key: "brief.headline.did", params: { n: 2 } }], sep: " " }), "One. Alfred did 2 things for you since yesterday.");
    assert.equal(renderHubNode("as is"), "as is");
  });
});
