// Unit tests for the house editor geometry (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { HousePlan } from "../../../api/house.ts";
import {
  adoptAreas,
  area,
  clean,
  freeName,
  freeSpot,
  insertCorner,
  inset,
  mergePolygons,
  moveEdge,
  neighbours,
  overlaps,
  pinchView,
  problem,
  rect,
  resizeCursor,
  selfIntersects,
  sharedWall,
  snapDelta,
  snapEdgeOffset,
  snapPoint,
  splitInHalf,
  splitPolygon,
  type Pt,
  wallLabels,
  within,
  zoneProblem,
  type Box,
} from "./geometry.ts";

const L: Pt[] = [
  [0, 0],
  [4, 0],
  [4, 2],
  [2, 2],
  [2, 4],
  [0, 4],
];
const close = (a: number, b: number) => Math.abs(a - b) < 1e-6;
const samePoly = (got: Pt[] | null, want: Pt[]) => {
  assert.ok(got, "expected a polygon");
  assert.equal(got.length, want.length, JSON.stringify(got));
  for (const w of want) assert.ok(got.some((g) => close(g[0], w[0]) && close(g[1], w[1])), `${JSON.stringify(w)} in ${JSON.stringify(got)}`);
};

describe("validity", () => {
  it("accepts a normal room and reports what is wrong otherwise", () => {
    assert.equal(problem(rect(0, 0, 3, 3)), null);
    assert.equal(problem(L), null);
    assert.equal(problem([[0, 0], [1, 0]]), "corners");
    assert.equal(problem(rect(0, 0, 0.5, 0.5)), "small");
    assert.equal(problem([[0, 0], [2, 2], [2, 0], [0, 2]]), "crosses");
  });

  it("finds a corner pinched onto another wall", () => {
    assert.ok(selfIntersects([[0, 0], [4, 0], [4, 4], [2, 0.0], [0, 4]]));
  });

  it("lets rooms share walls but not overlap", () => {
    const a = rect(0, 0, 3, 3);
    assert.equal(overlaps(a, rect(3, 0, 2, 3)), false, "neighbours");
    assert.equal(overlaps(a, rect(3, 1, 2, 1)), false, "touching part of a wall");
    assert.equal(overlaps(a, rect(2.5, 0, 2, 3)), true, "50 cm into it");
    assert.equal(overlaps(a, rect(1, 1, 1, 1)), true, "inside it");
    assert.equal(overlaps(a, rect(0, 0, 3, 3)), true, "the same room");
    assert.equal(problem(rect(2.5, 0, 2, 3), [a]), "overlap");
  });

  it("cleans repeated and straight-wall corners", () => {
    assert.deepEqual(clean([[0, 0], [1, 0], [2, 0], [2, 2], [2, 2], [0, 2]]), [[0, 0], [2, 0], [2, 2], [0, 2]]);
  });
});

describe("snapping", () => {
  const others = [rect(0, 0, 4, 3)];
  const o = { grid: 0.1, tol: 0.15 };

  it("snaps onto a corner of another room", () => {
    assert.deepEqual(snapPoint([4.1, 3.08], others, o), [4, 3]);
  });

  it("snaps onto another room's wall and keeps the grid along it", () => {
    assert.deepEqual(snapPoint([4.07, 1.23], others, o), [4, 1.2]);
  });

  it("lines up with corners on each axis, else uses the grid", () => {
    assert.deepEqual(snapPoint([6.53, 3.1], others, o), [6.5, 3]);
    assert.deepEqual(snapPoint([6.53, 5.47], others, o), [6.5, 5.5]);
  });

  it("snaps a room move so walls meet", () => {
    // a room 0.12 m short of the wall at x = 4 is pulled onto it
    assert.deepEqual(snapDelta(rect(5, 0, 2, 2), [-1.12, 0.31], others, o).map((v) => Math.round(v * 1000) / 1000), [-1, 0.3]);
  });

  it("snaps a wall move onto a parallel wall", () => {
    const room = rect(4, 0, 2, 3);
    // west wall (edge 3: [4,3] → [4,0]) of the room, moving 0.1 out lands it at 3.9: no other wall there
    assert.ok(close(snapEdgeOffset(room, 3, 0.1, [], o), 0.1));
    // east wall (edge 1) at x = 6 moved out by 0.94 lands 6 cm from x = 7 of a third room: snapped onto it
    assert.ok(close(snapEdgeOffset(room, 1, 0.94, [rect(7, 0, 1, 1)], o), 1));
  });
});

describe("editing walls", () => {
  it("moves a wall outward whatever the winding", () => {
    samePoly(moveEdge(rect(0, 0, 4, 3), 1, 0.5), rect(0, 0, 4.5, 3));
    const ccw = rect(0, 0, 4, 3).slice().reverse(); // [0,3] [4,3] [4,0] [0,0]
    samePoly(moveEdge(ccw, 1, 0.5), rect(0, 0, 4.5, 3));
    samePoly(moveEdge(rect(0, 0, 4, 3), 0, -1), rect(0, 1, 4, 2));
  });

  it("adds a corner in the middle of a wall", () => {
    const r = insertCorner(rect(0, 0, 4, 3), 0);
    assert.equal(r.length, 5);
    assert.deepEqual(r[1], [2, 0]);
  });
});

describe("split", () => {
  it("cuts a room in two along a line", () => {
    const parts = splitPolygon(rect(0, 0, 6, 3), "x", 2);
    assert.ok(parts);
    samePoly(parts[0], rect(0, 0, 2, 3));
    samePoly(parts[1], rect(2, 0, 4, 3));
  });

  it("splits across the longer side, on the grid", () => {
    const parts = splitInHalf(rect(0, 0, 3, 5.26));
    assert.ok(parts);
    assert.ok(close(area(parts[0]) + area(parts[1]), 15.78));
    assert.ok(parts.every((p) => p.some((q) => close(q[1], 2.6))), "cut at y = 2.6 (2.63 on the 10 cm grid)");
  });

  it("refuses lines that miss the room, run along a wall or cut it into three", () => {
    assert.equal(splitPolygon(rect(0, 0, 4, 3), "x", 5), null);
    assert.equal(splitPolygon(rect(0, 0, 4, 3), "x", 0), null, "along the outer wall");
    const U: Pt[] = [[0, 0], [1, 0], [1, 2], [2, 2], [2, 0], [3, 0], [3, 3], [0, 3]];
    assert.equal(splitPolygon(U, "y", 1), null, "through both legs of a U");
    assert.ok(splitPolygon(U, "y", 2.5));
  });

  it("splits an L-shape where the line passes a corner", () => {
    const parts = splitPolygon(L, "x", 2);
    assert.ok(parts);
    samePoly(parts[0], rect(0, 0, 2, 4));
    samePoly(parts[1], rect(2, 0, 2, 2));
  });
});

describe("merge", () => {
  it("joins two rooms that share a whole wall", () => {
    samePoly(mergePolygons(rect(0, 0, 2, 3), rect(2, 0, 4, 3)), rect(0, 0, 6, 3));
  });

  it("joins rooms sharing part of a wall into an L or T", () => {
    samePoly(mergePolygons(rect(0, 0, 4, 2), rect(0, 2, 2, 2)), L);
    const t = mergePolygons(rect(0, 0, 6, 2), rect(2, 2, 2, 2));
    assert.ok(t);
    assert.equal(t.length, 8);
    assert.ok(close(area(t), 16));
  });

  it("joins rooms drawn in opposite windings", () => {
    samePoly(mergePolygons(rect(0, 0, 2, 3), rect(2, 0, 4, 3).reverse()), rect(0, 0, 6, 3));
  });

  it("refuses rooms that don't share a wall", () => {
    assert.equal(mergePolygons(rect(0, 0, 2, 2), rect(3, 0, 2, 2)), null);
    assert.equal(mergePolygons(rect(0, 0, 2, 2), rect(2, 2, 2, 2)), null, "corner to corner");
  });

  it("is the reverse of a split", () => {
    const parts = splitPolygon(L, "x", 2)!;
    samePoly(mergePolygons(parts[0], parts[1]), L);
  });
});

describe("neighbours and new rooms", () => {
  it("lists rooms sharing a wall", () => {
    const rooms = [rect(0, 0, 3, 3), rect(3, 0, 2, 3), rect(0, 3, 3, 1), rect(10, 10, 1, 1), rect(3, 3, 1, 1)];
    assert.deepEqual(neighbours(rooms[0], rooms), [1, 2]);
    assert.ok(close(sharedWall(rooms[0], rooms[1]), 3));
  });

  it("puts a new room right of the others", () => {
    assert.deepEqual(freeSpot([], 3, 3), rect(0, 0, 3, 3));
    assert.deepEqual(freeSpot([rect(0, 1, 4, 3)], 3, 2), rect(4, 1, 3, 2));
  });
});

describe("new names", () => {
  it("skips numbers still in use after a room was deleted", () => {
    const room = (n: number) => `Room ${n}`;
    assert.equal(freeName(["Room 1", "Room 3"], 3, room), "Room 4");
    assert.equal(freeName(["Room 1", "room 2 ", "Room 3"], 2, room), "Room 4");
    assert.equal(freeName([], 1, room), "Room 1");
  });
});

describe("two-finger zoom", () => {
  const box: [number, number, number, number] = [100, 50, 800, 400];
  it("zooms in around the spot between the fingers", () => {
    // fingers around the middle of a 16 × 8 m view spread to twice the distance
    const v = pinchView([0, 0, 16, 8], box, [[450, 250], [550, 250]], [[400, 250], [600, 250]]);
    assert.deepEqual(v, [4, 2, 8, 4]);
  });

  it("pans when the fingers move together", () => {
    const v = pinchView([0, 0, 16, 8], box, [[450, 250], [550, 250]], [[500, 250], [600, 250]]);
    assert.deepEqual(v, [-1, 0, 16, 8]);
  });
});

describe("areas from the hub", () => {
  const plan = (name: string, area_id: string | null) =>
    ({ floors: [{ id: "f", rooms: [{ id: "r", name, area_id, polygon: rect(0, 0, 3, 3) }] }] }) as unknown as HousePlan;

  it("fills a new room's area, even when it was renamed meanwhile", () => {
    const got = adoptAreas(plan("Study", null), plan("Room 3", "room_3"));
    assert.equal(got.floors[0].rooms[0].area_id, "room_3");
    assert.equal(got.floors[0].rooms[0].name, "Study");
  });

  it("keeps the plan object when there is nothing to take", () => {
    const p = plan("Study", "study");
    assert.equal(adoptAreas(p, plan("Study", "other")), p);
  });
});

describe("wall cursor", () => {
  it("points across the wall", () => {
    assert.deepEqual([0, 1, 2, 3].map((i) => resizeCursor(rect(0, 0, 4, 3), i)), ["ns", "ew", "ns", "ew"]);
    // a diamond: top right, bottom right, bottom left, top left
    assert.deepEqual([0, 1, 2, 3].map((i) => resizeCursor([[2, 0], [4, 2], [2, 4], [0, 2]], i)), ["nesw", "nwse", "nesw", "nwse"]);
  });
});

describe("wall lengths", () => {
  const opts = { mpp: 0.01, format: (m: number) => `${m.toFixed(2)} m` };

  it("labels equal walls once, inside the room, readable from below or the right", () => {
    const got = wallLabels(rect(0, 0, 4, 3), [], { ...opts, all: false });
    assert.deepEqual(got.map((l) => [l.i, l.text, Math.round(l.angle)]), [[0, "4.00 m", 0], [1, "3.00 m", -90]]);
    assert.ok(close(got[0].at[1], 0.13));
    assert.ok(close(got[1].at[0], 3.87));
  });

  it("labels every wall of the selected room, whatever the winding", () => {
    for (const poly of [rect(0, 0, 4, 3), rect(0, 0, 4, 3).reverse()]) {
      const got = wallLabels(poly, [], { ...opts, all: true });
      assert.equal(got.length, 4);
      assert.ok(got.every((l) => l.at[0] > 0 && l.at[0] < 4 && l.at[1] > 0 && l.at[1] < 3));
      assert.ok(got.every((l) => l.angle >= -90 && l.angle < 90));
    }
  });

  it("skips walls shorter than their text", () => {
    assert.deepEqual(wallLabels(rect(0, 0, 4, 0.3), [], { ...opts, all: true }).map((l) => l.i), [0, 2]);
  });

  it("keeps clear of names: the selected room's label goes outside, another room's to the equal wall", () => {
    const name: Box = [1, 0.05, 3, 0.4];
    const all = wallLabels(rect(0, 0, 4, 3), [name], { ...opts, all: true });
    assert.ok(close(all.find((l) => l.i === 0)!.at[1], -0.13));
    const some = wallLabels(rect(0, 0, 4, 3), [name], { ...opts, all: false });
    assert.deepEqual(some.map((l) => l.i), [1, 2]);
  });
});

describe("inside a room", () => {
  const L: [number, number][] = [[0, 0], [4, 0], [4, 2], [2, 2], [2, 4], [0, 4]];
  it("moves an outline in, also around an inner corner and drawn the other way round", () => {
    const want: [number, number][] = [[0.1, 0.1], [3.9, 0.1], [3.9, 1.9], [1.9, 1.9], [1.9, 3.9], [0.1, 3.9]];
    assert.deepEqual(inset(L, 0.1), want);
    assert.deepEqual(inset(L.slice().reverse(), 0.1), want.slice().reverse());
  });

  it("keeps the outline of a room too narrow to move in", () => {
    const thin = rect(0, 0, 3, 0.15);
    assert.deepEqual(inset(thin, 0.1), thin);
  });

  it("knows what sticks out", () => {
    assert.ok(within(L, L));
    assert.ok(within(L, inset(L, 0.1)));
    assert.ok(!within(L, rect(1, 1, 2, 2)));
    assert.ok(!within(L, rect(0, 0, 4, 4)));
    assert.equal(zoneProblem(rect(3, 1, 2, 0.5), L), "outside");
    assert.equal(zoneProblem(rect(3, 1, 2, 0.5), null), null);
    assert.equal(zoneProblem(rect(1, 1, 0.3, 0.3), L), "small_zone");
  });
});
