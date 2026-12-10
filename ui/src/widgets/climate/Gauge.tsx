// i18n: strict
// climate.gauge: arc gauge of the current temperature against the target, with a target stepper.
import { computed } from "@rivetjs/reactivity";
import { entity } from "../../api/ws.ts";
import { ClimateStepper } from "../../components/controls.tsx";
import { stateWord } from "../../lib/format.ts";
import { ArcDot, ArcRing, TONE, toFraction } from "../arc.tsx";
import { climateAction, climateCurrent, climateHasRange, climateLimits, climateTarget, num } from "../caps.ts";
import { EntityTitle, fmtTemp, WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { t, tOr } from "../../lib/i18n.ts";

export function actionTone(action: string): string {
  return action === "heating" ? TONE.heat : action === "cooling" ? TONE.cool : action === "drying" ? TONE.dry : action === "fan" ? TONE.fan : TONE.idle;
}

export function actionLabel(action: string, mode: string | undefined): string {
  if (action === "off" || mode === "off") return t("common.state.off");
  if (action === "idle") return mode ? t("dashboards.widget.climate.mode_idle", { mode: stateWord(mode) }) : t("common.state.idle");
  return tOr(`dashboards.widget.climate.action.${action}`, stateWord(action));
}

export function ClimateGauge(props: WidgetProps) {
  const st = entity(props.entityId);
  const limits = computed(() => climateLimits(st()));
  const action = computed(() => climateAction(st()));
  const tone = computed(() => actionTone(action()));
  const range = computed(() => climateHasRange(st()) && st()?.state === "heat_cool");
  const cur = computed(() => climateCurrent(st()));
  const segments = computed(() => {
    const { min, max } = limits();
    const s = st();
    if (range()) {
      const lo = num(s?.attributes.target_temp_low) ?? min;
      const hi = num(s?.attributes.target_temp_high) ?? max;
      return [
        {
          from: toFraction(lo, min, max),
          to: toFraction(hi, min, max),
          color: `color-mix(in oklab, ${TONE.good} 70%, transparent)`,
        },
      ];
    }
    const target = climateTarget(s);
    if (target === undefined || s?.state === "off") return [];
    return [{ from: 0, to: toFraction(target, min, max), color: tone() }];
  });
  const big = () => props.size === "large";
  const dial = () => (big() ? "size-52" : "size-28");
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="climate.gauge">
      <EntityTitle entityId={props.entityId} subtitle={actionLabel(action(), st()?.state)} />
      <div class={["flex flex-1 items-center gap-4", props.size === "medium" ? "flex-row justify-between" : "flex-col justify-center"]}>
        <div dir="ltr" class={["relative shrink-0", dial()]} role="img" aria-label={t("dashboards.widget.climate.gauge_label", { current: fmtTemp(cur()), target: fmtTemp(climateTarget(st())) })}>
          <ArcRing segments={segments()} thickness={big() ? "14px" : "9px"} />
          {cur() !== undefined && (
            <ArcDot
              fraction={toFraction(cur()!, limits().min, limits().max)}
              inset={big() ? "7px" : "4.5px"}
              size={big() ? "18px" : "12px"}
              color="var(--color-surface)"
              class="border-2 border-foreground shadow-sm"
            />
          )}
          <div class="absolute inset-0 flex flex-col items-center justify-center">
            <span class={["font-display font-semibold tabular-nums tracking-tight", big() ? "text-5xl" : "text-2xl"]}>{fmtTemp(cur())}</span>
            <span class="text-[11px] text-muted">
              {range()
                ? `${fmtTemp(num(st()?.attributes.target_temp_low))}–${fmtTemp(num(st()?.attributes.target_temp_high))}`
                : t("dashboards.widget.climate.to", { temp: fmtTemp(climateTarget(st())) })}
            </span>
          </div>
        </div>
        {!range() && <ClimateStepper state={st} size={big() ? "md" : "sm"} />}
      </div>
    </WidgetFrame>
  );
}
