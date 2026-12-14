// i18n: strict
// KPI card math (pure; unit-tested in kpi.test.ts): this period so far vs the same stretch of the previous one.
// Captions (`dashboards.kpi.*`) are picked in DashboardCards.tsx.
// Counters (statistics with `change`, e.g. kWh, litres) compare the amount added; measurements compare the mean.
import type { StatGranularity, StatPeriod, StatRow } from "../../api/types.ts";
import { housePeriod } from "../../lib/calendar.ts";

/**
 * Start of the period containing `t` on the house clock (`tz`; undefined = the runtime's zone; weeks start on Monday),
 * `back` periods earlier. Shared house-zone period math (lib/calendar.ts `housePeriod`): DST days are 23 / 25 hours.
 */
export function periodStart(t: number, period: StatPeriod, back = 0, tz?: string): number {
  return housePeriod(period, t, tz, -back).start;
}

/**
 * Statistics granularity to fetch for a comparison period. Hour / day compares read the 5-minute tier (kept ~10 days),
 * so "the same stretch of the previous period" is cut to 5 minutes instead of a whole hour.
 */
export function kpiGranularity(period: StatPeriod): StatGranularity {
  return period === "month" ? "day" : period === "week" ? "hour" : "5minute";
}

export interface KpiWindows {
  /** Fetch from here … */
  start: number;
  /** … to here (now). */
  end: number;
  curStart: number;
  prevStart: number;
  /** End of the comparable stretch of the previous period (same time elapsed). */
  prevEnd: number;
}

/** Windows for `period` on the house clock (`tz`, see `periodStart`). */
export function kpiWindows(now: number, period: StatPeriod, tz?: string): KpiWindows {
  const curStart = periodStart(now, period, 0, tz);
  const prevStart = periodStart(now, period, 1, tz);
  const prevEnd = Math.min(curStart, prevStart + (now - curStart));
  return { start: prevStart, end: now, curStart, prevStart, prevEnd };
}

export interface KpiFigures {
  kind: "change" | "mean";
  current: number | null;
  previous: number | null;
  /** (current − previous) / |previous|; null when either is missing or previous is 0. */
  delta: number | null;
}

/** Sum of `change` (counters) or mean of `mean` over each window. Rows are bucketed by their start time. */
export function kpiFigures(rows: readonly StatRow[], w: KpiWindows): KpiFigures {
  const kind = rows.some((r) => typeof r.change === "number") ? "change" : "mean";
  const pick = (from: number, to: number): number | null => {
    const vals: number[] = [];
    for (const r of rows) {
      const t = Date.parse(r.start);
      if (!(t >= from && t < to)) continue;
      const v = kind === "change" ? r.change : r.mean;
      if (typeof v === "number" && Number.isFinite(v)) vals.push(v);
    }
    if (!vals.length) return null;
    const sum = vals.reduce((a, b) => a + b, 0);
    return kind === "change" ? sum : sum / vals.length;
  };
  const current = pick(w.curStart, w.end + 1);
  const previous = pick(w.prevStart, w.prevEnd);
  const delta = current !== null && previous !== null && previous !== 0 ? (current - previous) / Math.abs(previous) : null;
  return { kind, current, previous, delta };
}

/** Trend direction; changes under half a percent read as flat. */
export function trendOf(delta: number | null): "up" | "down" | "neutral" {
  if (delta === null || Math.abs(delta) < 0.005) return "neutral";
  return delta > 0 ? "up" : "down";
}
