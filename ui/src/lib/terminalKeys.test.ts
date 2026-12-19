import assert from "node:assert/strict";
import { test } from "node:test";
import { inputChunks, keySequence, withCtrl } from "./terminalKeys.ts";

test("keys send what terminals send", () => {
  assert.equal(keySequence("esc"), "\x1b");
  assert.equal(keySequence("tab"), "\t");
  assert.equal(keySequence("up"), "\x1b[A");
  assert.equal(keySequence("left", true), "\x1bOD");
});

test("sticky Ctrl turns one key into its control character", () => {
  assert.equal(withCtrl("c"), "\x03");
  assert.equal(withCtrl("C"), "\x03");
  assert.equal(withCtrl("["), "\x1b");
  assert.equal(withCtrl(" "), "\x00");
  assert.equal(withCtrl("1"), "1");
  assert.equal(withCtrl("cd"), "cd", "a paste stays as it is");
  assert.equal(withCtrl("ї"), "ї");
});

test("large pastes go in pieces and keep every byte", () => {
  const text = "їa€".repeat(10_000);
  const parts = [...inputChunks(text)];
  assert.ok(parts.length > 1 && parts.every((p) => p.length <= 16 * 1024));
  assert.equal(Buffer.concat(parts).toString("utf8"), text);
  assert.equal([...inputChunks("")].length, 0);
});
