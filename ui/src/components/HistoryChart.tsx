// i18n: strict
// Recent history of one entity: an area chart for numeric states, a coloured state timeline otherwise.
// Both draw left→right (time axis) in every language, RTL included.
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { AreaChart } from "@rivetjs/ui/chart";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { api, errorMessage } from "../api/client.ts";
import type { HistoryPoint } from "../api/types.ts";
import { formatNumber, isNumeric, stateWord, timeOnly } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";

interface HistoryChartProps {
  entityId: string;
  hours: number;
  height?: number;
  unit?: string;
  /** Chart this numeric attribute instead of the state (e.g. climate `current_temperature`). */
  attribute?: string;
  /** Hide axes and grid (compact sparkline look). */
  compact?: boolean;
}

/** Bucket numeric points into at most `max` evenly spaced samples (last value per bucket). */
function downsample(points: { t: number; v: number }[], start: number, end: number, max: number) {
  if (points.length <= max) return points;
  const size = (end - start) / max;
  const out: { t: number; v: number }[] = [];
  let i = 0;
  let last = points[0].v;
  for (let b = 0; b < max; b++) {
    const bEnd = start + (b + 1) * size;
    while (i < points.length && points[i].t <= bEnd) last = points[i++].v;
    out.push({ t: bEnd, v: last });
  }
  return out;
}

const STATE_COLORS = ["bg-accent", "bg-warning", "bg-success", "bg-danger", "bg-muted"];

export function HistoryChart(props: HistoryChartProps) {
  const points = signal<HistoryPoint[] | null>(null);
  const error = signal("");
  const range = signal<{ start: number; end: number }>({ start: 0, end: 0 });

  clientEffect(() => {
    const hours = props.hours;
    const id = props.entityId;
    const end = Date.now();
    const start = end - hours * 3600_000;
    points.set(null);
    error.set("");
    range.set({ start, end });
    // A newer entity / range replaces this request: drop its late answer.
    let cancelled = false;
    api
      .history([id], new Date(start).toISOString(), new Date(end).toISOString())
      .then((res) => {
        if (cancelled) return;
        const attr = props.attribute;
        const list = res[id] ?? [];
        points.set(
          attr
            ? list.map((p) => ({
                ...p,
                state: String(p.attributes?.[attr] ?? "unknown"),
              }))
            : list,
        );
      })
      .catch((err) => {
        if (cancelled) return;
        error.set(errorMessage(err));
        points.set([]);
      });
    return () => {
      cancelled = true;
    };
  });

  const numeric = computed(() => {
    const p = points();
    if (!p || !p.length) return false;
    const valid = p.filter((x) => x.state !== "unavailable" && x.state !== "unknown");
    return valid.length > 0 && valid.every((x) => isNumeric(x.state));
  });

  const chartData = computed(() => {
    const p = points() ?? [];
    const { start, end } = range();
    const raw = p.filter((x) => isNumeric(x.state)).map((x) => ({ t: Date.parse(x.last_changed), v: Number(x.state) }));
    if (raw.length === 1) raw.push({ t: end, v: raw[0].v });
    else if (raw.length) raw.push({ t: end, v: raw[raw.length - 1].v });
    return downsample(raw, Math.max(start, raw[0]?.t ?? start), end, 48).map((x) => ({
      time: timeOnly(new Date(x.t).toISOString()),
      value: Math.round(x.v * 100) / 100,
    }));
  });

  const yMin = computed(() => {
    const vals = chartData().map((d) => d.value);
    if (!vals.length) return 0;
    const min = Math.min(...vals);
    const max = Math.max(...vals);
    if (min < 0) return Math.floor(min - (max - min) * 0.1);
    // Keep 0 as the floor unless the data sits in a narrow band far above it (temperatures, humidity).
    return max - min < min * 0.5 ? Math.max(0, Math.floor(min - Math.max(1, (max - min) * 0.3))) : 0;
  });

  const segments = computed(() => {
    const p = points() ?? [];
    const { start, end } = range();
    const total = end - start || 1;
    const states = [...new Set(p.map((x) => x.state))];
    return p.map((x, i) => {
      const s = Math.max(start, Date.parse(x.last_changed));
      const e = i + 1 < p.length ? Date.parse(p[i + 1].last_changed) : end;
      return {
        key: `${i}-${x.last_changed}`,
        state: x.state,
        left: ((s - start) / total) * 100,
        width: Math.max(0.4, ((e - s) / total) * 100),
        color:
          x.state === "unavailable" || x.state === "unknown"
            ? "bg-default"
            : x.state === "off"
              ? "bg-surface-tertiary"
              : STATE_COLORS[states.indexOf(x.state) % STATE_COLORS.length],
      };
    });
  });

  return (
    <div class="w-full">
      {() =>
        points() === null ? (
          <Skeleton
            class="w-full rounded-xl"
            style={{
              height: `${props.compact ? 64 : (props.height ?? 160)}px`,
            }}
          />
        ) : error() ? (
          <p class="py-6 text-center text-sm text-muted">{t("dashboards.history.unavailable", { error: error() })}</p>
        ) : !points()!.length ? (
          <p class="py-6 text-center text-sm text-muted">{t("dashboards.history.empty")}</p>
        ) : numeric() ? (
          <AreaChart
            data={chartData()}
            index="time"
            series={[
              {
                key: "value",
                label: props.unit ? t("dashboards.history.value_unit", { unit: props.unit }) : t("dashboards.history.value"),
              },
            ]}
            height={props.compact ? 64 : (props.height ?? 160)}
            showLegend={false}
            showGrid={!props.compact}
            showXAxis={!props.compact}
            showYAxis={!props.compact}
            minValue={yMin()}
            valueFormatter={(v: number) => (props.unit ? t("dashboards.card.value_unit", { value: formatNumber(v, 2), unit: props.unit }) : formatNumber(v, 2))}
            aria-label={t("dashboards.history.label")}
          />
        ) : (
          <div>
            <div class="relative h-8 w-full overflow-hidden rounded-lg bg-surface-secondary">
              <For each={segments()} by={(s) => s.key}>
                {(seg) => (
                  <div class={["absolute inset-y-0", seg().color]} style={{ left: `${seg().left}%`, width: `${seg().width}%` }} title={stateWord(seg().state)} />
                )}
              </For>
            </div>
            <div class="mt-2 flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted">
              <For each={[...new Map(segments().map((s) => [s.state, s])).values()]} by={(s) => s.state}>
                {(s) => (
                  <span class="flex items-center gap-1.5">
                    <span class={["size-2.5 rounded-sm", s().color]} />
                    {stateWord(s().state)}
                  </span>
                )}
              </For>
            </div>
          </div>
        )
      }
    </div>
  );
}
