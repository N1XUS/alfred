// Unit tests for ending the hub session on sign-out (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { endHubSession } from "./session.ts";

describe("endHubSession", () => {
  it("retries once after a failure", async () => {
    let n = 0;
    assert.equal(await endHubSession(async () => (n++ === 0 ? Promise.reject(new Error("network")) : {})), true);
    assert.equal(n, 2);
  });
  it("reports a session the hub could not end", async () => {
    let n = 0;
    assert.equal(await endHubSession(async () => ((n++, Promise.reject(Object.assign(new Error("down"), { status: 0 }))))), false);
    assert.equal(n, 2);
  });
  it("a token the hub already rejects counts as ended", async () => {
    let n = 0;
    assert.equal(await endHubSession(async () => ((n++, Promise.reject(Object.assign(new Error("401"), { status: 401 }))))), true);
    assert.equal(n, 1);
  });
});
