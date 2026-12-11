// Unit tests for dashboard layouts: sections grid, responsive collapse, editor operations (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { DashboardCard, DashboardSection, DashboardView } from "../api/types.ts";
import {
  cardColumns,
  cardRows,
  cardSpan,
  columnsChoice,
  countCards,
  isStack,
  move,
  moveCardToSection,
  newSection,
  sectionSpan,
  sectionWidth,
  setCardColumns,
  setViewType,
  stackDepth,
  viewColumns,
  viewType,
} from "./sections.ts";

const tile = (id: string): DashboardCard => ({ type: "tile", entities: [id] });

describe("view types", () => {
  it("masonry by default; HA panel: true and unknown types", () => {
    assert.equal(viewType({}), "masonry");
    assert.equal(viewType({ type: "sections" }), "sections");
    assert.equal(viewType({ type: "panel" }), "panel");
    assert.equal(viewType({ panel: true }), "panel");
    assert.equal(viewType({ type: "sidebar" }), "masonry");
    assert.equal(viewType({ type: "custom:x" }), "masonry");
  });
  it("stack types", () => {
    assert.ok(isStack("vertical-stack") && isStack("horizontal-stack") && isStack("grid"));
    assert.ok(!isStack("tile"));
  });
});

describe("card grid placement", () => {
  it("columns from grid_options, defaults per type", () => {
    assert.equal(cardColumns({ type: "heading" }), 12);
    assert.equal(cardColumns({ type: "tile" }), 12);
    assert.equal(cardColumns({ type: "widget" }), 6);
    assert.equal(cardColumns({ type: "kpi" }), 6);
    assert.equal(cardColumns({ type: "tile", grid_options: { columns: 3 } }), 3);
    assert.equal(cardColumns({ type: "tile", grid_options: { columns: "full" } }), 12);
    assert.equal(cardColumns({ type: "tile", grid_options: { columns: 40 } }), 12);
    assert.equal(cardColumns({ type: "tile", grid_options: { columns: 0 } }), 1);
    assert.equal(cardRows({ grid_options: { rows: 2 } }), 2);
    assert.equal(cardRows({ grid_options: { rows: "auto" } }), null);
    assert.equal(cardRows({}), null);
  });
  it("narrow sections widen small cards to half", () => {
    const q = { type: "tile", grid_options: { columns: 3 } } as DashboardCard;
    assert.equal(cardSpan(q, 800), 3);
    assert.equal(cardSpan(q, 360), 6);
    assert.equal(cardSpan({ type: "tile", grid_options: { columns: 8 } }, 360), 8);
    assert.equal(cardSpan(q, 0), 3, "unmeasured: as configured");
  });
});

describe("responsive collapse", () => {
  it("sections side by side by width, capped by max_columns", () => {
    assert.equal(viewColumns(0, 4), 1);
    assert.equal(viewColumns(375, 4), 1);
    assert.equal(viewColumns(700, 4), 2);
    assert.equal(viewColumns(1400, undefined), 4);
    assert.equal(viewColumns(3000, undefined), 4);
    assert.equal(viewColumns(3000, 2), 2);
    assert.equal(viewColumns(3000, 0), 1);
  });
  it("section span clamps to the view's columns", () => {
    assert.equal(sectionSpan({}, 4), 1);
    assert.equal(sectionSpan({ column_span: 2 }, 4), 2);
    assert.equal(sectionSpan({ column_span: 3 }, 1), 1);
    assert.equal(Math.round(sectionWidth(1000, 2, 1)), 492);
    assert.equal(Math.round(sectionWidth(1000, 2, 2)), 1000);
  });
});

describe("editor operations", () => {
  it("reorders sections", () => {
    const s = [newSection("A"), newSection("B"), newSection()];
    assert.deepEqual(move(s, 0, 1).map((x) => x.cards[0]?.title), ["B", "A", undefined]);
    assert.deepEqual(move(s, 0, -1), s);
    assert.deepEqual(move(s, 2, 1), s);
    assert.deepEqual(newSection("A"), { type: "grid", cards: [{ type: "heading", title: "A" }] });
  });
  it("moves a card between sections, keeping the object", () => {
    const a = tile("light.a");
    const b = tile("light.b");
    const s: DashboardSection[] = [{ cards: [a, b] }, { cards: [] }];
    const out = moveCardToSection(s, 0, 0, 1);
    assert.deepEqual(out[0].cards, [b]);
    assert.equal(out[1].cards[0], a);
    assert.deepEqual(moveCardToSection(s, 0, 5, 1), s);
    assert.deepEqual(moveCardToSection(s, 0, 0, 0), s);
    assert.deepEqual(moveCardToSection(s, 0, 0, 7), s);
  });
  it("sets and clears a card's width", () => {
    const c = setCardColumns(tile("light.a"), 6);
    assert.deepEqual(c.grid_options, { columns: 6 });
    assert.equal(columnsChoice(c), "6");
    const cleared = setCardColumns(c, null);
    assert.equal(cleared.grid_options, undefined);
    assert.equal(columnsChoice(cleared), "");
    assert.deepEqual(setCardColumns({ ...c, grid_options: { columns: 6, rows: 2 } }, null).grid_options, { rows: 2 });
    assert.equal(columnsChoice({ grid_options: { columns: "full" } }), "12");
  });
  it("switches layouts without losing cards", () => {
    const v: DashboardView = { title: "Home", cards: [tile("a"), tile("b")] };
    const s = setViewType(v, "sections");
    assert.equal(s.type, "sections");
    assert.deepEqual(s.cards, []);
    assert.equal(s.sections?.length, 1);
    assert.equal(s.sections?.[0].cards.length, 2);
    const back = setViewType({ ...s, sections: [...s.sections!, { cards: [tile("c")] }], max_columns: 3 }, "masonry");
    assert.equal(back.type, undefined);
    assert.equal(back.sections, undefined);
    assert.equal(back.max_columns, undefined);
    assert.deepEqual(back.cards.map((c) => c.entities?.[0]), ["a", "b", "c"]);
    assert.equal(setViewType({ title: "x", cards: [], panel: true }, "panel").panel, undefined);
    assert.equal(setViewType(v, "panel").type, "panel");
    // An empty view gets one empty section.
    assert.deepEqual(setViewType({ title: "x", cards: [] }, "sections").sections, [{ type: "grid", cards: [] }]);
  });
  it("counts nested cards", () => {
    const stack: DashboardCard = { type: "vertical-stack", cards: [tile("a"), { type: "grid", cards: [tile("b")] }] };
    assert.equal(countCards([stack, tile("c")]), 5);
    assert.equal(stackDepth([stack]), 2);
    assert.equal(stackDepth([tile("a")]), 0);
  });
});
