// Unit tests for the role fallback (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { roleOf } from "./roles.ts";

describe("roleOf", () => {
  it("uses the role when the hub sends one", () => {
    assert.equal(roleOf({ role: "owner", is_admin: true }), "owner");
    assert.equal(roleOf({ role: "restricted", is_admin: false }), "restricted");
    // role wins over a stale is_admin
    assert.equal(roleOf({ role: "member", is_admin: true }), "member");
  });
  it("falls back to is_admin on hubs before roles", () => {
    assert.equal(roleOf({ is_admin: true }), "admin");
    assert.equal(roleOf({ is_admin: false }), "member");
  });
  it("no user reads as member", () => {
    assert.equal(roleOf(null), "member");
    assert.equal(roleOf(undefined), "member");
  });
});
