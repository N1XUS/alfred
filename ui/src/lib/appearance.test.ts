// Appearance precedence and theme variables (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { isDark, resolveAppearance, themeVars, type ThemeDef } from "./appearance.ts";
import { AA, contrast, parseHex } from "./color.ts";

describe("resolveAppearance", () => {
  const hub = { theme: "nord", accent: "#2563eb", mode: "dark" as const };
  const user = { theme: "Ocean", mode: "system" as const };
  const device = { mode: "light" as const };

  it("falls back to the built-in default", () => {
    assert.deepEqual(resolveAppearance({}), { theme: "default", accent: null, mode: "light" });
  });

  it("device override > user > hub default, field by field", () => {
    assert.deepEqual(resolveAppearance({ hub }), hub);
    assert.deepEqual(resolveAppearance({ hub, user }), { theme: "Ocean", accent: "#2563eb", mode: "system" });
    assert.deepEqual(resolveAppearance({ hub, user, device }), { theme: "Ocean", accent: "#2563eb", mode: "light" });
    assert.deepEqual(resolveAppearance({ hub, user, device: { theme: "high_contrast", accent: "#ff0000", mode: "dark" } }), { theme: "high_contrast", accent: "#ff0000", mode: "dark" });
  });

  it("an empty accent means the theme's own and stops the fall-through", () => {
    assert.equal(resolveAppearance({ hub, user: { accent: "" } }).accent, null);
    assert.equal(resolveAppearance({ hub, device: { accent: "" }, user: { accent: "#ff0000" } }).accent, null);
  });

  it("guests get the hub default only", () => {
    assert.deepEqual(resolveAppearance({ hub, user, device, guest: true }), hub);
    assert.deepEqual(resolveAppearance({ user, device, guest: true }), { theme: "default", accent: null, mode: "light" });
  });

  it("resolves system mode", () => {
    assert.equal(isDark("system", true), true);
    assert.equal(isDark("system", false), false);
    assert.equal(isDark("dark", false), true);
    assert.equal(isDark("light", true), false);
  });
});

describe("themeVars", () => {
  const themes: ThemeDef[] = [
    { id: "default", builtin: true, light: {}, dark: {} },
    { id: "Ocean", builtin: false, light: { surface: "#e8f4ff", background: "#dceeff", accent: "#0066cc" }, dark: { surface: "#0a1a2a" } },
  ];

  it("stock look: no overrides without an accent", () => {
    assert.deepEqual(themeVars(themes, { theme: "default", accent: null, mode: "light" }), { light: {}, dark: {} });
    assert.deepEqual(themeVars(themes, { theme: "gone", accent: null, mode: "light" }), { light: {}, dark: {} }, "unknown theme → stock");
  });

  it("theme overrides pass through; the theme's own accent is kept without a chosen one", () => {
    const v = themeVars(themes, { theme: "Ocean", accent: null, mode: "light" });
    assert.equal(v.light.accent, "#0066cc");
    assert.equal(v.dark.surface, "#0a1a2a");
  });

  it("a chosen accent is derived against the theme's own surfaces", () => {
    const v = themeVars(themes, { theme: "Ocean", accent: "#ffd60a", mode: "system" });
    for (const s of ["#e8f4ff", "#dceeff"]) assert.ok(contrast(parseHex(v.light.accent)!, parseHex(s)!) >= AA);
    assert.ok(contrast(parseHex(v.dark.accent)!, parseHex("#0a1a2a")!) >= AA);
    assert.equal(v.light["accent-foreground"], "#ffffff");
    assert.ok(v.dark["accent-soft-foreground"] && v.dark.focus);
  });
});
