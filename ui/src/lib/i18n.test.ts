// Unit tests for the runtime i18n (`npm test`).
import assert from "node:assert/strict";
import { beforeEach, describe, it } from "node:test";
import { dirOf, formatMessage, hasKey, hubText, locale, LOCALES, normalizeLocale, placeholders, pluralCategory, registerFormatter, setCatalog, t, tOr } from "./i18n.ts";

const EN = {
  "shell.nav.home": "Home",
  "shell.inbox.count": "{n, plural, one {# notification} other {# notifications}}",
  "common.greet": "Hello, {name}!",
  "common.only_en": "English only",
  "hub.repairs.offline.title": "{name} is offline",
};

beforeEach(() => {
  setCatalog("en", EN);
  locale.set("en");
});

describe("t()", () => {
  it("falls back: active locale → en → key", () => {
    setCatalog("uk", { "shell.nav.home": "Дім", "common.greet": "Привіт, {name}!" });
    locale.set("uk");
    assert.equal(t("shell.nav.home"), "Дім");
    assert.equal(t("common.only_en"), "English only");
    assert.equal(t("common.nope"), "common.nope");
    assert.equal(hasKey("common.nope"), false);
    assert.equal(tOr("common.nope", "fallback"), "fallback");
    assert.equal(tOr(undefined, "fallback"), "fallback");
  });

  it("interpolates params (missing ones render empty)", () => {
    assert.equal(t("common.greet", { name: "Ada" }), "Hello, Ada!");
    assert.equal(t("common.greet"), "Hello, !");
    assert.equal(formatMessage("{a} and {b}", { a: 1, b: "x" }, "en"), "1 and x");
    assert.equal(formatMessage("no braces", undefined, "en"), "no braces");
  });

  it("formats numbers in the locale", () => {
    assert.equal(formatMessage("{n, number} kWh", { n: 1234.5 }, "en"), "1,234.5 kWh");
    assert.equal(formatMessage("{n, number}", { n: 1234.5 }, "uk"), "1 234,5");
  });

  it("selects", () => {
    const s = "{kind, select, mfa {codes} other {{source}}}";
    assert.equal(formatMessage(s, { kind: "mfa" }, "en"), "codes");
    assert.equal(formatMessage(s, { kind: "ip", source: "10.0.0.1" }, "en"), "10.0.0.1");
  });

  it("uses custom formatters", () => {
    registerFormatter("upper", (v) => String(v).toUpperCase());
    assert.equal(formatMessage("{x, upper}!", { x: "hi" }, "en"), "HI!");
  });

  it("renders hub texts by key, else the English field", () => {
    const issue = { title: "Lamp is offline", i18n: { title: "repairs.offline.title", params: { name: "Lamp" } } };
    setCatalog("he", { "hub.repairs.offline.title": "{name} לא מחובר" });
    locale.set("he");
    assert.equal(hubText(issue, "title"), "Lamp לא מחובר");
    const plain = { title: "Plain", i18n: { title: "repairs.unknown" } };
    const bare = { title: "No keys" };
    assert.equal(hubText(plain, "title"), "Plain");
    assert.equal(hubText(bare, "title"), "No keys");
  });
});

describe("plurals", () => {
  const msg = "{n, plural, =0 {none} zero {Z#} one {O#} two {T#} few {F#} many {M#} other {X#}}";
  const f = (n: number, loc: string) => formatMessage(msg, { n }, loc);

  it("en: one / other, exact =0 first", () => {
    assert.equal(f(0, "en"), "none");
    assert.equal(f(1, "en"), "O1");
    assert.equal(f(2, "en"), "X2");
    locale.set("en");
    assert.equal(t("shell.inbox.count", { n: 1 }), "1 notification");
    assert.equal(t("shell.inbox.count", { n: 5 }), "5 notifications");
  });

  it("uk / ru: one, few, many", () => {
    for (const loc of ["uk", "ru"]) {
      assert.equal(f(1, loc), "O1");
      assert.equal(f(21, loc), "O21");
      assert.equal(f(3, loc), "F3");
      assert.equal(f(22, loc), "F22");
      assert.equal(f(5, loc), "M5");
      assert.equal(f(11, loc), "M11");
      assert.equal(f(1.5, loc), "X1.5".replace(".", ","));
    }
  });

  it("pl: one, few, many", () => {
    assert.equal(f(1, "pl"), "O1");
    assert.equal(f(2, "pl"), "F2");
    assert.equal(f(5, "pl"), "M5");
    assert.equal(f(22, "pl"), "F22");
    assert.equal(f(12, "pl"), "M12");
  });

  it("ar: zero, one, two, few, many, other", () => {
    assert.equal(pluralCategory(0, "ar"), "zero");
    assert.equal(pluralCategory(1, "ar"), "one");
    // European Portuguese: 0 is "other" (CLDR's default pt is Brazil, where 0 is "one").
    assert.equal(pluralCategory(0, "pt"), "other");
    assert.equal(pluralCategory(1, "pt"), "one");
    assert.equal(pluralCategory(2, "ar"), "two");
    assert.equal(pluralCategory(3, "ar"), "few");
    assert.equal(pluralCategory(11, "ar"), "many");
    assert.equal(pluralCategory(100, "ar"), "other");
    assert.match(f(2, "ar"), /^T/);
  });

  it("he: one, two, other", () => {
    assert.equal(f(1, "he"), "O1");
    assert.equal(f(2, "he"), "T2");
    assert.equal(f(7, "he"), "X7");
  });

  it("falls back to other when a category is missing", () => {
    assert.equal(formatMessage("{n, plural, one {a} other {b}}", { n: 3 }, "uk"), "b");
  });
});

describe("locales", () => {
  it("normalizes tags to shipped locales", () => {
    assert.equal(normalizeLocale("uk-UA"), "uk");
    assert.equal(normalizeLocale("zh-Hant-TW"), "zh-TW");
    assert.equal(normalizeLocale("zh"), "zh-CN");
    assert.equal(normalizeLocale("iw"), "he");
    assert.equal(normalizeLocale("de"), undefined);
    assert.equal(normalizeLocale(null), undefined);
  });

  it("lists 14 languages; he and ar are right-to-left", () => {
    assert.equal(LOCALES.length, 14);
    assert.deepEqual(LOCALES.filter((l) => l.dir === "rtl").map((l) => l.code), ["he", "ar"]);
    assert.equal(dirOf("he"), "rtl");
    assert.equal(dirOf("uk"), "ltr");
  });

  it("extracts placeholders, nested too", () => {
    assert.deepEqual(placeholders("{a} {n, plural, one {# {b}} other {{c}}}"), ["a", "b", "c", "n"]);
  });
});
