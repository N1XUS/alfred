// Unit tests for the raw dashboard config editor helpers (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { lineRange, parsePath, yamlLineOf } from "./rawConfig.ts";

// As the hub writes it (sequences indented under their key).
const HUB = `id: home
title: Home
views:
  - title: A
    cards:
      - type: tile
        entities:
          - light.a
  - type: sections
    title: B
    sections:
      - type: grid
        cards:
          - type: heading
            title: Hi
          # a comment
          - type: tile
            grid_options:
              columns: 6
          - type: custom:Bad
`;

// As Home Assistant / people often write it (sequences at their key's indent).
const HA = `views:
- title: A
  cards:
  - type: tile
- title: B
  type: sections
  sections:
  - cards:
    - type: heading
    - type: vertical-stack
      cards:
      - type: tile
      - type: "custom:Bad"
`;

describe("parsePath", () => {
  it("splits keys and indexes", () => {
    assert.deepEqual(parsePath("views[1].sections[0].cards[2].type"), ["views", 1, "sections", 0, "cards", 2, "type"]);
    assert.deepEqual(parsePath("cards"), ["cards"]);
  });
});

describe("yamlLineOf", () => {
  it("finds paths in hub-style YAML", () => {
    assert.equal(yamlLineOf(HUB, "views"), 3);
    assert.equal(yamlLineOf(HUB, "views[0]"), 4);
    assert.equal(yamlLineOf(HUB, "views[0].cards[0].entities"), 7);
    assert.equal(yamlLineOf(HUB, "views[1].type"), 9);
    assert.equal(yamlLineOf(HUB, "views[1].sections[0].cards[0]"), 14);
    assert.equal(yamlLineOf(HUB, "views[1].sections[0].cards[1].grid_options.columns"), 19);
    assert.equal(yamlLineOf(HUB, "views[1].sections[0].cards[2]"), 20);
    assert.equal(yamlLineOf(HUB, "dashboard"), 1);
  });
  it("finds paths in HA-style YAML", () => {
    assert.equal(yamlLineOf(HA, "views[1]"), 5);
    assert.equal(yamlLineOf(HA, "views[1].type"), 6);
    assert.equal(yamlLineOf(HA, "views[1].sections[0].cards[1].cards[1]"), 13);
    assert.equal(yamlLineOf(HA, "views[0].cards[0]"), 4);
  });
  it("null when the path is not there or the text is flow style", () => {
    assert.equal(yamlLineOf(HUB, "views[5]"), null);
    assert.equal(yamlLineOf(HUB, "views[0].sections"), null);
    assert.equal(yamlLineOf('{"views": [{"cards": []}]}', "views[0].cards"), null);
  });
});

describe("lineRange", () => {
  it("offsets of a line", () => {
    const t = "a\nbc\nd";
    assert.deepEqual(lineRange(t, 1), [0, 1]);
    assert.deepEqual(lineRange(t, 2), [2, 4]);
    assert.deepEqual(lineRange(t, 3), [5, 6]);
    assert.deepEqual(lineRange(t, 9), [6, 6]);
  });
});
