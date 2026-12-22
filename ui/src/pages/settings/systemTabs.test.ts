import { test } from "node:test";
import assert from "node:assert/strict";
import { tabFor, tabHash, visibleTabs } from "./systemTabs.ts";

test("deep-linked panels open the tab that holds them", () => {
  assert.equal(tabFor("backups", false), "backups");
  assert.equal(tabFor("https", false), "updates");
  assert.equal(tabFor("update", false), "updates");
  assert.equal(tabFor("firmware", false), "updates");
  assert.equal(tabFor("resources", true), "advanced");
  assert.equal(tabFor("terminal", true), "advanced");
  assert.equal(tabFor("reset", true), "advanced");
});

test("tab ids round-trip through the hash", () => {
  for (const t of visibleTabs(true)) assert.equal(tabFor(tabHash(t).split("/")[3] ?? "overview", true), t);
});

test("owner-only tab and unknown segments fall back to null", () => {
  assert.equal(tabFor("advanced", false), null);
  assert.equal(tabFor("reset", false), null);
  assert.equal(tabFor("nope", true), null);
  assert.equal(tabFor(undefined, true), null);
  assert.deepEqual(visibleTabs(false), ["overview", "backups", "updates"]);
});
