// i18n: strict
// sensor.sparkline (value + mini chart) and sensor.graph (bigger chart with range and min / max / mean).
// Lazy chunk: pulls in the chart component.
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Segment } from "@rivetjs/ui/segment";
import { api } from "../../api/client.ts";
import { entity } from "../../api/ws.ts";
import { HistoryChart } from "../../components/HistoryChart.tsx";
import { formatNumber, formatState } from "../../lib/format.ts";
import { isNumericState, num } from "../caps.ts";
import { EntityTitle, WidgetFrame, deviceClassLabel } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { t } from "../../lib/i18n.ts";

function hoursOf(v: unknown, fallback: number): number {
  const n = num(v);
  return n && n > 0 && n <= 24 * 31 ? n : fallback;
}

export function SensorSparkline(props: WidgetProps) {
  const st = entity(props.entityId);
  const hours = computed(() => hoursOf(props.options.hours, 24));
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="sensor.sparkline" class="gap-2">
      <div class="flex items-start justify-between gap-2">
        <EntityTitle entityId={props.entityId} subtitle={t("dashboards.widget.sparkline.subtitle", { kind: deviceClassLabel(st()?.attributes.device_class), hours: hours() })} />
        <div class="flex shrink-0 items-baseline gap-1">
          <span class="font-display text-2xl font-semibold tabular-nums tracking-tight">{isNumericState(st()) ? formatNumber(st()!.state) : formatState(st())}</span>
          <span class="text-xs text-muted">{isNumericState(st()) ? (st()?.attributes.unit_of_measurement ?? "") : ""}</span>
        </div>
      </div>
      <div class="-mx-1 mt-auto">{() => <HistoryChart entityId={props.entityId} hours={hours()} compact unit={st()?.attributes.unit_of_measurement} />}</div>
    </WidgetFrame>
  );
}

export function SensorGraph(props: WidgetProps) {
  const st = entity(props.entityId);
  const range = signal<string | number | null>(String(hoursOf(props.options.hours, 24)));
  const stats = signal<{ min: number; max: number; mean: number } | null>(null);
  clientEffect(() => {
    const h = Number(range() ?? 24);
    const id = props.entityId;
    if (props.options.show_stats === false) return;
    const end = Date.now();
    api
      .history([id], new Date(end - h * 3600_000).toISOString(), new Date(end).toISOString())
      .then((res) => {
        // One pass (no `Math.min(...vals)`: a week of history can exceed the argument limit and throw RangeError).
        let min = Infinity;
        let max = -Infinity;
        let sum = 0;
        let n = 0;
        for (const p of res[id] ?? []) {
          const v = Number(p.state);
          if (!Number.isFinite(v)) continue;
          if (v < min) min = v;
          if (v > max) max = v;
          sum += v;
          n++;
        }
        stats.set(n ? { min, max, mean: sum / n } : null);
      })
      .catch(() => stats.set(null));
  });
  const unit = () => st()?.attributes.unit_of_measurement ?? "";
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="sensor.graph">
      <div class="flex flex-wrap items-start justify-between gap-2">
        <EntityTitle entityId={props.entityId} />
        <Segment aria-label={t("dashboards.widget.graph.range")} size="sm" selectedKey={range}>
          <Segment.Item id="6">{t("dashboards.widget.graph.hours", { n: 6 })}</Segment.Item>
          <Segment.Item id="24">{t("dashboards.widget.graph.hours", { n: 24 })}</Segment.Item>
          <Segment.Item id="168">{t("dashboards.widget.graph.days", { n: 7 })}</Segment.Item>
        </Segment>
      </div>
      <div class="min-h-0 flex-1">
        {() => <HistoryChart entityId={props.entityId} hours={Number(range() ?? 24)} unit={unit()} height={props.size === "large" ? 220 : 120} />}
      </div>
      {() =>
        stats() ? (
          <dl class="grid grid-cols-3 gap-2 text-center text-xs">
            {(
              [
                [t("dashboards.widget.graph.min"), stats()!.min],
                [t("dashboards.widget.graph.mean"), stats()!.mean],
                [t("dashboards.widget.graph.max"), stats()!.max],
              ] as const
            ).map(([k, v]) => (
              <div class="rounded-lg bg-surface-secondary px-2 py-1">
                <dt class="text-muted">{k}</dt>
                <dd class="font-semibold tabular-nums">
                  {formatNumber(v, 1)} {unit()}
                </dd>
              </div>
            ))}
          </dl>
        ) : null
      }
    </WidgetFrame>
  );
}
