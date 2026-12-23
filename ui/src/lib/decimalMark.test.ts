// Either decimal mark works in number fields (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { withDecimalMark } from "./decimalMark.ts";

describe("decimal mark", () => {
  it("swaps the other mark for the language's own", () => {
    assert.equal(withDecimalMark(",", "en"), ".");
    assert.equal(withDecimalMark(".", "uk"), ",");
    assert.equal(withDecimalMark(",", ""), ".");
    assert.equal(withDecimalMark("0,75", "en"), "0.75");
    assert.equal(withDecimalMark("0.7 ", "uk"), "0,7");
  });
  it("leaves everything else alone", () => {
    assert.equal(withDecimalMark(".", "en"), null);
    assert.equal(withDecimalMark(",", "uk"), null);
    for (const x of ["5", "1,000", "1.2.3", "a,b", "-", "", null]) assert.equal(withDecimalMark(x, "en"), null);
  });
});
