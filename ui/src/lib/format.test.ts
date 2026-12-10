// lib/format.ts follows the active UI language and keeps the house time zone (`npm test`).
import assert from "node:assert/strict";
import { beforeEach, describe, it } from "node:test";
import { bytes, count, dateTime, dayLabel, duration, formatInstant, formatNumber, formatState, money, relativeTime, setTimeZoneSource, timeOnly } from "./format.ts";
import { formatMessage, locale, setCatalog } from "./i18n.ts";
import type { State } from "../api/types.ts";

setCatalog("en", {
  "common.time.today": "Today",
  "common.time.just_now": "just now",
  "common.state.open": "Open",
  "common.state.unavailable": "Unavailable",
  "common.state.todo": "{n, plural, =0 {All done} other {# to do}}",
  "common.duration.hm": "{h}h {m}m",
});
setCatalog("uk", {
  "common.time.today": "Сьогодні",
  "common.time.just_now": "щойно",
  "common.state.open": "Відчинено",
  "common.state.todo": "{n, plural, =0 {Усе зроблено} one {# справа} few {# справи} many {# справ} other {# справи}}",
  "common.duration.hm": "{h} год {m} хв",
});

const st = (entity_id: string, state: string, attributes: Record<string, unknown> = {}) => ({ entity_id, state, attributes }) as unknown as State;
const T = Date.UTC(2026, 11, 10, 13, 5, 9);

beforeEach(() => {
  locale.set("en");
  setTimeZoneSource(() => "Europe/Kyiv");
});

describe("format.ts locale", () => {
  it("numbers follow the active locale", () => {
    assert.equal(formatNumber(1234.56), "1,234.6");
    assert.equal(count(12345), "12,345");
    locale.set("uk");
    assert.equal(formatNumber(1234.56), "1 234,6");
    locale.set("pl");
    assert.equal(money(3.3, "€"), "€3,30");
    assert.equal(bytes(1536), "1,5 KB");
  });

  it("dates in the locale, times in the house zone", () => {
    assert.equal(timeOnly(T), "03:05 PM");
    locale.set("uk");
    assert.equal(timeOnly(T), "15:05");
    setTimeZoneSource(() => "UTC");
    assert.equal(timeOnly(T), "13:05");
    locale.set("uk");
    assert.match(formatInstant(T, { month: "long", day: "numeric" }), /10 грудня/);
    locale.set("he");
    assert.match(formatInstant(T, { weekday: "long" }), /יום/);
    locale.set("ar");
    assert.ok(dateTime(new Date(T).toISOString()).length > 0);
  });

  it("relative and day labels translate", () => {
    const iso = new Date(T - 10_000).toISOString();
    assert.equal(relativeTime(iso, T), "just now");
    locale.set("uk");
    assert.equal(relativeTime(iso, T), "щойно");
    assert.match(relativeTime(new Date(T - 3 * 3600_000).toISOString(), T), /3 години тому/);
    assert.equal(dayLabel("2026-12-10", T), "Сьогодні");
  });

  it("entity states and durations translate", () => {
    assert.equal(formatState(st("binary_sensor.door", "on", { device_class: "door" })), "Open");
    assert.equal(formatState(st("todo.shop", "0")), "All done");
    assert.equal(duration(3 * 3600 + 5 * 60), "3h 5m");
    locale.set("uk");
    assert.equal(formatState(st("binary_sensor.door", "on", { device_class: "door" })), "Відчинено");
    assert.equal(formatState(st("todo.shop", "3")), "3 справи");
    assert.equal(formatState(st("todo.shop", "5")), "5 справ");
    assert.equal(formatState(st("light.x", "unavailable")), "Unavailable", "en fallback for a missing key");
    assert.equal(duration(3 * 3600 + 5 * 60), "3 год 5 хв");
  });

  it("catalog {x, ago} uses relativeTime", () => {
    locale.set("en");
    assert.equal(formatMessage("seen {t, ago}", { t: new Date(Date.now() - 1000).toISOString() }, "en"), "seen just now");
  });
});
