// lib/mapItems.ts: zones, people and trackers the map draws (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { initials, peopleOf, zonesOf } from "./mapItems.ts";
import type { State } from "../api/types.ts";

const st = (entity_id: string, state: string, attributes: Record<string, unknown> = {}): State => ({
  entity_id,
  state,
  attributes,
  last_changed: "2026-12-11T10:00:00Z",
  last_updated: "2026-12-11T10:00:00Z",
});

const states: State[] = [
  st("zone.home", "1", { friendly_name: "Home", latitude: 52.37, longitude: 4.89, radius: 80 }),
  st("zone.work", "0", { friendly_name: "Work", latitude: 52.1, longitude: 4.3, radius: 250, passive: true, id: "work" }),
  st("zone.broken", "0", { friendly_name: "No coords" }),
  st("person.anna", "home", { friendly_name: "Anna", latitude: 52.3701, longitude: 4.8901, gps_accuracy: 12, device_trackers: ["device_tracker.anna_phone"], source: "device_tracker.anna_phone" }),
  st("person.bob", "not_home", { friendly_name: "Bob", device_trackers: ["device_tracker.bob_router"] }),
  st("device_tracker.anna_phone", "home", { latitude: 52.3701, longitude: 4.8901 }),
  st("device_tracker.bob_router", "not_home", { source_type: "router" }),
  st("device_tracker.car", "not_home", { friendly_name: "Car", latitude: "52.2", longitude: "4.5" }),
  st("device_tracker.tv", "home", { friendly_name: "TV" }),
];

describe("zonesOf", () => {
  it("home first, skips zones without coordinates", () => {
    const z = zonesOf(states);
    assert.deepEqual(z.map((x) => x.entityId), ["zone.home", "zone.work"]);
    assert.equal(z[0].home, true);
    assert.equal(z[0].radius, 80);
    assert.equal(z[1].passive, true);
    assert.equal(z[1].id, "work");
    assert.equal(z[0].id, null);
  });
});

describe("peopleOf", () => {
  it("persons, then GPS trackers nobody follows", () => {
    const p = peopleOf(states);
    assert.deepEqual(p.map((x) => x.entityId), ["person.anna", "person.bob", "device_tracker.car"]);
    assert.equal(p[0].accuracy, 12);
    assert.equal(p[1].lat, null, "no GPS: listed without a marker");
    assert.equal(p[2].lat, 52.2, "numeric strings are read");
  });
  it("a card's list limits it, and may name a tracker without GPS", () => {
    const p = peopleOf(states, ["person.bob", "device_tracker.tv"]);
    assert.deepEqual(p.map((x) => x.entityId), ["person.bob", "device_tracker.tv"]);
  });
  it("out-of-range coordinates are no marker", () => {
    const p = peopleOf([st("device_tracker.x", "not_home", { latitude: 120, longitude: 4 })], ["device_tracker.x"]);
    assert.equal(p[0].lat, null);
  });
});

it("initials", () => {
  assert.equal(initials("Anna Maria Smith"), "AS");
  assert.equal(initials("bob"), "B");
  assert.equal(initials("  "), "?");
});
