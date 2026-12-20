import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { Device, EntityEntry, State } from "../api/types.ts";
import { canReplace, replacements } from "./replace.ts";

const dev = (id: string, name: string, platform = "mqtt") => ({ id, name, platform }) as Device;
const ent = (entity_id: string, device_id: string) => ({ entity_id, device_id }) as EntityEntry;
const classes: Record<string, string> = { "binary_sensor.a": "motion", "sensor.a": "temperature", "binary_sensor.b": "motion", "sensor.b": "temperature", "binary_sensor.c": "motion", "sensor.c": "humidity" };
const state = (id: string) => ({ attributes: classes[id] ? { device_class: classes[id] } : {} }) as unknown as State;

const devices = [dev("lamp", "A lamp"), dev("c", "Other sensor"), dev("b", "Same sensor"), dev("a", "Old"), dev("empty", "Bridge"), dev("phone", "Phone", "mobile_app")];
const entries = [ent("binary_sensor.a", "a"), ent("sensor.a", "a"), ent("binary_sensor.b", "b"), ent("sensor.b", "b"), ent("binary_sensor.c", "c"), ent("sensor.c", "c"), ent("light.l", "lamp"), ent("device_tracker.p", "phone")];

describe("replacements", () => {
  it("puts the same kind first and leaves out itself, phones and devices without entities", () => {
    assert.deepEqual(
      replacements("a", devices, entries, state).map((d) => d.id),
      ["b", "c", "lamp"],
    );
  });
  it("phones cannot be replaced", () => {
    assert.equal(canReplace(dev("x", "x", "mobile_app")), false);
    assert.equal(canReplace(dev("x", "x")), true);
  });
});
