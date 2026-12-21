// Unit tests for `#token=` sign-in links (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { fragmentTokenAction, takeFragmentToken } from "./signInLink.ts";

describe("takeFragmentToken", () => {
  it("takes the token and strips it from the fragment", () => {
    assert.deepEqual(takeFragmentToken("#token=abc"), { token: "abc", rest: "#/" });
    assert.deepEqual(takeFragmentToken("#/devices&token=a%2Bb"), { token: "a+b", rest: "#/devices" });
    assert.deepEqual(takeFragmentToken("#token=abc&x=1"), { token: "abc", rest: "#x=1" });
    assert.equal(takeFragmentToken("#/settings"), null);
  });
  it("a broken token is stripped and unused", () => {
    assert.deepEqual(takeFragmentToken("#token=%E0%A4%A"), { token: "", rest: "#/" });
  });
});

describe("fragmentTokenAction", () => {
  it("signed out: the link signs in", () => assert.equal(fragmentTokenAction(null, "new"), "use"));
  it("signed in: asks before switching", () => assert.equal(fragmentTokenAction("mine", "theirs"), "ask"));
  it("same token or empty: nothing to do", () => {
    assert.equal(fragmentTokenAction("t", "t"), "ignore");
    assert.equal(fragmentTokenAction("t", ""), "ignore");
  });
});
