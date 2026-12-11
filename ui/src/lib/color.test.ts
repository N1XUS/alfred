// Colour math + accent contrast (`npm test`): OKLCH round trips, WCAG ratios, AA accent shades.
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { AA, contrast, deriveAccent, oklchToRgb, parseColor, parseHex, rgbToOklch, toHex } from "./color.ts";
import { ACCENTS } from "./appearance.ts";

const hex = (h: string) => parseHex(h)!;
const WHITE = hex("#ffffff");
const LIGHT_SURFACES = ["oklch(0.995 0.002 85)", "oklch(0.985 0.004 85)", "oklch(0.962 0.006 80)"].map((s) => parseColor(s)!);
const DARK_SURFACES = ["oklch(0.2 0.022 268)", "oklch(0.155 0.018 268)", "oklch(0.23 0.024 268)"].map((s) => parseColor(s)!);

describe("colour conversions", () => {
  it("parses hex forms", () => {
    assert.deepEqual(parseHex("#fff"), { r: 1, g: 1, b: 1 });
    assert.equal(toHex(hex("#A1B2C3")), "#a1b2c3");
    assert.equal(toHex(hex("#11223344")), "#112233", "alpha ignored");
    assert.equal(parseHex("#12345"), null);
    assert.equal(parseHex("red"), null);
  });

  it("round-trips sRGB through OKLCH", () => {
    for (const h of ["#000000", "#ffffff", "#b2532b", "#2563eb", "#0f8a80", "#ffd60a", "#808080"]) {
      assert.equal(toHex(oklchToRgb(rgbToOklch(hex(h)))), h);
    }
    const white = rgbToOklch(WHITE);
    assert.ok(Math.abs(white.l - 1) < 1e-3 && white.c < 1e-3);
  });

  it("parses oklch() and rgb() like the stylesheet uses them", () => {
    assert.equal(toHex(parseColor("oklch(0.555 0.135 42)")!), "#b2532b", "the stock clay accent");
    assert.equal(toHex(parseColor("oklch(55.5% 0.135 42)")!), "#b2532b");
    assert.equal(toHex(parseColor("rgb(255 0 0)")!), "#ff0000");
    assert.equal(toHex(parseColor("rgba(0, 128, 255, 0.5)")!), "#0080ff");
    assert.equal(parseColor("color-mix(in oklab, red, blue)"), null);
  });

  it("maps out-of-gamut colours into sRGB keeping lightness", () => {
    const c = oklchToRgb({ l: 0.7, c: 0.5, h: 150 });
    for (const v of [c.r, c.g, c.b]) assert.ok(v >= 0 && v <= 1);
    assert.ok(Math.abs(rgbToOklch(c).l - 0.7) < 0.01);
  });

  it("computes WCAG contrast", () => {
    assert.equal(contrast(WHITE, hex("#000000")).toFixed(1), "21.0");
    assert.equal(contrast(WHITE, WHITE), 1);
    assert.equal(contrast(hex("#777777"), WHITE).toFixed(2), "4.48", "the classic just-fails grey");
  });
});

describe("accent shades", () => {
  const check = (color: string) => {
    const light = deriveAccent(color, false, LIGHT_SURFACES)!;
    const dark = deriveAccent(color, true, DARK_SURFACES)!;
    for (const [s, surfaces] of [[light, LIGHT_SURFACES], [dark, DARK_SURFACES]] as const) {
      const a = hex(s.accent);
      assert.ok(contrast(a, hex(s.foreground)) >= AA, `${color}: text on accent ${s.accent}/${s.foreground}`);
      for (const bg of surfaces) assert.ok(contrast(a, bg) >= AA, `${color}: accent text ${s.accent} on surface`);
      for (const bg of surfaces) assert.ok(contrast(hex(s.softForeground), bg) >= AA, `${color}: soft text`);
    }
    return { light, dark };
  };

  it("every curated accent passes AA in both modes", () => {
    for (const a of ACCENTS) check(a.color);
  });

  it("fixes colours that fail: too light for light mode, too dark for dark mode", () => {
    for (const c of ["#ffff00", "#9be7ff", "#ffffff", "#000000", "#1a0f5c", "#ff00ff"]) check(c);
    const { light, dark } = check("#ffd60a");
    assert.ok(rgbToOklch(hex(light.accent)).l < rgbToOklch(hex("#ffd60a")).l, "yellow darkened for white text");
    assert.equal(dark.accent, "#ffd60a", "already fine on dark: unchanged");
    assert.equal(light.foreground, "#ffffff");
  });

  it("keeps the hue and stays as close as possible", () => {
    const { light } = check("#2563eb");
    assert.equal(light.accent, "#2563eb", "blue already passes on white");
    const pale = rgbToOklch(hex(check("#a0c4ff").light.accent));
    assert.ok(Math.abs(pale.h - rgbToOklch(hex("#a0c4ff")).h) < 3, "hue kept");
  });

  it("refuses what it cannot parse", () => {
    assert.equal(deriveAccent("url(x)", false, LIGHT_SURFACES), null);
    assert.equal(deriveAccent("#fff", false, []), null);
  });
});
