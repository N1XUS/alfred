// i18n: strict
// Long-term statistics chart (GET /api/statistics): mean line inside a dashed min/max envelope for measurements,
// bars of the per-period change for totals (energy, gas, water meters). Charts draw left→right in every language.
// Hourly measurement charts over ≤ 48 h read the 5-minute tier (chartGranularity).
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { BarChart } from "@rivetjs/ui/chart";
import { ComposedChart } from "@rivetjs/ui/composed-chart";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { api, errorMessage } from "../api/client.ts";
import type { StatGranularity, StatMeta, StatPeriod, StatRow } from "../api/types.ts";
import { formatInstant, formatNumber } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";

/** Cached `statistics/meta` (one request per session). */
let metaPromise: Promise<StatMeta[]> | null = null;
export function statisticsMeta(): Promise<StatMeta[]> {
  if (!metaPromise)
    metaPromise = api.statisticsMeta().catch((err) => {
      metaPromise = null;
      throw err;
    });
  return metaPromise;
}

/** Bucket label for an ISO start time at a given period. */
export function periodLabel(iso: string, period: StatPeriod | "hour" | "day" | "month"): string {
  if (period === "hour") return formatInstant(iso, { weekday: "short", hour: "2-digit", minute: "2-digit" });
  if (period === "month") return formatInstant(iso, { month: "short", year: "2-digit" });
  return formatInstant(iso, { day: "numeric", month: "short" });
}

/** Sensible range for a statistics period when only the period is known (dashboard card). */
export function defaultRange(period: StatPeriod): {
  start: number;
  end: number;
} {
  const end = Date.now();
  const days = period === "hour" ? 2 : period === "day" ? 30 : period === "week" ? 182 : 365;
  return { start: end - days * 86400_000, end };
}

/** Ranges up to this long read the 5-minute tier for hourly measurement charts (kept ~10 days on the hub). */
const SHORT_RANGE_MS = 48 * 3600_000;

/**
 * Granularity to fetch: an hourly chart of a measurement over a short range uses the 5-minute tier (finer line, same
 * envelope). Counters keep hourly bars (a 5-minute bar is too small to read); longer ranges keep their period.
 */
export function chartGranularity(period: StatPeriod, start: number, end: number, meta: StatMeta | undefined): StatGranularity {
  return period === "hour" && end - start <= SHORT_RANGE_MS && meta?.has_mean === true ? "5minute" : period;
}

function niceMin(values: number[]): number {
  if (!values.length) return 0;
  const min = Math.min(...values);
  const max = Math.max(...values);
  if (min < 0) return Math.floor(min - (max - min) * 0.1);
  return max - min < min * 0.5 ? Math.max(0, Math.floor(min - Math.max(1, (max - min) * 0.3))) : 0;
}

export function StatisticsChart(props: { entityId: string; start: number; end: number; period: StatPeriod; height?: number; unit?: string | null }) {
  const rows = signal<StatRow[] | null>(null);
  const error = signal("");

  clientEffect(() => {
    const id = props.entityId;
    const start = props.start;
    const end = props.end;
    const period = props.period;
    rows.set(null);
    error.set("");
    statisticsMeta()
      .catch(() => [] as StatMeta[])
      .then((meta) => {
        const g = chartGranularity(period, start, end, meta.find((m) => m.entity_id === id));
        return api.statistics([id], new Date(start).toISOString(), new Date(end).toISOString(), g);
      })
      .then((res) => rows.set(res[id] ?? []))
      .catch((err) => {
        error.set(errorMessage(err));
        rows.set([]);
      });
  });

  const kind = computed<"mean" | "change" | null>(() => {
    const r = rows() ?? [];
    if (r.some((x) => x.mean != null || x.min != null || x.max != null)) return "mean";
    if (r.some((x) => x.change != null)) return "change";
    return null;
  });

  const round = (v: number | null | undefined) => (v == null ? null : Math.round(v * 100) / 100);
  const data = computed(() =>
    (rows() ?? []).map((x) => ({
      label: periodLabel(x.start, props.period),
      max: round(x.max ?? x.mean),
      min: round(x.min ?? x.mean),
      mean: round(x.mean ?? (x.min != null && x.max != null ? (x.min + x.max) / 2 : null)),
      change: round(x.change),
    })),
  );
  const yMin = computed(() => niceMin(data().flatMap((d) => [d.min, d.max].filter((v): v is number => v != null))));
  const fmt = (v: number) => (props.unit ? t("dashboards.card.value_unit", { value: formatNumber(v, 2), unit: props.unit }) : formatNumber(v, 2));
  const height = () => props.height ?? 180;

  return (
    <div class="w-full">
      {() =>
        rows() === null ? (
          <Skeleton class="w-full rounded-xl" style={{ height: `${height()}px` }} />
        ) : error() ? (
          <p class="py-6 text-center text-sm text-muted">{t("dashboards.stats.unavailable", { error: error() })}</p>
        ) : kind() === null ? (
          <p class="py-6 text-center text-sm text-muted">{t("dashboards.stats.empty")}</p>
        ) : kind() === "change" ? (
          <BarChart
            data={data()}
            index="label"
            series={[
              {
                key: "change",
                label: props.unit ? t("dashboards.stats.change_unit", { unit: props.unit }) : t("dashboards.stats.change"),
                color: "var(--chart-1)",
              },
            ]}
            height={height()}
            showLegend={false}
            valueFormatter={fmt}
            aria-label={t("dashboards.stats.label")}
          />
        ) : (
          <ComposedChart
            data={data()}
            index="label"
            series={[
              // Min / max envelope as dashed lines around the mean (area fills are translucent, so a
              // masked band would leak the colour below the minimum).
              {
                key: "max",
                label: t("dashboards.widget.graph.max"),
                type: "line",
                dashed: true,
                color: "var(--warning)",
              },
              {
                key: "mean",
                label: t("dashboards.widget.graph.mean"),
                type: "line",
                color: "var(--accent)",
              },
              {
                key: "min",
                label: t("dashboards.widget.graph.min"),
                type: "line",
                dashed: true,
                color: "var(--chart-3)",
              },
            ]}
            height={height()}
            showLegend={false}
            minValue={yMin()}
            valueFormatter={fmt}
            aria-label={t("dashboards.stats.label")}
          />
        )
      }
    </div>
  );
}
