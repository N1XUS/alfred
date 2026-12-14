// Unit tests for the KPI card math (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { StatRow } from "../../api/types.ts";
import { kpiFigures, kpiGranularity, kpiWindows, periodStart, trendOf } from "./kpi.ts";

const local = (y: number, m: number, d: number, h = 0, min = 0) => new Date(y, m - 1, d, h, min).getTime();
const iso = (t: number) => new Date(t).toISOString();

describe("periodStart", () => {
  // Thursday 10 Dec 2026, 14:35 local.
  const now = local(2026, 12, 10, 14, 35);
  it("hour / day", () => {
    assert.equal(periodStart(now, "hour"), local(2026, 12, 10, 14));
    assert.equal(periodStart(now, "hour", 1), local(2026, 12, 10, 13));
    assert.equal(periodStart(now, "day"), local(2026, 12, 10));
    assert.equal(periodStart(now, "day", 1), local(2026, 12, 9));
  });
  it("week starts Monday", () => {
    assert.equal(periodStart(now, "week"), local(2026, 12, 7));
    assert.equal(periodStart(now, "week", 1), local(2026, 11, 30));
    assert.equal(periodStart(local(2026, 12, 13, 9), "week"), local(2026, 12, 7));
  });
  it("month", () => {
    assert.equal(periodStart(now, "month"), local(2026, 12, 1));
    assert.equal(periodStart(now, "month", 1), local(2026, 11, 1));
    assert.equal(periodStart(local(2026, 1, 15), "month", 1), local(2025, 12, 1));
  });
  it("granularity", () => {
    assert.equal(kpiGranularity("hour"), "5minute");
    assert.equal(kpiGranularity("day"), "5minute");
    assert.equal(kpiGranularity("week"), "hour");
    assert.equal(kpiGranularity("month"), "day");
  });
});

describe("kpiFigures", () => {
  const now = local(2026, 12, 10, 3, 30);
  const w = kpiWindows(now, "day");
  it("windows: same elapsed stretch yesterday", () => {
    assert.equal(w.curStart, local(2026, 12, 10));
    assert.equal(w.prevStart, local(2026, 12, 9));
    assert.equal(w.prevEnd, local(2026, 12, 9, 3, 30));
  });
  it("counters sum change; yesterday is cut at the same time of day", () => {
    const rows: StatRow[] = [
      { start: iso(local(2026, 12, 9, 0)), change: 1 },
      { start: iso(local(2026, 12, 9, 1)), change: 1 },
      { start: iso(local(2026, 12, 9, 2)), change: 1 },
      { start: iso(local(2026, 12, 9, 3)), change: 1 },
      { start: iso(local(2026, 12, 9, 12)), change: 50 },
      { start: iso(local(2026, 12, 10, 0)), change: 2 },
      { start: iso(local(2026, 12, 10, 1)), change: 3 },
      { start: iso(local(2026, 12, 10, 3)), change: 1 },
    ];
    const f = kpiFigures(rows, w);
    assert.equal(f.kind, "change");
    assert.equal(f.current, 6);
    assert.equal(f.previous, 4);
    assert.equal(f.delta, 0.5);
  });
  it("measurements average the mean", () => {
    const rows: StatRow[] = [
      { start: iso(local(2026, 12, 9, 0)), mean: 20 },
      { start: iso(local(2026, 12, 9, 1)), mean: 22 },
      { start: iso(local(2026, 12, 10, 0)), mean: 18 },
      { start: iso(local(2026, 12, 10, 1)), mean: 18 },
    ];
    const f = kpiFigures(rows, w);
    assert.equal(f.kind, "mean");
    assert.equal(f.current, 18);
    assert.equal(f.previous, 21);
    assert.ok(Math.abs(f.delta! - -3 / 21) < 1e-9);
  });
  it("no previous data / zero previous: no delta", () => {
    assert.equal(kpiFigures([{ start: iso(local(2026, 12, 10, 1)), change: 3 }], w).delta, null);
    const zero = kpiFigures(
      [
        { start: iso(local(2026, 12, 9, 1)), change: 0 },
        { start: iso(local(2026, 12, 10, 1)), change: 3 },
      ],
      w,
    );
    assert.equal(zero.previous, 0);
    assert.equal(zero.delta, null);
    assert.deepEqual(kpiFigures([], w), { kind: "mean", current: null, previous: null, delta: null });
  });
  it("hour compare: same elapsed minutes of the previous hour (5-minute rows)", () => {
    const at = local(2026, 12, 10, 14, 20);
    const hw = kpiWindows(at, "hour");
    assert.equal(hw.prevStart, local(2026, 12, 10, 13));
    assert.equal(hw.prevEnd, local(2026, 12, 10, 13, 20));
    const rows: StatRow[] = [0, 5, 10, 15, 30, 45].map((m) => ({ start: iso(local(2026, 12, 10, 13, m)), change: 1 }));
    rows.push({ start: iso(local(2026, 12, 10, 14, 0)), change: 2 }, { start: iso(local(2026, 12, 10, 14, 15)), change: 2 });
    const f = kpiFigures(rows, hw);
    assert.equal(f.previous, 4);
    assert.equal(f.current, 4);
    assert.equal(f.delta, 0);
  });
  it("trendOf", () => {
    assert.equal(trendOf(null), "neutral");
    assert.equal(trendOf(0.001), "neutral");
    assert.equal(trendOf(0.2), "up");
    assert.equal(trendOf(-0.2), "down");
  });
});

describe("periodStart in the house zone", () => {
  const AMS = "Europe/Amsterdam";
  const at = (s: string) => Date.parse(s);
  it("day / week / month start on house midnights, whatever the runtime zone", () => {
    // 30 Mar 2026 10:00 in Amsterdam (CEST, the day after the switch).
    const now = at("2026-03-30T08:00:00Z");
    assert.equal(periodStart(now, "day", 0, AMS), at("2026-03-29T22:00:00Z"));
    // Yesterday was the 23-hour spring-forward day: its midnight is still CET.
    assert.equal(periodStart(now, "day", 1, AMS), at("2026-03-28T23:00:00Z"));
    assert.equal(periodStart(now, "week", 0, AMS), at("2026-03-29T22:00:00Z"));
    assert.equal(periodStart(now, "week", 1, AMS), at("2026-03-22T23:00:00Z"));
    assert.equal(periodStart(now, "month", 0, AMS), at("2026-02-28T23:00:00Z"));
  });
  it("kpi windows across a fall-back day compare the same elapsed time", () => {
    const now = at("2026-10-26T09:00:00Z"); // 10:00 CET, day after the 25-hour day
    const w = kpiWindows(now, "day", AMS);
    assert.equal(w.curStart, at("2026-10-25T23:00:00Z"));
    assert.equal(w.prevStart, at("2026-10-24T22:00:00Z"));
    assert.equal(w.prevEnd, w.prevStart + (now - w.curStart));
  });
});
