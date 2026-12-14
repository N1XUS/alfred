// Unit tests for the Add phone success check (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { Phone } from "../api/mobile.ts";
import { newPhone } from "./pairing.ts";

const phone = (id: string, user_id = "u1") => ({ id, user_id, name: `Phone ${id}` }) as Phone;

describe("newPhone", () => {
  it("finds the phone that appeared for the code's user", () => {
    assert.equal(newPhone([phone("a")], [phone("a"), phone("b")], "u1")?.id, "b");
  });
  it("ignores phones that were already there", () => {
    assert.equal(newPhone([phone("a"), phone("b")], [phone("a"), phone("b")], "u1"), null);
  });
  it("ignores a new phone of another user (another pairing at the same time)", () => {
    assert.equal(newPhone([phone("a")], [phone("a"), phone("c", "u2")], "u1"), null);
  });
  it("still notices the new phone when an old one was removed meanwhile", () => {
    assert.equal(newPhone([phone("a")], [phone("d")], "u1")?.id, "d");
  });
});
