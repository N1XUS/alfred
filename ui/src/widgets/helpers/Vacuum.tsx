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
import { cap } from "../../lib/format.ts";
import { list, num } from "../caps.ts";
import { WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";

/** HA VacuumEntityFeature bits used here. */
const F = { PAUSE: 4, RETURN_HOME: 16, FAN_SPEED: 32, BATTERY: 64, LOCATE: 512, START: 8192 } as const;

const ACTIVITY: Record<string, string> = {
  cleaning: "Cleaning",
  docked: "Docked",
  paused: "Paused",
  idle: "Idle",
  returning: "Going home",
  error: "Needs help",
};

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
        <span class={["font-medium", st()?.state === "error" ? "text-danger" : "text-foreground"]}>{ACTIVITY[st()?.state ?? ""] ?? cap(st()?.state ?? "")}</span>
        {has(F.BATTERY) && battery() !== undefined && (
          <span class="inline-flex items-center gap-1 tabular-nums text-muted">
            <Icon icon={batteryIcon()} size={16} />
            {battery()}%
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
          {cleaning() ? "Pause" : st()?.state === "paused" ? "Resume" : "Clean"}
        </Button>
        {has(F.RETURN_HOME) && (
          <Tip label="Send home">
            <Button size={props.size ?? "sm"} variant="secondary" isIconOnly aria-label="Send home" isDisabled={disabled() || st()?.state === "docked"} onPress={() => run("return_to_base")}>
              <Icon icon={House} size={14} />
            </Button>
          </Tip>
        )}
        {has(F.LOCATE) && (
          <Tip label="Locate">
            <Button size={props.size ?? "sm"} variant="secondary" isIconOnly aria-label="Locate" isDisabled={disabled()} onPress={() => run("locate")}>
              <Icon icon={Locate} size={14} />
            </Button>
          </Tip>
        )}
      </div>
      {has(F.FAN_SPEED) && speeds().length > 0 && (
        <Pick
          aria-label="Suction"
          items={speeds().map((s) => ({ value: s, label: cap(s.replace(/_/g, " ")) }))}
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
