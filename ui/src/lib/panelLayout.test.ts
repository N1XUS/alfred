import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { arrange, COLUMNS, drop, fits, readLayout, room, ROWS, type Block } from "./panelLayout.ts";

const b = (x: number, y: number, w: number, h: number, kind: Block["kind"] = "tile"): Block => ({ kind, x, y, w, h });
const at = (l: Block[] | null) => l?.map((o) => [o.x, o.y, o.w, o.h].join());

function valid(l: Block[]) {
  const cells = new Set<string>();
  for (const o of l)
    for (let y = o.y; y < o.y + o.h; y++)
      for (let x = o.x; x < o.x + o.w; x++) {
        assert.ok(x < COLUMNS && y < ROWS && !cells.has(`${x},${y}`), "inside, nothing over another");
        cells.add(`${x},${y}`);
      }
}

describe("panel layout", () => {
  it("moves into free room without touching the others", () => {
    assert.deepEqual(at(arrange([b(0, 0, 2, 1), b(2, 0, 2, 1)], 0, b(0, 3, 2, 1))), ["0,3,2,1", "2,0,2,1"]);
  });
  it("trades places, also on a full screen", () => {
    const full = [b(0, 0, 2, 2), b(2, 0, 2, 2), b(0, 2, 4, 1), b(0, 3, 4, 1), b(0, 4, 2, 2), b(2, 4, 2, 2)];
    assert.deepEqual(at(arrange(full, 0, { ...full[5]!, w: 2, h: 2 })), ["2,4,2,2", "2,0,2,2", "0,2,4,1", "0,3,4,1", "0,4,2,2", "0,0,2,2"]);
    assert.deepEqual(at(arrange(full, 2, full[3]!))?.slice(2, 4), ["0,3,4,1", "0,2,4,1"]);
  });
  it("one wide block trades with a row of small ones, keeping their order", () => {
    const l = [b(0, 0, 4, 1), b(0, 1, 2, 1), b(2, 1, 2, 1), b(0, 2, 4, 4)];
    assert.deepEqual(at(arrange(l, 0, b(0, 1, 4, 1))), ["0,1,4,1", "0,0,2,1", "2,0,2,1", "0,2,4,4"]);
  });
  it("a small block dropped on a wide one: the rest shift", () => {
    const l = [b(0, 0, 4, 4), b(0, 4, 4, 1), b(0, 5, 2, 1), b(2, 5, 2, 1)];
    const r = arrange(l, 2, b(0, 4, 2, 1))!;
    valid(r);
    assert.deepEqual(at(r), ["0,0,4,4", "0,5,4,1", "0,4,2,1", "2,4,2,1"]);
  });
  it("makes room for a block that grows, and refuses when there is none", () => {
    const r = arrange([b(0, 0, 2, 1), b(2, 0, 2, 1), b(0, 1, 4, 1)], 0, b(0, 0, 4, 2))!;
    valid(r);
    const full = [b(0, 0, 4, 3), b(0, 3, 4, 3)];
    assert.equal(arrange(full, 0, b(0, 0, 4, 4)), null);
    assert.equal(arrange(full, 0, b(0, 4, 4, 3)), null, "off the screen");
  });
  it("whatever is dropped wherever, nothing ends up over another", () => {
    let seed = 7;
    const next = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
    let l = [b(0, 0, 2, 2), b(2, 0, 2, 1), b(2, 1, 2, 1), b(0, 2, 4, 1, "slider"), b(0, 3, 3, 1, "slider"), b(3, 3, 1, 3, "slider"), b(0, 4, 3, 1), b(0, 5, 3, 1)];
    let moved = 0;
    for (let n = 0; n < 3000; n++) {
      const i = next(l.length);
      const r = drop(l, i, { ...l[i]!, x: next(4), y: next(6) });
      if (!r) continue;
      valid(r);
      assert.deepEqual(r.map((o) => [o.kind, o.w, o.h]), l.map((o) => [o.kind, o.w, o.h]), "all still there, same sizes");
      moved++;
      l = r;
    }
    assert.ok(moved > 2700, `on a full screen ${moved} of 3000 drops went through`);
  });
  it("sizes a finger can hit", () => {
    assert.ok(fits("slider", 1, 2) && fits("slider", 2, 1) && !fits("slider", 1, 1));
    assert.ok(!fits("tile", 1, 2) && fits("mic", 1, 1) && !fits("curve", 2, 2));
    assert.equal(room([b(0, 0, 4, 5), b(0, 5, 3, 1)], "slider", [[4, 1], [2, 1], [1, 2]]), null);
    assert.deepEqual(room([b(0, 0, 4, 5)], "tile", [[2, 2], [2, 1]]), { x: 0, y: 5, w: 2, h: 1 });
  });
  it("reads what the hub sent", () => {
    assert.equal(readLayout(null), null);
    assert.equal(readLayout("x"), null);
    assert.deepEqual(readLayout({ pages: [] }), { pages: [[]], rest: [] });
  });
});
