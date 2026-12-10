// i18n: strict
// binary_sensor.icon: large device-class-aware icon card (door open / closed, motion detected / clear, wet / dry, …).
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import {
  Activity,
  AppWindow,
  Battery,
  BatteryLow,
  Bell,
  BellOff,
  Blinds,
  Car,
  CircleCheck,
  CircleDot,
  DoorClosed,
  DoorOpen,
  Droplets,
  Flame,
  Footprints,
  House,
  Lock,
  LockOpen,
  Plug,
  Power,
  PowerOff,
  ShieldCheck,
  Siren,
  Sun,
  Moon,
  TriangleAlert,
  Unplug,
  User,
  UserX,
  Vibrate,
  Warehouse,
  Waves,
  Wifi,
  WifiOff,
  Wind,
} from "lucide";
import { isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { formatState, relativeTime } from "../../lib/format.ts";
import type { IconData } from "../../lib/icons.ts";
import { deviceClass } from "../caps.ts";
import { EntityTitle, WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { t } from "../../lib/i18n.ts";

/** [on icon, off icon, "on" is an alert (warm accent) rather than a neutral activity]. */
const CLASSES: Record<string, [IconData, IconData, boolean]> = {
  door: [DoorOpen, DoorClosed, false],
  garage_door: [Warehouse, Warehouse, false],
  opening: [DoorOpen, DoorClosed, false],
  window: [AppWindow, Blinds, false],
  motion: [Footprints, ShieldCheck, false],
  occupancy: [User, UserX, false],
  presence: [House, UserX, false],
  moisture: [Droplets, CircleCheck, true],
  smoke: [Flame, ShieldCheck, true],
  gas: [Wind, ShieldCheck, true],
  carbon_monoxide: [TriangleAlert, ShieldCheck, true],
  safety: [TriangleAlert, ShieldCheck, true],
  problem: [TriangleAlert, CircleCheck, true],
  tamper: [Siren, ShieldCheck, true],
  vibration: [Vibrate, CircleDot, false],
  sound: [Bell, BellOff, false],
  lock: [LockOpen, Lock, true],
  battery: [BatteryLow, Battery, true],
  battery_charging: [Battery, Battery, false],
  connectivity: [Wifi, WifiOff, false],
  plug: [Plug, Unplug, false],
  power: [Power, PowerOff, false],
  light: [Sun, Moon, false],
  moving: [Activity, CircleDot, false],
  running: [Activity, CircleDot, false],
  cold: [Waves, CircleCheck, true],
  heat: [Flame, CircleCheck, true],
  parking: [Car, CircleDot, false],
};

export function BinaryIconCard(props: WidgetProps) {
  const st = entity(props.entityId);
  const on = computed(() => st()?.state === "on");
  const meta = computed(() => CLASSES[deviceClass(st())] ?? [CircleDot, CircleDot, false]);
  /** connectivity "off" is the alert case. */
  const alert = computed(() => (deviceClass(st()) === "connectivity" ? !on() && !isUnavailable(st()) : on() && meta()[2]));
  const tone = computed(() =>
    isUnavailable(st())
      ? "bg-default text-muted"
      : alert()
        ? "bg-danger-soft text-danger-soft-foreground"
        : on()
          ? "bg-warning-soft text-warning-soft-foreground"
          : "bg-surface-secondary text-muted",
  );
  const big = () => props.size === "large";
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="binary_sensor.icon" class={alert() ? "border-danger/40" : undefined}>
      <div class={["flex flex-1 gap-3", props.size === "medium" ? "flex-row items-center" : "flex-col"]}>
        <div class={["flex shrink-0 items-center justify-center rounded-2xl transition-colors duration-300", tone(), big() ? "size-24" : "size-14"]}>
          <Icon icon={on() ? meta()[0] : meta()[1]} size={big() ? 52 : 30} strokeWidth={1.75} />
        </div>
        <div class={["flex min-w-0 flex-col", props.size !== "medium" && "mt-auto"]}>
          <span class={["font-semibold tracking-tight", big() ? "text-3xl" : "text-xl", alert() && "text-danger"]} aria-live="polite">
            {formatState(st())}
          </span>
          <EntityTitle entityId={props.entityId} subtitle={st()?.last_changed ? t("dashboards.widget.binary.changed", { when: relativeTime(st()!.last_changed) }) : ""} />
        </div>
      </div>
    </WidgetFrame>
  );
}
