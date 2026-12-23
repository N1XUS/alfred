import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { PlanCheck } from "../../api/heating.ts";
import { roomOptions, suggestedMatches } from "./heatingMatch.ts";

const room = (id: string, area_id: string | null, zone: string | null = null) => ({ id, name: id, floor: "G", area_id, zone, emitters: 0, emitters_without_valve: 0, shares_area_with: [] });
const off = (zone: string, suggested_room: string | null) => ({ zone, name: zone, entity_id: `climate.heating_${zone}`, area_id: null, demo: false, suggested_room });
const check: PlanCheck = {
  has_plan: true,
  off_plan: [off("living", "kitchen"), off("wc", null)],
  rooms: [room("kitchen", "kitchen"), room("hall", "hall", "corridor"), room("closet", "k6"), room("garage", "k6"), room("loft", null)],
};

describe("heating match", () => {
  it("starts from the hub's guesses", () => {
    assert.deepEqual(suggestedMatches(check), { living: "kitchen", wc: "" });
  });
  it("offers only free rooms", () => {
    const ids = (picked: Record<string, string>, zone: string) => roomOptions(check, picked, zone).map((r) => r.id);
    assert.deepEqual(ids({ living: "kitchen", wc: "" }, "wc"), ["closet", "garage"]);
    assert.deepEqual(ids({ living: "kitchen", wc: "" }, "living"), ["kitchen", "closet", "garage"]);
    // rooms of one area cannot go to two zones
    assert.deepEqual(ids({ living: "closet", wc: "" }, "wc"), ["kitchen"]);
  });
});
