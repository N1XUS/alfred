// Unit tests for the custom-card `hass` adapter (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { Area, Device, EntityEntry, State, User } from "../api/types.ts";
import { buildHass, customTag, mergeTarget, safeRequested, throttleLatest, type HassDeps } from "./hass.ts";

const st = (entity_id: string, state = "on"): State => ({ entity_id, state, attributes: {}, last_changed: "", last_updated: "" });
const ent = (entity_id: string, device_id: string | null, area_id: string | null, hidden = false): EntityEntry =>
  ({ entity_id, unique_id: null, platform: "demo", name: null, icon: null, area_id, device_id, disabled: false, hidden }) as EntityEntry;
const dev = (id: string, area_id: string | null): Device => ({ id, name: id, manufacturer: null, model: null, sw_version: null, area_id, platform: "demo", identifiers: [] });
const area = (id: string): Area => ({ id, name: id.toUpperCase(), icon: null, floor: null });

function deps(over: Partial<HassDeps> = {}) {
  const calls: unknown[][] = [];
  const d: HassDeps = {
    // The hub sent only these (the user's scope): the garage light is not among them.
    states: () => [st("light.kitchen"), st("sensor.temp", "21.5"), st("light.hidden")],
    canSee: (id) => id !== "light.hidden",
    entities: () => [ent("light.kitchen", "d1", null), ent("sensor.temp", null, "hall"), ent("light.hidden", "d3", "attic", true), ent("light.garage", "d2", "garage")],
    devices: () => [dev("d1", "kitchen"), dev("d2", "garage"), dev("d3", "attic")],
    areas: () => [area("kitchen"), area("hall"), area("garage"), area("attic")],
    user: () => ({ id: "u1", username: "bob", name: "Bob", role: "member", is_admin: false }) as User,
    language: () => "de",
    darkMode: () => true,
    callService: async (domain, service, data) => {
      calls.push([domain, service, data]);
      return { ok: true };
    },
    command: async (type, payload) => {
      calls.push(["ws", type, payload]);
      return [];
    },
    formatState: (s) => `${s.state} °C`,
    origin: () => "http://hub.local:8123",
    ...over,
  };
  return { d, calls };
}

describe("buildHass", () => {
  it("holds only what the user may see", () => {
    const h = buildHass(deps().d);
    assert.deepEqual(Object.keys(h.states).sort(), ["light.kitchen", "sensor.temp"]);
    assert.deepEqual(Object.keys(h.entities).sort(), ["light.kitchen", "sensor.temp"]);
    assert.deepEqual(Object.keys(h.devices), ["d1"], "devices of visible entities only");
    assert.deepEqual(Object.keys(h.areas).sort(), ["hall", "kitchen"], "areas of visible entities and their devices");
    assert.equal(h.user?.is_admin, false);
    assert.equal(h.language, "de");
    assert.equal(h.locale.language, "de");
    assert.equal(h.themes.darkMode, true);
    assert.deepEqual(h.config.components, ["light", "sensor"]);
  });
  it("admins get every device and area", () => {
    const h = buildHass(deps({ user: () => ({ id: "a", username: "ann", name: "Ann", role: "owner", is_admin: true }) as User }).d);
    assert.deepEqual(Object.keys(h.devices).sort(), ["d1", "d2", "d3"]);
    assert.equal(Object.keys(h.areas).length, 4);
    assert.equal(h.user?.is_owner, true);
    assert.equal(Object.keys(h.states).length, 2, "states still follow what the hub sent and canSee");
  });
  it("keeps state object identity (cards compare references)", () => {
    const kitchen = st("light.kitchen");
    const h = buildHass(deps({ states: () => [kitchen] }).d);
    assert.equal(h.states["light.kitchen"], kitchen);
  });
  it("callService maps HA's target into service data", async () => {
    const { d, calls } = deps();
    const h = buildHass(d);
    await h.callService("light", "turn_on", { brightness: 10 }, { entity_id: "light.kitchen" });
    await h.callService("light", "turn_off", { entity_id: "light.a" }, { entity_id: ["light.b", "light.a"], area_id: "hall" });
    assert.deepEqual(calls, [
      ["light", "turn_on", { brightness: 10, entity_id: "light.kitchen" }],
      ["light", "turn_off", { entity_id: ["light.a", "light.b"], area_id: "hall" }],
    ]);
    await assert.rejects(h.callService("light/../x", "turn_on"));
  });
  it("callWS sends the command without the caller's id", async () => {
    const { d, calls } = deps();
    await buildHass(d).callWS({ type: "get_states", id: 99, extra: 1 });
    assert.deepEqual(calls, [["ws", "get_states", { extra: 1 }]]);
    await assert.rejects(buildHass(d).callWS({ type: "" }));
  });
  it("formatEntityState and hassUrl", () => {
    const h = buildHass(deps().d);
    assert.equal(h.formatEntityState(st("sensor.temp", "21.5")), "21.5 °C");
    assert.equal(h.formatEntityState(st("sensor.temp", "21.5"), "19"), "19 °C");
    assert.equal(h.hassUrl("/api/states"), "http://hub.local:8123/api/states");
    assert.equal(h.localize("ui.card.light.on"), "");
  });
});

describe("helpers", () => {
  it("mergeTarget", () => {
    assert.deepEqual(mergeTarget(undefined, undefined), {});
    assert.deepEqual(mergeTarget({ x: 1 }, { device_id: ["d1"] }), { x: 1, device_id: "d1" });
  });
  it("customTag", () => {
    assert.equal(customTag("custom:my-card"), "my-card");
    assert.equal(customTag("custom:MyCard"), null);
    assert.equal(customTag("custom:card"), null);
    assert.equal(customTag("tile"), null);
  });
  it("safeRequested", () => {
    assert.equal(safeRequested("http://h/?safe=1#/"), true);
    assert.equal(safeRequested("http://h/#/overview?safe=1"), true);
    assert.equal(safeRequested("http://h/#/overview?safe=0"), false);
    assert.equal(safeRequested("http://h/#/overview"), false);
  });
  it("throttleLatest coalesces into one trailing call", () => {
    let t = 0;
    const queue: { f: () => void; at: number }[] = [];
    const timers = { set: (f: () => void, ms: number) => queue.push({ f, at: t + ms }), clear: () => queue.splice(0), now: () => t };
    const out: number[] = [];
    const th = throttleLatest((v: number) => out.push(v), 100, timers);
    th.push(1);
    assert.deepEqual(out, [1], "first goes out at once");
    t = 10;
    th.push(2);
    th.push(3);
    assert.deepEqual(out, [1]);
    t = 100;
    queue.shift()!.f();
    assert.deepEqual(out, [1, 3], "latest only");
    t = 120;
    th.push(4);
    th.cancel();
    assert.equal(queue.length, 0);
    assert.deepEqual(out, [1, 3]);
  });
});
