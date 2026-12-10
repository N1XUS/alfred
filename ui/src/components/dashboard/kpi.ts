// KPI card math (pure; unit-tested in kpi.test.ts): this period so far vs the same stretch of the previous one.
// Counters (statistics with `change`, e.g. kWh, litres) compare the amount added; measurements compare the mean.
import type { StatPeriod, StatRow } from "../../api/types.ts";

/** Start of the period containing `t` (local time; weeks start on Monday), `back` periods earlier. */
export function periodStart(t: number, period: StatPeriod, back = 0): number {
  const d = new Date(t);
  d.setMinutes(0, 0, 0);
  if (period === "hour") {
    d.setHours(d.getHours() - back);
    return d.getTime();
  }
  d.setHours(0);
  if (period === "day") d.setDate(d.getDate() - back);
  else if (period === "week") d.setDate(d.getDate() - ((d.getDay() + 6) % 7) - 7 * back);
  else {
    d.setDate(1);
    d.setMonth(d.getMonth() - back);
  }
  return d.getTime();
}

/** Statistics granularity to fetch for a comparison period. */
export function kpiGranularity(period: StatPeriod): StatPeriod {
  return period === "month" ? "day" : "hour";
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

export function kpiWindows(now: number, period: StatPeriod): KpiWindows {
  const curStart = periodStart(now, period);
  const prevStart = periodStart(now, period, 1);
  // Hour compare: the whole previous hour (hourly rows cannot be cut finer).
  const prevEnd = period === "hour" ? curStart : Math.min(curStart, prevStart + (now - curStart));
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

export const COMPARE_LABEL: Record<StatPeriod, string> = {
  hour: "vs last hour",
  day: "vs this time yesterday",
  week: "vs this point last week",
  month: "vs this point last month",
};

export const PERIOD_NOUN: Record<StatPeriod, string> = {
  hour: "This hour",
  day: "Today",
  week: "This week",
  month: "This month",
};
