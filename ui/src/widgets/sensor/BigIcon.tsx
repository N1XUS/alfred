// i18n: strict
// sensor.big_icon: large icon whose color and glyph follow threshold rules (presets per device class).
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { entity } from "../../api/ws.ts";
import { formatNumber, formatState } from "../../lib/format.ts";
import { deviceClass, isNumericState } from "../caps.ts";
import { EntityTitle, WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { RULE_ICONS, TONES, matchRule, rulesFrom } from "./thresholds.ts";

export function SensorBigIcon(props: WidgetProps) {
  const st = entity(props.entityId);
  const value = computed(() => (isNumericState(st()) ? Number(st()!.state) : undefined));
  const rule = computed(() => matchRule(rulesFrom(props.options.rules, deviceClass(st())), value()));
  const color = computed(() => TONES[rule().color]);
  const big = () => props.size === "large";
  return (
    <WidgetFrame
      entityId={props.entityId}
      size={props.size}
      widget="sensor.big_icon"
      style={{
        background: `linear-gradient(160deg, color-mix(in oklab, ${color()} 18%, var(--color-surface)), var(--color-surface) 75%)`,
        "border-color": `color-mix(in oklab, ${color()} 30%, var(--color-separator))`,
      }}
    >
      <div class={["flex flex-1 gap-3", props.size === "medium" ? "flex-row items-center" : "flex-col"]}>
        <div
          class={["flex shrink-0 items-center justify-center rounded-2xl transition-colors duration-500", big() ? "size-24" : "size-14"]}
          style={{
            background: `color-mix(in oklab, ${color()} 20%, transparent)`,
            color: color(),
          }}
        >
          <Icon icon={RULE_ICONS[rule().icon] ?? RULE_ICONS.gauge} size={big() ? 52 : 30} strokeWidth={1.75} />
        </div>
        <div class={["flex min-w-0 flex-1 flex-col", props.size !== "medium" && "mt-auto"]}>
          <div class="flex items-baseline gap-1">
            {value() !== undefined ? (
              <>
                <span class={["font-display font-semibold tabular-nums tracking-tight", big() ? "text-5xl" : "text-3xl"]}>{formatNumber(value()!)}</span>
                <span class="text-sm text-muted">{st()?.attributes.unit_of_measurement ?? ""}</span>
              </>
            ) : (
              <span class="text-lg font-semibold">{formatState(st())}</span>
            )}
          </div>
          <EntityTitle entityId={props.entityId} subtitle="" class="mt-0.5 [&>span:last-child]:hidden" />
        </div>
      </div>
    </WidgetFrame>
  );
}
