// Unit tests for the scope editor's live summary (`npm test`). Cases mirror crates/alfred/src/auth/perm/tests.rs.
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { readFileSync } from "node:fs";
import { setCatalog } from "./i18n.ts";
import { compileScope, domainPatterns, grantsNothing, normalizeScope, summarizeScope, summaryText, type ScopeArea, type ScopeEntity } from "./scope.ts";

// The English admin catalog, so texts read as in the UI (without it t() returns the keys).
const en = JSON.parse(readFileSync(new URL("../locales/en/admin.json", import.meta.url), "utf8")) as Record<string, string>;
setCatalog("en", Object.fromEntries(Object.entries(en).map(([k, v]) => [`admin.${k}`, v])));

const AREAS: ScopeArea[] = [
  { id: "kids", name: "Kids room", floor: "up" },
  { id: "hall", name: "Hall", floor: "ground" },
  { id: "garage", name: "Garage", floor: "ground" },
];

const E = (entity_id: string, area_id: string | null, device_class?: string): ScopeEntity => ({ entity_id, area_id, device_class });

const HOME: ScopeEntity[] = [
  E("light.kids", "kids"),
  E("climate.kids", "kids"),
  E("light.hall", "hall"),
  E("lock.front", "hall"),
  E("camera.hall", "hall"),
  E("cover.garage_door", "garage", "garage"),
  E("cover.blinds", "hall", "shade"),
  E("person.anna", null),
  E("sensor.outside", null),
];

describe("compileScope", () => {
  it("admins see and do everything", () => {
    const c = compileScope("admin", {}, AREAS);
    assert.ok(HOME.every((e) => c.view(e) && c.control(e) && c.sensitiveControl(e)));
  });

  it("restricted: areas by id or name, floors, exact ids and domain.*; never sensitive, never all", () => {
    const byName = compileScope("restricted", { areas: ["Kids room"], all: true, sensitive: ["lock"] }, AREAS);
    assert.deepEqual(HOME.filter(byName.view).map((e) => e.entity_id), ["light.kids", "climate.kids"]);
    const floor = compileScope("guest", { floors: ["ground"] }, AREAS);
    assert.deepEqual(HOME.filter(floor.view).map((e) => e.entity_id), ["light.hall", "lock.front", "cover.garage_door", "cover.blinds"]);
    assert.equal(floor.control(E("lock.front", "hall")), false, "locks need a grant guests can't hold");
    assert.equal(floor.control(E("cover.garage_door", "garage", "garage")), true, "closing is fine");
    assert.equal(floor.sensitiveControl(E("cover.garage_door", "garage", "garage")), false, "opening is not");
    const glob = compileScope("restricted", { entities: ["sensor.*"] }, AREAS);
    assert.deepEqual(HOME.filter(glob.view).map((e) => e.entity_id), ["sensor.outside"]);
  });

  it("deny wins, view_only removes control, cameras and presence need an explicit grant", () => {
    const c = compileScope("member", { all: true, deny: ["light.kids"], view_only: ["climate.*"] }, AREAS);
    assert.equal(c.view(E("light.kids", "kids")), false);
    assert.equal(c.view(E("climate.kids", "kids")), true);
    assert.equal(c.control(E("climate.kids", "kids")), false);
    assert.equal(c.view(E("camera.hall", "hall")), false);
    assert.equal(c.view(E("person.anna", null)), false);
    const granted = compileScope("member", { all: true, sensitive: ["camera", "lock"] }, AREAS);
    assert.equal(granted.view(E("camera.hall", "hall")), true);
    assert.equal(granted.sensitiveControl(E("lock.front", "hall")), true);
    assert.equal(granted.sensitiveControl(E("cover.garage_door", "garage", "garage")), false, "cover not granted");
  });
});

describe("summary", () => {
  it("counts devices, rooms, control and sensitive grants", () => {
    const s = summarizeScope("member", { all: true, sensitive: ["lock"] }, HOME, AREAS);
    assert.deepEqual(s, { total: 9, visible: 7, controllable: 7, rooms: 3, sensitive: ["lock.front"] });
    assert.equal(summaryText(s, (id) => (id === "lock.front" ? "Front door" : id)), "Can see 7 devices in 3 rooms, can use all of them; can unlock / open: Front door");
  });

  it("restricted kid with one room", () => {
    const s = summarizeScope("restricted", { areas: ["kids"], view_only: ["climate.kids"] }, HOME, AREAS);
    assert.equal(summaryText(s), "Can see 2 devices in 1 room, can use 1; can unlock / open: none");
  });

  it("an empty restricted scope sees nothing", () => {
    assert.equal(grantsNothing("restricted", {}), true);
    assert.equal(grantsNothing("guest", { deny: ["light.x"] }), true);
    assert.equal(grantsNothing("guest", { entities: ["light.x"] }), false);
    assert.equal(grantsNothing("member", {}), false);
    assert.equal(summaryText(summarizeScope("restricted", {}, HOME, AREAS)), "Sees nothing yet: pick rooms or devices");
  });

  it("normalizes like the hub", () => {
    assert.deepEqual(normalizeScope("guest", { all: true, areas: [" hall ", "hall", ""], sensitive: ["lock"] }), { all: false, areas: ["hall"] });
    assert.deepEqual(normalizeScope("member", { all: true, sensitive: ["lock"] }), { all: true, sensitive: ["lock"] });
    assert.deepEqual(domainPatterns(["light.a", "light.b", "lock.c"]), ["light.*", "lock.*"]);
  });
});
