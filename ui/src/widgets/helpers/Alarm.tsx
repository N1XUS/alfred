// i18n: strict
// alarm.keypad: alarm panel state, code keypad (numeric codes) or code field (text codes), arm modes and disarm.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Input } from "@rivetjs/ui/input";
import { Delete, House, LogOut, Luggage, Moon, ShieldEllipsis, ShieldOff, Siren } from "lucide";
import { callService, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { FIELD } from "../../components/common.tsx";
import { mmss, stateWord } from "../../lib/format.ts";
import type { IconData } from "../../lib/icons.ts";
import { num } from "../caps.ts";
import { EntityTitle, WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { Tip } from "../../components/Tip.tsx";
import { ticker } from "../../components/live.tsx";
import { t, tOr } from "../../lib/i18n.ts";

/** Arm modes: [service suffix (label key `dashboards.widget.alarm.mode.<suffix>`), supported_features bit, icon]. */
const MODES: [string, number, IconData][] = [
  ["home", 1, House],
  ["away", 2, LogOut],
  ["night", 4, Moon],
  ["vacation", 32, Luggage],
  ["custom_bypass", 16, ShieldEllipsis],
];

const modeName = (m: string) => tOr(`dashboards.widget.alarm.mode.${m}`, m.replace(/_/g, " "));

function alarmLabel(state: string | undefined, next?: unknown): string {
  if (!state) return "–";
  if (state === "arming" && typeof next === "string") return t("dashboards.widget.alarm.arming_to", { mode: modeName(next.replace("armed_", "")) });
  return stateWord(state);
}

function tone(state: string | undefined): string {
  if (state === "triggered") return "bg-danger text-danger-foreground";
  if (state === "pending") return "bg-danger-soft text-danger-soft-foreground";
  if (state === "arming") return "bg-warning-soft text-warning-soft-foreground";
  if (state?.startsWith("armed")) return "bg-success-soft text-success-soft-foreground";
  return "bg-default text-muted";
}

export function AlarmPanel(props: { entityId: string; compact?: boolean }) {
  const st = entity(props.entityId);
  const code = signal("");
  const a = () => st()?.attributes ?? {};
  const format = () => a().code_format as string | null | undefined;
  const features = computed(() => num(a().supported_features) ?? 63);
  const modes = computed(() => MODES.filter((m) => features() & m[1]));
  const disarmed = () => st()?.state === "disarmed";
  const needCode = () => !!format() && (!disarmed() || a().code_arm_required !== false);
  const now = ticker(500, () => typeof st()?.attributes.delay_until === "string");
  const left = computed(() => {
    const d = st()?.attributes.delay_until;
    return typeof d === "string" && now() ? Math.max(0, (Date.parse(d) - now()) / 1000) : undefined;
  });
  const run = async (service: string) => {
    const data: Record<string, unknown> = { entity_id: props.entityId };
    if (code()) data.code = code();
    if (await callService("alarm_control_panel", service, data)) code.set("");
  };
  const press = (d: string) => code.update((c) => (c.length < 12 ? c + d : c));
  return (
    <div class="flex flex-col gap-3">
      <div class={["flex items-center justify-between gap-2 rounded-xl px-3 py-2 text-sm font-medium", tone(st()?.state)]} aria-live="polite">
        <span>{alarmLabel(st()?.state, a().next_state)}</span>
        {left() !== undefined && <span class="tabular-nums">{mmss(Math.ceil(left()!))}</span>}
      </div>
      {() =>
        needCode() ? (
          format() === "number" ? (
            <div class="flex flex-col gap-2">
              <div class="flex h-8 items-center justify-center gap-1.5 rounded-lg bg-surface-secondary" aria-label={t("dashboards.widget.alarm.digits", { n: code().length })}>
                {code()
                  .split("")
                  .map(() => (
                    <span class="size-2 rounded-full bg-foreground" />
                  ))}
              </div>
              <div role="group" aria-label={t("dashboards.widget.alarm.keypad")} dir="ltr" class="grid grid-cols-3 gap-1.5">
                {["1", "2", "3", "4", "5", "6", "7", "8", "9"].map((d) => (
                  <Button size="sm" variant="secondary" class="w-full" onPress={() => press(d)}>
                    {d}
                  </Button>
                ))}
                <span />
                <Button size="sm" variant="secondary" class="w-full" onPress={() => press("0")}>
                  0
                </Button>
                <Tip label={t("dashboards.widget.alarm.delete_digit")}>
                  <Button size="sm" variant="ghost" class="w-full" aria-label={t("dashboards.widget.alarm.delete_digit")} onPress={() => code.update((c) => c.slice(0, -1))}>
                    <Icon icon={Delete} size={16} class="rtl:-scale-x-100" />
                  </Button>
                </Tip>
              </div>
            </div>
          ) : (
            <Input
              variant={FIELD}
              type="password"
              aria-label={t("dashboards.widget.alarm.code_label")}
              placeholder={t("dashboards.widget.alarm.code")}
              autoComplete="off"
              value={() => code()}
              onInput={(e) => code.set(e.currentTarget.value)}
            />
          )
        ) : null
      }
      <div class="flex flex-wrap gap-1.5">
        {() =>
          disarmed() ? (
            modes().map(([svc, , icon]) => (
              <Button size="sm" variant="secondary" isDisabled={isUnavailable(st())} onPress={() => void run(`alarm_arm_${svc}`)}>
                <Icon icon={icon} size={14} />
                {modeName(svc)}
              </Button>
            ))
          ) : (
            <Button size="sm" variant="primary" isDisabled={isUnavailable(st())} onPress={() => void run("alarm_disarm")}>
              <Icon icon={ShieldOff} size={14} />
              {t("dashboards.widget.alarm.disarm")}
            </Button>
          )
        }
        {!props.compact && (
          <Button size="sm" variant="danger-soft" isDisabled={isUnavailable(st()) || st()?.state === "triggered"} onPress={() => void run("alarm_trigger")}>
            <Icon icon={Siren} size={14} />
            {t("dashboards.widget.alarm.trigger")}
          </Button>
        )}
      </div>
    </div>
  );
}

export function AlarmWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="alarm.keypad">
      <EntityTitle entityId={props.entityId} />
      <div class="mt-auto">
        <AlarmPanel entityId={props.entityId} compact />
      </div>
    </WidgetFrame>
  );
}
