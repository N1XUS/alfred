// i18n: strict
// Lawn mower detail: smart mowing (mow in dry hours, skip wet days, send home in rain).
// Everyone sees today's plan; admins turn it on and edit the times and days.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { Show } from "@rivetjs/runtime/dom";
import { Switch } from "@rivetjs/ui/switch";
import { Separator } from "@rivetjs/ui/separator";
import { toast } from "@rivetjs/ui/toast";
import { ToggleButton } from "@rivetjs/ui/toggle-button";
import { ToggleButtonGroup } from "@rivetjs/ui/toggle-button-group";
import { CloudRain } from "lucide";
import { getSmartMowing, removeSmartMowing, setSmartMowing, type SmartMower, type SmartMowerView } from "../api/smartMow.ts";
import { attempt, isAdmin } from "../api/store.ts";
import { timeOnly, weekday } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { hubDeep } from "../lib/hubDeep.ts";
import { TimeInput } from "./DateTimeInputs.tsx";
import { Pick } from "./Pick.tsx";
import { CHIP_SOLID } from "./toggleClasses.ts";
import { poll } from "./live.tsx";

const HOURS = [1, 1.5, 2, 3, 4, 5, 6, 8];
/** ISO weekdays 1 (Monday) … 7; names from the locale (2024-01-01 was a Monday). */
const DAYS = [1, 2, 3, 4, 5, 6, 7];
const dayDate = (d: number) => new Date(Date.UTC(2024, 0, d, 12));
const hm = (iso: string | null) => (iso ? timeOnly(iso) : "");

/** Today's plan in one sentence. */
function planText(v: SmartMowerView): string {
  const m = v.mower;
  const day = v.today;
  if (!m.enabled) return t("automations.mow.plan_off");
  const why = hubDeep(day, "reason");
  if (day.overridden) return t("automations.mow.plan_overridden");
  if (!m.schedule) {
    return day.docked_at ? t("automations.mow.plan_docked_own", { time: hm(day.docked_at) }) : t("automations.mow.plan_rain_only");
  }
  switch (day.status) {
    case "held":
      return why ? t("automations.mow.plan_held_why", { time: hm(day.planned), start: m.start, why }) : t("automations.mow.plan_held", { time: hm(day.planned), start: m.start });
    case "started":
      return t("automations.mow.plan_started", { time: hm(day.planned) });
    case "skipped":
      return why ? t("automations.mow.plan_skipped_why", { why }) : t("automations.mow.plan_skipped");
    default:
      return day.docked_at
        ? t("automations.mow.plan_docked", { time: hm(day.docked_at) })
        : t("automations.mow.plan_default", { start: m.start, hours: m.hours, until: m.until });
  }
}

export function SmartMowing(props: { entityId: string }) {
  const view = signal<SmartMowerView | null>(null);
  const loaded = signal(false);
  const load = async () => {
    try {
      view.set((await getSmartMowing()).find((v) => v.mower.entity_id === props.entityId) ?? null);
    } catch {
      view.set(null);
    }
    loaded.set(true);
  };
  poll(60_000, () => void load(), { immediate: true });
  const save = (d: Partial<SmartMower>, done?: string) =>
    attempt(async () => {
      await setSmartMowing({ entity_id: props.entityId, ...d });
      if (done) toast.success(done);
      await load();
    }, t("automations.mow.save_failed"));
  const turnOff = () =>
    attempt(async () => {
      await removeSmartMowing(props.entityId);
      toast(t("automations.mow.off"), { description: t("automations.mow.off_hint") });
      await load();
    }, t("automations.mow.off_failed"));
  const m = () => view()?.mower;
  const setDays = (next: number[]) => {
    if (next.length) void save({ days: next });
  };
  return (
    <Show when={loaded() && (view() || isAdmin())}>
      <section class="flex flex-col gap-3">
        <Separator class="mb-1" />
        <div class="flex items-center gap-2.5">
          <Icon icon={CloudRain} size={16} class="shrink-0 text-muted" />
          <span class="flex-1 font-medium">{t("automations.mow.title")}</span>
          <Switch
            size="sm"
            isDisabled={!isAdmin()}
            isSelected={() => !!view()}
            onChange={(on: boolean) => void (on ? save({}, t("automations.mow.on")) : turnOff())}
            aria-label={t("automations.mow.title")}
          />
        </div>
        <Show when={view()} fallback={<p class="text-sm text-muted">{t("automations.mow.hint")}</p>}>
          <p class="text-sm">{planText(view()!)}</p>
          <Show when={m()?.schedule}>
            <div class="flex flex-wrap items-center gap-2 text-sm">
              <span class="text-muted">{t("automations.mow.from")}</span>
              <TimeInput class="w-[5.5rem]" aria-label={t("automations.mow.earliest")} value={() => m()?.start ?? "10:00"} onChange={(v) => v && isAdmin() && void save({ start: v })} />
              <span class="text-muted">{t("automations.mow.to")}</span>
              <TimeInput class="w-[5.5rem]" aria-label={t("automations.mow.done_by")} value={() => m()?.until ?? "19:00"} onChange={(v) => v && isAdmin() && void save({ until: v })} />
              <Pick class="w-24" aria-label={t("automations.mow.duration")} items={HOURS.map((h) => ({ value: String(h), label: t("automations.mow.hours", { n: h }) }))} value={String(m()?.hours ?? 3)} isDisabled={!isAdmin()} onChange={(h) => void save({ hours: Number(h) })} />
            </div>
            {/* Controlled by the saved plan (reloaded after each save); at least one day stays on. */}
            <ToggleButtonGroup
              aria-label={t("automations.mow.days")}
              selectionMode="multiple"
              disallowEmptySelection
              isDetached
              size="sm"
              selectedKeys={m()?.days ?? []}
              isDisabled={!isAdmin()}
              class="flex flex-wrap justify-start gap-1"
              onSelectionChange={(keys) => setDays(DAYS.filter((d) => keys.has(d)))}
            >
              {DAYS.map((d) => (
                <ToggleButton id={d} class={CHIP_SOLID} aria-label={weekday(dayDate(d), "long")}>
                  {weekday(dayDate(d), "short")}
                </ToggleButton>
              ))}
            </ToggleButtonGroup>
          </Show>
          <Show when={isAdmin()}>
            <div class="flex items-center gap-2.5 text-sm">
              <span class="flex-1 text-muted">{t("automations.mow.schedule_hint")}</span>
              <Switch size="sm" isSelected={() => !!m()?.schedule} onChange={(on: boolean) => void save({ schedule: on })} aria-label={t("automations.mow.schedule")} />
            </div>
          </Show>
        </Show>
      </section>
    </Show>
  );
}
