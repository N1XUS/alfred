// Unit tests for the house-zone period helpers in lib/calendar.ts (`npm test`). The house is in Europe/Amsterdam while
// the "browser" (this process) runs in America/New_York, so nothing may lean on the runtime's local time.
process.env.TZ = "America/New_York";

import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { housePeriod, wallClock, zonedHourStart, zonedMidnight } from "./calendar.ts";

const AMS = "Europe/Amsterdam";
const at = (iso: string) => Date.parse(iso);
const H = 3_600_000;

describe("house zone differs from the browser zone", () => {
  it("the runtime really is in another zone", () => {
    assert.equal(new Date(at("2026-12-10T12:00:00Z")).getTimezoneOffset(), 300);
  });
  it("today is the house day, not the browser day", () => {
    // 23:30 UTC on 10 Dec = 00:30 on 11 Dec in Amsterdam, still 10 Dec in New York.
    const p = housePeriod("day", at("2026-12-10T23:30:00Z"), AMS);
    assert.equal(p.startDay, "2026-12-11");
    assert.equal(p.start, at("2026-12-10T23:00:00Z"));
    assert.equal(p.end, at("2026-12-11T23:00:00Z"));
  });
});

describe("zonedMidnight", () => {
  it("winter / summer offsets", () => {
    assert.equal(zonedMidnight("2026-01-15", AMS), at("2026-01-14T23:00:00Z"));
    assert.equal(zonedMidnight("2026-07-15", AMS), at("2026-07-14T22:00:00Z"));
  });
  it("around the DST switches", () => {
    assert.equal(zonedMidnight("2026-03-29", AMS), at("2026-03-28T23:00:00Z"));
    assert.equal(zonedMidnight("2026-03-30", AMS), at("2026-03-29T22:00:00Z"));
    assert.equal(zonedMidnight("2026-10-25", AMS), at("2026-10-24T22:00:00Z"));
    assert.equal(zonedMidnight("2026-10-26", AMS), at("2026-10-25T23:00:00Z"));
  });
  it("a zone whose DST skips midnight: the first instant of the day", () => {
    // Havana springs forward at 00:00 → 01:00 on 8 Mar 2026.
    const t = zonedMidnight("2026-03-08", "America/Havana");
    assert.equal(wallClock(t, "America/Havana"), "2026-03-08T01:00");
    assert.equal(wallClock(t - 60_000, "America/Havana"), "2026-03-07T23:59");
  });
});

describe("housePeriod on DST days", () => {
  it("spring-forward day is 23 hours", () => {
    const p = housePeriod("day", at("2026-03-29T12:00:00Z"), AMS);
    assert.equal(p.startDay, "2026-03-29");
    assert.equal(p.endDay, "2026-03-30");
    assert.equal(p.end - p.start, 23 * H);
  });
  it("fall-back day is 25 hours", () => {
    const p = housePeriod("day", at("2026-10-25T12:00:00Z"), AMS);
    assert.equal(p.start, at("2026-10-24T22:00:00Z"));
    assert.equal(p.end - p.start, 25 * H);
  });
  it("stepping by days crosses the switch on midnights", () => {
    const next = housePeriod("day", at("2026-03-28T12:00:00Z"), AMS, 1);
    assert.equal(next.startDay, "2026-03-29");
    assert.equal(next.start, at("2026-03-28T23:00:00Z"));
    const prev = housePeriod("day", at("2026-03-30T12:00:00Z"), AMS, -1);
    assert.equal(prev.start, next.start);
  });
  it("week (Monday start) containing the switch", () => {
    // Sunday 29 Mar 2026 → week of Monday 23 Mar.
    const p = housePeriod("week", at("2026-03-29T20:00:00Z"), AMS);
    assert.equal(p.startDay, "2026-03-23");
    assert.equal(p.endDay, "2026-03-30");
    assert.equal(p.start, at("2026-03-22T23:00:00Z"));
    assert.equal(p.end, at("2026-03-29T22:00:00Z"));
    assert.equal(p.end - p.start, 7 * 24 * H - H);
    assert.equal(housePeriod("week", at("2026-03-29T20:00:00Z"), AMS, -1).startDay, "2026-03-16");
  });
  it("month and year", () => {
    const m = housePeriod("month", at("2026-03-15T12:00:00Z"), AMS);
    assert.equal(m.start, at("2026-02-28T23:00:00Z"));
    assert.equal(m.end, at("2026-03-31T22:00:00Z"));
    assert.equal(housePeriod("month", at("2026-01-15T12:00:00Z"), AMS, -1).startDay, "2025-12-01");
    const y = housePeriod("year", at("2026-06-01T12:00:00Z"), AMS);
    assert.equal(y.start, at("2025-12-31T23:00:00Z"));
    assert.equal(y.end, at("2026-12-31T23:00:00Z"));
  });
});

describe("zonedHourStart", () => {
  it("fall-back: the two 02:00 hours stay apart", () => {
    // 25 Oct 2026: 03:00 CEST → 02:00 CET, so 02:30 happens at 00:30Z and again at 01:30Z.
    const a = zonedHourStart(at("2026-10-25T00:30:00Z"), AMS);
    const b = zonedHourStart(at("2026-10-25T01:30:00Z"), AMS);
    assert.equal(a, at("2026-10-25T00:00:00Z"));
    assert.equal(b, at("2026-10-25T01:00:00Z"));
    assert.equal(wallClock(a, AMS), wallClock(b, AMS));
  });
  it("half-hour zones", () => {
    // 15:45 in Kolkata (UTC+5:30) → the hour began at 15:00 = 09:30Z.
    assert.equal(zonedHourStart(at("2026-12-10T10:15:00Z"), "Asia/Kolkata"), at("2026-12-10T09:30:00Z"));
    assert.equal(housePeriod("hour", at("2026-12-10T10:15:00Z"), "Asia/Kolkata", -1).start, at("2026-12-10T08:30:00Z"));
  });
});
