// i18n: strict
// sensor.gauge: arc gauge between min and max with green / warning / critical bands.
import { computed } from "@rivetjs/reactivity";
import type { Dict, State } from "../../api/types.ts";
import { entity } from "../../api/ws.ts";
import { formatNumber, formatState } from "../../lib/format.ts";
import { ArcDot, ArcRing, TONE, toFraction } from "../arc.tsx";
import { deviceClass, isNumericState, num } from "../caps.ts";
import { EntityTitle, WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { t } from "../../lib/i18n.ts";

interface GaugeScale {
  min: number;
  max: number;
  warn?: number;
  crit?: number;
  /** Lower values are worse (battery). */
  invert: boolean;
}

const SCALES: Record<string, Omit<GaugeScale, "invert"> & { invert?: boolean }> = {
  temperature: { min: -10, max: 40, warn: 26, crit: 30 },
  humidity: { min: 0, max: 100, warn: 65, crit: 80 },
  battery: { min: 0, max: 100, warn: 30, crit: 15, invert: true },
  carbon_dioxide: { min: 400, max: 2000, warn: 1000, crit: 1500 },
  co2: { min: 400, max: 2000, warn: 1000, crit: 1500 },
  pm25: { min: 0, max: 100, warn: 35, crit: 55 },
  power: { min: 0, max: 3500, warn: 2000, crit: 3000 },
  illuminance: { min: 0, max: 1000 },
  pressure: { min: 950, max: 1050 },
};

/** Defaults per device class, overridden by the widget options. */
function gaugeScale(st: State | undefined, options: Dict): GaugeScale {
  const base = SCALES[deviceClass(st)] ?? {
    min: 0,
    max: Math.max(100, Math.ceil((num(st?.state) ?? 50) * 2)),
  };
  const min = num(options.min) ?? base.min;
  const max = num(options.max) ?? base.max;
  return {
    min,
    max: max > min ? max : min + 1,
    warn: num(options.warn) ?? base.warn,
    crit: num(options.crit) ?? base.crit,
    invert: typeof options.invert === "boolean" ? options.invert : !!base.invert,
  };
}

export function gaugeDefaults(st: State | undefined): Dict {
  const s = gaugeScale(st, {});
  return {
    min: s.min,
    max: s.max,
    warn: s.warn,
    crit: s.crit,
    invert: s.invert,
  };
}

function severity(v: number, s: GaugeScale): "good" | "warn" | "bad" {
  const worse = (x: number | undefined) => x !== undefined && (s.invert ? v <= x : v >= x);
  return worse(s.crit) ? "bad" : worse(s.warn) ? "warn" : "good";
}

export function SensorGauge(props: WidgetProps) {
  const st = entity(props.entityId);
  const scale = computed(() => gaugeScale(st(), props.options));
  const value = computed(() => (isNumericState(st()) ? Number(st()!.state) : undefined));
  const sev = computed(() => (value() === undefined ? "good" : severity(value()!, scale())));
  const color = computed(() => (sev() === "bad" ? TONE.bad : sev() === "warn" ? TONE.warn : TONE.good));
  const bands = computed(() => {
    const s = scale();
    const f = (x: number) => toFraction(x, s.min, s.max);
    const faint = (c: string) => `color-mix(in oklab, ${c} 22%, transparent)`;
    if (s.warn === undefined && s.crit === undefined) return [];
    const w = s.warn ?? s.crit!;
    const c = s.crit ?? (s.invert ? s.min : s.max);
    return s.invert
      ? [
          { from: 0, to: f(c), color: faint(TONE.bad) },
          { from: f(c), to: f(w), color: faint(TONE.warn) },
        ]
      : [
          { from: f(w), to: f(c), color: faint(TONE.warn) },
          { from: f(c), to: 1, color: faint(TONE.bad) },
        ];
  });
  const fill = computed(() =>
    value() === undefined
      ? []
      : [
          {
            from: 0,
            to: toFraction(value()!, scale().min, scale().max),
            color: color(),
          },
        ],
  );
  const big = () => props.size === "large";
  const unit = () => st()?.attributes.unit_of_measurement ?? "";
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="sensor.gauge">
      <EntityTitle entityId={props.entityId} subtitle={sev() === "bad" ? t("dashboards.widget.gauge.critical") : sev() === "warn" ? t("dashboards.widget.gauge.elevated") : t("dashboards.widget.gauge.normal")} />
      <div class={["flex flex-1 items-center", props.size === "medium" ? "justify-between gap-4" : "justify-center"]}>
        <div
          class={["relative", big() ? "size-52" : "size-28"]}
          role="meter"
          aria-valuemin={scale().min}
          aria-valuemax={scale().max}
          aria-valuenow={value() ?? scale().min}
          aria-valuetext={formatState(st())}
        >
          <ArcRing segments={bands()} thickness={big() ? "16px" : "10px"} />
          <ArcRing segments={fill()} thickness={big() ? "16px" : "10px"} track="transparent" />
          {value() !== undefined && (
            <ArcDot fraction={toFraction(value()!, scale().min, scale().max)} inset={big() ? "8px" : "5px"} size={big() ? "16px" : "10px"} color={color()} />
          )}
          <div class="absolute inset-0 flex flex-col items-center justify-center">
            <span class={["font-display font-semibold tabular-nums tracking-tight", big() ? "text-4xl" : "text-xl"]}>
              {value() !== undefined ? formatNumber(value()!) : "–"}
            </span>
            <span class="text-[11px] text-muted">{unit()}</span>
          </div>
          <span class="absolute bottom-0 left-[12%] text-[10px] tabular-nums text-muted">{formatNumber(scale().min)}</span>
          <span class="absolute bottom-0 right-[12%] text-[10px] tabular-nums text-muted">{formatNumber(scale().max)}</span>
        </div>
      </div>
    </WidgetFrame>
  );
}
