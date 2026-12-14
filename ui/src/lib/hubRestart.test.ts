// Unit tests for waiting on a hub restart (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { restartDone } from "./hubRestart.ts";

describe("restartDone", () => {
  it("the old hub still answering is not a restart", () => {
    const w = { since: 0, wentDown: false };
    assert.equal(restartDone(w, { uptime_s: 3600 }, 2000), false);
    assert.equal(restartDone(w, {}, 4000), false);
  });
  it("down, then up again: restarted", () => {
    const w = { since: 0, wentDown: false };
    assert.equal(restartDone(w, null, 2000), false);
    assert.equal(w.wentDown, true);
    assert.equal(restartDone(w, { uptime_s: 9999 }, 4000), true);
  });
  it("uptime reset between polls counts without a failed request", () => {
    const w = { since: 10_000, wentDown: false };
    assert.equal(restartDone(w, { uptime_s: 1 }, 14_000), true);
  });
});
