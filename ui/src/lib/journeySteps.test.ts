// Unit tests for the setup journey's UI rules (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { cardStep, isStepId, STEP_IDS, type Journey } from "./journeySteps.ts";

const j = (id: string | null, done = false): Journey =>
  ({ next: id ? { id } : null, steps: STEP_IDS.map((s) => ({ id: s, done: s === id && done, snoozed_until: null, dismissed: false })) }) as Journey;
const ctx = { secure: false, noPlan: false };

describe("journey steps", () => {
  it("knows the hub's steps in order", () => {
    assert.deepEqual([...STEP_IDS], ["house", "home_location", "zones", "ai", "secure_connection", "phone"]);
    assert.ok(isStepId("ai"));
    assert.ok(!isStepId("nope"));
    assert.ok(!isStepId(null));
  });

  it("shows the hub's next step", () => {
    assert.equal(cardStep(j("zones"), ctx), "zones");
    assert.equal(cardStep(j(null), ctx), null);
    assert.equal(cardStep(null, ctx), null);
  });

  it("skips unknown, done and redundant steps", () => {
    assert.equal(cardStep(j("teleporter"), ctx), null);
    assert.equal(cardStep(j("ai", true), ctx), null);
    assert.equal(cardStep(j("secure_connection"), { ...ctx, secure: true }), null);
    assert.equal(cardStep(j("secure_connection"), ctx), "secure_connection");
    assert.equal(cardStep(j("house"), { ...ctx, noPlan: true }), null, "the first-run welcome already asks");
    assert.equal(cardStep(j("house"), ctx), "house");
  });
});
