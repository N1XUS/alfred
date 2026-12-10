// i18n: strict
// vacuum.controls: activity + battery, one primary action (clean / pause), dock, locate,
// and the suction level when the vacuum supports it.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { BatteryCharging, BatteryFull, BatteryLow, BatteryMedium, House, Locate, Pause, Play } from "lucide";
import { callService, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { Pick } from "../../components/Pick.tsx";
import { Tip } from "../../components/Tip.tsx";
import { formatNumber, stateWord } from "../../lib/format.ts";
import { list, num } from "../caps.ts";
import { modeWord, WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { t, tOr } from "../../lib/i18n.ts";

/** HA VacuumEntityFeature bits used here. */
const F = { PAUSE: 4, RETURN_HOME: 16, FAN_SPEED: 32, BATTERY: 64, LOCATE: 512, START: 8192 } as const;

/** Activity in words: `dashboards.widget.activity.<state>` (cleaning, docked, returning, error, …), else the shared state word. */
const activity = (s: string) => tOr(`dashboards.widget.activity.${s}`, stateWord(s));

export function VacuumControls(props: { entityId: string; size?: "sm" | "md" }) {
  const st = entity(props.entityId);
  const f = () => num(st()?.attributes.supported_features) ?? 0;
  const has = (bit: number) => (f() & bit) !== 0;
  const run = (service: string, data: Record<string, unknown> = {}) => void callService("vacuum", service, { entity_id: props.entityId, ...data });
  const disabled = () => isUnavailable(st());
  const cleaning = () => st()?.state === "cleaning";
  const battery = computed(() => num(st()?.attributes.battery_level));
  const speeds = computed(() => list(st()?.attributes.fan_speed_list).map(String));
  const batteryIcon = () => {
    const b = battery() ?? 0;
    if (st()?.state === "docked" && b < 100) return BatteryCharging;
    return b >= 80 ? BatteryFull : b >= 40 ? BatteryMedium : BatteryLow;
  };
  return (
    <div class="flex flex-col gap-3">
      <div class="flex items-center justify-between gap-2 text-sm">
        <span class={["font-medium", st()?.state === "error" ? "text-danger" : "text-foreground"]}>{st()?.state ? activity(st()!.state) : ""}</span>
        {has(F.BATTERY) && battery() !== undefined && (
          <span class="inline-flex items-center gap-1 tabular-nums text-muted">
            <Icon icon={batteryIcon()} size={16} />
            {t("dashboards.widget.percent", { pct: formatNumber(battery()!, 0) })}
          </span>
        )}
      </div>
      <div class="flex items-center gap-1.5">
        <Button
          size={props.size ?? "sm"}
          variant="primary"
          class="flex-1"
          isDisabled={disabled() || (cleaning() ? !has(F.PAUSE) : !has(F.START))}
          onPress={() => run(cleaning() ? "pause" : "start")}
        >
          <Icon icon={cleaning() ? Pause : Play} size={14} />
          {cleaning() ? t("dashboards.widget.control.pause") : st()?.state === "paused" ? t("dashboards.widget.control.resume") : t("dashboards.widget.control.clean")}
        </Button>
        {has(F.RETURN_HOME) && (
          <Tip label={t("dashboards.widget.vacuum.send_home")}>
            <Button size={props.size ?? "sm"} variant="secondary" isIconOnly aria-label={t("dashboards.widget.vacuum.send_home")} isDisabled={disabled() || st()?.state === "docked"} onPress={() => run("return_to_base")}>
              <Icon icon={House} size={14} />
            </Button>
          </Tip>
        )}
        {has(F.LOCATE) && (
          <Tip label={t("dashboards.widget.vacuum.locate")}>
            <Button size={props.size ?? "sm"} variant="secondary" isIconOnly aria-label={t("dashboards.widget.vacuum.locate")} isDisabled={disabled()} onPress={() => run("locate")}>
              <Icon icon={Locate} size={14} />
            </Button>
          </Tip>
        )}
      </div>
      {has(F.FAN_SPEED) && speeds().length > 0 && (
        <Pick
          aria-label={t("dashboards.widget.vacuum.suction")}
          items={speeds().map((s) => ({ value: s, label: modeWord(s) }))}
          value={String(st()?.attributes.fan_speed ?? "")}
          isDisabled={disabled()}
          onChange={(v) => run("set_fan_speed", { fan_speed: v })}
        />
      )}
    </div>
  );
}

export function VacuumWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="vacuum.controls">
      <WidgetHeader entityId={props.entityId} showToggle={false} />
      <div class="mt-auto">
        <VacuumControls entityId={props.entityId} />
      </div>
    </WidgetFrame>
  );
}
