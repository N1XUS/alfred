// Unit tests for data-derived links (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { openExternal, webUrl } from "./links.ts";

describe("webUrl", () => {
  it("keeps http(s) links", () => {
    assert.equal(webUrl("https://github.com/a/b"), "https://github.com/a/b");
    assert.equal(webUrl(" http://192.168.1.20:8080/#/device/x/info "), "http://192.168.1.20:8080/#/device/x/info");
  });
  it("refuses script, data, file and relative links", () => {
    for (const bad of ["javascript:alert(1)", "JaVaScRiPt:alert(1)", " javascript:alert(1)", "data:text/html,<script>x</script>", "file:///etc/passwd", "vbscript:x", "/api/x", "//evil.example/x", "", "http://", null, 5]) {
      assert.equal(webUrl(bad), null, String(bad));
    }
  });
});

describe("openExternal", () => {
  it("opens only http(s), without opener or referrer", () => {
    const calls: unknown[][] = [];
    const g = globalThis as unknown as { window?: { open: (...a: unknown[]) => void } };
    const prev = g.window;
    g.window = { open: (...a: unknown[]) => void calls.push(a) };
    try {
      assert.equal(openExternal("javascript:alert(document.cookie)"), false);
      assert.equal(openExternal("https://example.org/x"), true);
    } finally {
      g.window = prev;
    }
    assert.deepEqual(calls, [["https://example.org/x", "_blank", "noopener,noreferrer"]]);
  });
});
