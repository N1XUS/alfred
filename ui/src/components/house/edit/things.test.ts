// Unit tests for placing radiators, heated floors, the boiler and devices (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { Floor, HousePlan, Room } from "../../../api/house.ts";
import { area, rect, tidy, type Pt } from "./geometry.ts";
import { badgeAt, cover, moveThing, placeThing, recordOf, refitCovers, removeThing, spotFor, thingsOn, type NewThing } from "./things.ts";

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
