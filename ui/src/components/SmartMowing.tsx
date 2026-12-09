// Lawn mower detail: smart mowing (mow in dry hours, skip wet days, send home in rain).
// Everyone sees today's plan; admins turn it on and edit the times and days.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Switch } from "@rivetjs/ui/switch";
import { toast } from "@rivetjs/ui/toast";
import { CloudRain } from "lucide";
import { errorMessage } from "../api/client.ts";
import { getSmartMowing, removeSmartMowing, setSmartMowing, type SmartMower, type SmartMowerView } from "../api/smartMow.ts";
import { isAdmin } from "../api/store.ts";
import { TimeInput } from "./DateTimeInputs.tsx";
import { Pick } from "./Pick.tsx";

const HOURS = [1, 1.5, 2, 3, 4, 5, 6, 8].map((h) => ({ value: String(h), label: `${h} h` }));
const DAYS = [
  [1, "Mon", "Monday"],
  [2, "Tue", "Tuesday"],
  [3, "Wed", "Wednesday"],
  [4, "Thu", "Thursday"],
  [5, "Fri", "Friday"],
  [6, "Sat", "Saturday"],
  [7, "Sun", "Sunday"],
] as const;
const hm = (iso: string | null) => (iso ? iso.slice(11, 16) : "");

/** Today's plan in one sentence. */
export function planText(v: SmartMowerView): string {
  const m = v.mower;
  const t = v.today;
  if (!m.enabled) return "Off: the mower runs on its own schedule.";
  const why = t.reason ? `: ${t.reason}` : "";
  if (t.overridden) return "Started again by hand after rain: left alone for today.";
  if (!m.schedule) {
    return t.docked_at ? `Sent home at ${hm(t.docked_at)} for rain. The mower keeps its own schedule.` : "Sends the mower home when it rains. The mower keeps its own schedule.";
  }
  switch (t.status) {
    case "held":
      return `Mowing from ${hm(t.planned)} instead of ${m.start}${why}.`;
    case "started":
      return `Started at ${hm(t.planned)}.`;
    case "skipped":
      return `No mowing today${why}.`;
    default:
      return t.docked_at ? `Sent home at ${hm(t.docked_at)} for rain; mows again in the next dry hours.` : `Mows from ${m.start} in the first ${m.hours} dry hours, done by ${m.until}.`;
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
  clientEffect(() => {
    void load();
    const id = setInterval(() => void load(), 60_000);
    return () => clearInterval(id);
  });
  const save = async (d: Partial<SmartMower>, done?: string) => {
    try {
      await setSmartMowing({ entity_id: props.entityId, ...d });
      if (done) toast.success(done);
      await load();
    } catch (err) {
      toast.danger("Could not save smart mowing", { description: errorMessage(err) });
    }
  };
  const turnOff = async () => {
    try {
      await removeSmartMowing(props.entityId);
      toast("Smart mowing off", { description: "The mower runs on its own schedule again." });
      await load();
    } catch (err) {
      toast.danger("Could not turn smart mowing off", { description: errorMessage(err) });
    }
  };
  const m = () => view()?.mower;
  const toggleDay = (d: number) => {
    const days = m()?.days ?? [];
    const next = days.includes(d) ? days.filter((x) => x !== d) : [...days, d];
    if (next.length) void save({ days: next });
  };
  return (
    <Show when={loaded() && (view() || isAdmin())}>
      <section class="flex flex-col gap-3 border-t border-separator/60 pt-4">
        <div class="flex items-center gap-2.5">
          <Icon icon={CloudRain} size={16} class="shrink-0 text-muted" />
          <span class="flex-1 font-medium">Mow in dry hours</span>
          <Switch
            size="sm"
            isDisabled={!isAdmin()}
            isSelected={() => !!view()}
            onChange={(on: boolean) => void (on ? save({}, "Smart mowing on: from 10:00, 3 dry hours a day") : turnOff())}
            aria-label="Mow in dry hours"
          />
        </div>
        <Show when={view()} fallback={<p class="text-sm text-muted">Alfred starts the mower in the first dry hours, skips wet days and sends it home when rain starts.</p>}>
          <p class="text-sm">{planText(view()!)}</p>
          <Show when={m()?.schedule}>
            <div class="flex flex-wrap items-center gap-2 text-sm">
              <span class="text-muted">From</span>
              <TimeInput class="w-[5.5rem]" aria-label="Earliest start" value={() => m()?.start ?? "10:00"} onChange={(t) => t && isAdmin() && void save({ start: t })} />
              <span class="text-muted">to</span>
              <TimeInput class="w-[5.5rem]" aria-label="Done by" value={() => m()?.until ?? "19:00"} onChange={(t) => t && isAdmin() && void save({ until: t })} />
              <Pick class="w-24" aria-label="Mowing time" items={HOURS} value={String(m()?.hours ?? 3)} isDisabled={!isAdmin()} onChange={(h) => void save({ hours: Number(h) })} />
            </div>
            <div class="flex flex-wrap gap-1" role="group" aria-label="Mowing days">
              <For each={DAYS as unknown as (readonly [number, string, string])[]} by={(d) => d[0]}>
                {(d) => (
                  <Button
                    size="sm"
                    variant={m()?.days.includes(d()[0]) ? "primary" : "secondary"}
                    aria-pressed={m()?.days.includes(d()[0]) ?? false}
                    aria-label={d()[2]}
                    isDisabled={!isAdmin()}
                    onPress={() => toggleDay(d()[0])}
                  >
                    {d()[1]}
                  </Button>
                )}
              </For>
            </div>
          </Show>
          <Show when={isAdmin()}>
            <div class="flex items-center gap-2.5 text-sm">
              <span class="flex-1 text-muted">Alfred starts the mower (off: it keeps its own schedule, Alfred only sends it home in rain)</span>
              <Switch size="sm" isSelected={() => !!m()?.schedule} onChange={(on: boolean) => void save({ schedule: on })} aria-label="Alfred starts the mower" />
            </div>
          </Show>
        </Show>
      </section>
    </Show>
  );
}
