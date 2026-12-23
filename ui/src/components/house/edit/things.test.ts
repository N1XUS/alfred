// Unit tests for placing radiators, heated floors, the boiler and devices (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { Floor, HousePlan, Room } from "../../../api/house.ts";
import { area, clipToRect, contains, innerPoint, outlineAt, pushEdge, rect, tidy, zoneProblem, type Pt } from "./geometry.ts";
import { badgeAt, cover, moveThing, placeThing, recordOf, refitCovers, removeThing, roomOf, sketchZone, spotFor, thingsOn, type NewThing } from "./things.ts";

const room = (id: string, polygon: Pt[], kind: string | null = null): Room => ({ id, name: id, area_id: id, polygon, ceiling_m: null, kind });
const plan = (): HousePlan => ({
  version: 1,
  north_deg: 0,
  floors: [
    { id: "g", name: "Ground", level: 0, height_m: 2.8, rooms: [room("a", rect(0, 0, 4, 3)), room("b", rect(4, 0, 3, 3))], doors: [], windows: [], stairs: [], emitters: [] },
    { id: "u", name: "Up", level: 1, height_m: 2.8, rooms: [room("c", rect(0, 0, 4, 3))], doors: [], windows: [], stairs: [], emitters: [] },
  ],
  placements: [],
  heat_source: null,
});
const place = (p: HousePlan, what: NewThing, at: Pt, id = "x", f: Floor = p.floors[0]) => placeThing(p, f, what, at, id, "Boiler");

describe("wall things", () => {
  it("puts a radiator on the nearest wall of the room it was dropped in, clear of the corners", () => {
    const p = plan();
    assert.deepEqual(place(p, { type: "emitter", kind: "radiator" }, [3.9, 0.2]), { type: "emitter", id: "x" });
    const e = p.floors[0].emitters[0];
    assert.equal(e.room_id, "a");
    assert.deepEqual(e.at, [3.92, 0.5]);
    const [t] = thingsOn(p, "g");
    assert.deepEqual([t.at, Math.abs(t.angle), t.width], [[3.92, 0.5], 90, 1]);
  });

  it("moves to another room's wall, and refuses a spot outside every room", () => {
    const p = plan();
    const ref = place(p, { type: "emitter", kind: "wall_heating" }, [2, 0.1])!;
    assert.ok(moveThing(p, p.floors[0], ref, { at: [5.5, 2.9] }));
    assert.equal(p.floors[0].emitters[0].room_id, "b");
    assert.deepEqual(p.floors[0].emitters[0].at, [5.5, 2.97]);
    assert.equal(moveThing(p, p.floors[0], ref, { at: [20, 20] }), false);
    assert.equal(place(plan(), { type: "emitter", kind: "ac" }, [20, 20]), null);
  });

  it("hangs a boiler on a wall within reach, else stands it where it was dropped", () => {
    const f = plan().floors[0];
    assert.deepEqual(spotFor(f, "source", [2, 0.3])!.at, [2, 0.15]);
    assert.deepEqual([spotFor(f, "source", [2, 1.52])!.at, spotFor(f, "source", [2, 1.52])!.angle], [[2, 1.5], null]);
  });

  it("has one heat source: placing it again moves it and keeps its links", () => {
    const p = plan();
    place(p, { type: "source" }, [2, 0.3]);
    p.heat_source!.entity_id = "switch.boiler";
    place(p, { type: "source" }, [1, 0.2], "y", p.floors[1]);
    assert.deepEqual([p.heat_source!.floor_id, p.heat_source!.entity_id, p.heat_source!.name], ["u", "switch.boiler", "Boiler"]);
    assert.equal(thingsOn(p, "g").length, 0);
  });

  it("shows the badge on the room's side of the wall", () => {
    const p = plan();
    place(p, { type: "emitter", kind: "radiator" }, [2, 0.1]);
    const [t] = thingsOn(p, "g");
    const b = badgeAt(t, 0.01);
    assert.ok(Math.abs(b[0] - 2) < 1e-6 && b[1] > t.at[1]);
  });
});

describe("heated floors", () => {
  it("cover the whole room, and follow it when it is reshaped", () => {
    const p = plan();
    const f = p.floors[0];
    place(p, { type: "emitter", kind: "underfloor" }, [1, 1]);
    assert.ok(Math.abs(area(f.emitters[0].polygon!) - 3.8 * 2.8) < 1e-6);
    const next = rect(0, 0, 5, 3);
    refitCovers(f, "a", f.rooms[0].polygon, next);
    assert.deepEqual(f.emitters[0].polygon, cover(next));
  });

  it("keep their shape when they cover only a part", () => {
    const p = plan();
    const f = p.floors[0];
    place(p, { type: "emitter", kind: "mat" }, [1, 1], "m1");
    place(p, { type: "emitter", kind: "mat" }, [2, 1.5], "m2");
    assert.deepEqual(f.emitters[1].polygon, rect(1.5, 1, 1, 1).map(tidy));
    refitCovers(f, "a", f.rooms[0].polygon, rect(0, 0, 5, 3));
    assert.deepEqual(f.emitters[1].polygon, rect(1.5, 1, 1, 1).map(tidy));
  });

  it("need a room", () => assert.equal(place(plan(), { type: "emitter", kind: "underfloor" }, [20, 1]), null));
});

describe("devices and equipment", () => {
  it("places a thermostat on the wall, and moves it instead of placing it twice", () => {
    const p = plan();
    place(p, { type: "device", entity_id: "climate.a" }, [0.12, 1.52]);
    assert.deepEqual(p.placements, [{ entity_id: "climate.a", floor_id: "g", x: 0.05, y: 1.52, height_m: 1.5 }]);
    place(p, { type: "device", entity_id: "climate.a" }, [2, 1.5], "x", p.floors[1]);
    assert.deepEqual(p.placements, [{ entity_id: "climate.a", floor_id: "u", x: 2, y: 1.5, height_m: 1.5 }]);
  });

  it("hangs a light from the ceiling", () => {
    const p = plan();
    place(p, { type: "device", entity_id: "light.a" }, [2, 1.5]);
    assert.equal(p.placements[0].height_m, 2.4);
  });

  it("removes only what was asked for", () => {
    const p = plan();
    const tank = place(p, { type: "equipment", kind: "hot_water_tank" }, [2, 0.2], "tank")!;
    place(p, { type: "equipment", kind: "solar_panels" }, [2, 1.5], "sun");
    place(p, { type: "emitter", kind: "radiator" }, [2, 0.2], "rad");
    assert.equal(thingsOn(p, "g").length, 3);
    removeThing(p, tank);
    assert.equal(recordOf(p, tank), null);
    assert.deepEqual(thingsOn(p, "g").map((t) => t.kind), ["radiator", "solar_panels"]);
  });
});

describe("drawing a heated floor", () => {
  const L: Pt[] = [[0, 0], [6, 0], [6, 1], [1, 1], [1, 6], [0, 6]];
  const U: Pt[] = [[0, 0], [6, 0], [6, 4], [4, 4], [4, 1], [2, 1], [2, 4], [0, 4]];

  it("fills the dragged rectangle, in any direction", () => {
    const f = plan().floors[0];
    const poly = sketchZone(f, "underfloor", [3.02, 2.01], [0.98, 0.49])!;
    assert.equal(poly.length, 4);
    assert.ok(Math.abs(area(poly) - 2 * 1.5) < 1e-6);
  });

  it("stops at the walls of the room it started in", () => {
    const f = plan().floors[0];
    const poly = sketchZone(f, "underfloor", [2, 1], [6, 8])!;
    assert.ok(Math.abs(area(poly) - 1.9 * 1.9) < 1e-6);
    assert.equal(zoneProblem(poly, f.rooms[0].polygon), null);
    assert.equal(sketchZone(f, "underfloor", [20, 1], [22, 3]), null);
  });

  it("follows the walls of an L-shaped room, and belongs to it", () => {
    const p = plan();
    const f = p.floors[0];
    f.rooms = [room("l", L)];
    const poly = sketchZone(f, "underfloor", [0, 0], [6, 6])!;
    assert.equal(poly.length, 6);
    assert.equal(roomOf(f, poly)?.id, "l");
    assert.ok(contains(poly, innerPoint(poly)));
    assert.ok(placeThing(p, f, { type: "emitter", kind: "underfloor" }, [0.5, 0.5], "x", "Boiler", poly));
    assert.deepEqual([f.emitters[0].room_id, f.emitters[0].polygon], ["l", poly]);
  });

  it("refuses two separate pieces", () => {
    const f = plan().floors[0];
    f.rooms = [room("u", U)];
    assert.equal(zoneProblem(sketchZone(f, "underfloor", [0, 2], [6, 4])!, U), "outside");
  });

  it("draws solar panels anywhere", () => assert.equal(area(sketchZone(plan().floors[0], "solar_panels", [20, 0], [22, 3])!), 6));

  it("cuts nothing out of an outline inside the rectangle", () => assert.equal(area(clipToRect(L, [-1, -1], [9, 9])), area(L)));
});

describe("points of an outline", () => {
  const sq = rect(0, 0, 4, 3);
  it("finds the corner, or the spot on the nearest wall", () => {
    assert.deepEqual("corner" in outlineAt(sq, [3.95, 0.05], 0.2, 0.1), true);
    const w = outlineAt(sq, [2.23, 0.4], 0.2, 0.1);
    assert.ok("wall" in w && w.wall === 0);
    assert.deepEqual("at" in w && w.at, [2.2, 0]);
  });

  it("pushing the wall beside an added point makes an L", () => {
    for (let i = 0; i < 4; i++) {
      const with5 = [...sq.slice(0, i + 1), tidy([(sq[i][0] + sq[(i + 1) % 4][0]) / 2, (sq[i][1] + sq[(i + 1) % 4][1]) / 2]), ...sq.slice(i + 1)];
      for (const k of [i, i + 1]) {
        const out = pushEdge(with5, k, -1);
        assert.equal(out.length, 6);
        assert.equal(zoneProblem(out, sq), null);
        // the same wall goes on moving under its old number
        const more = pushEdge(out, k, -0.5);
        assert.equal(more.length, 6);
        assert.ok(Math.abs(area(sq) - area(more) - (area(sq) - area(out)) * 1.5) < 1e-6);
      }
    }
  });

  it("pushes an ordinary wall as before", () => assert.equal(area(pushEdge(sq, 1, 1)), 15));
});
