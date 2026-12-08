// Energy page panel: smart EV charging per charger (ready-by time, hours needed, charger power) and
// what Alfred would do / is doing now. Admins edit; everyone sees the plan.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Switch } from "@rivetjs/ui/switch";
import { toast } from "@rivetjs/ui/toast";
import { Car, Plus, Trash2 } from "lucide";
import { errorMessage } from "../../api/client.ts";
import { getSmartCharging, removeSmartCharging, setSmartCharging, type SmartCharger, type SmartChargerView } from "../../api/smartCharge.ts";
import { entityName, isAdmin } from "../../api/store.ts";
import { allStates } from "../../api/ws.ts";
import { formatNumber } from "../../lib/format.ts";
import { Panel, SectionTitle } from "../common.tsx";
import { TimeInput } from "../DateTimeInputs.tsx";
import { Pick } from "../Pick.tsx";

const HOURS = [1, 2, 3, 4, 5, 6, 8, 10].map((h) => ({ value: String(h), label: `${h} h` }));
const POWER = [3.7, 7.4, 11, 22].map((k) => ({ value: String(k), label: `${formatNumber(k, 1)} kW` }));
const hm = (iso: string) => iso.slice(11, 16);

/** Charging switches that have a status sensor next to them and no smart charging yet. */
function candidates(views: SmartChargerView[]) {
  const ids = new Set(allStates().map((s) => s.entity_id));
  return allStates()
    .filter((s) => s.entity_id.startsWith("switch.") && s.entity_id.endsWith("_charging"))
    .filter((s) => ids.has(`sensor.${s.entity_id.slice(7, -9)}_status`))
    .filter((s) => !views.some((v) => v.charger.switch === s.entity_id))
    .map((s) => ({ value: s.entity_id, label: entityName(s.entity_id, s).replace(/ Charging$/, "") }));
}

export function SmartCharging() {
  const views = signal<SmartChargerView[] | null>(null);
  const adding = signal("");
  const load = async () => {
    try {
      views.set(await getSmartCharging());
    } catch {
      views.set([]);
    }
  };
  clientEffect(() => {
    void load();
    const id = setInterval(() => void load(), 60_000);
    // A savings tip turned smart charging on.
    const reload = () => void load();
    window.addEventListener("alfred:smart_charge", reload);
    return () => {
      clearInterval(id);
      window.removeEventListener("alfred:smart_charge", reload);
    };
  });
  const save = async (data: Partial<SmartCharger> & { switch: string }, done?: string) => {
    try {
      await setSmartCharging(data);
      if (done) toast.success(done);
      await load();
    } catch (err) {
      toast.danger("Could not save smart charging", { description: errorMessage(err) });
    }
  };
  const remove = async (c: SmartCharger) => {
    try {
      await removeSmartCharging(c.switch);
      toast(`${c.name}: smart charging off`, { description: "The charger charges as soon as the car is plugged in again." });
      await load();
    } catch (err) {
      toast.danger("Could not remove smart charging", { description: errorMessage(err) });
    }
  };
  return (
    <Show when={(views()?.length ?? 0) > 0 || (isAdmin() && candidates(views() ?? []).length > 0)}>
      <Panel>
        <SectionTitle title="Smart charging" icon={Car} count={views()?.length || undefined} />
        <p class="mb-3 text-sm text-muted">When the car is plugged in, Alfred waits for the cheapest hours that still finish by the time you need it.</p>
        <ul class="flex flex-col divide-y divide-separator/60">
          <For each={views() ?? []} by={(v) => v.charger.switch}>
            {(v) => <ChargerRow v={v()} onSave={save} onRemove={remove} />}
          </For>
        </ul>
        <Show when={isAdmin() && candidates(views() ?? []).length > 0}>
          <div class="mt-3 flex flex-wrap items-center gap-2 border-t border-separator/60 pt-3">
            <Pick
              class="min-w-48 flex-1"
              aria-label="Charger"
              items={[{ value: "", label: "Choose a charger" }, ...candidates(views() ?? [])]}
              value={adding}
            />
            <Button
              size="sm"
              isDisabled={!adding()}
              onPress={() => {
                const sw = adding();
                adding.set("");
                void save({ switch: sw }, "Smart charging on: ready by 07:00, 3 h of charging");
              }}
            >
              <Icon icon={Plus} size={16} />
              Charge smartly
            </Button>
          </div>
        </Show>
      </Panel>
    </Show>
  );
}

/** Charger status sensor value ("waiting_for_car") in words ("Waiting for car"). */
function statusText(s: string | null | undefined): string {
  if (!s || s === "unknown" || s === "unavailable") return "Status unknown";
  const t = s.replace(/_/g, " ");
  return t.charAt(0).toUpperCase() + t.slice(1);
}

function ChargerRow(props: { v: SmartChargerView; onSave: (d: Partial<SmartCharger> & { switch: string }) => Promise<void>; onRemove: (c: SmartCharger) => Promise<void> }) {
  const c = () => props.v.charger;
  const set = (d: Partial<SmartCharger>) => void props.onSave({ switch: c().switch, ...d });
  const plan = () => {
    const s = props.v.session;
    if (s) {
      return s.held
        ? `Holding the charge until ${hm(s.start)}, then charging until ${hm(s.end)} at ${formatNumber(s.window_avg, 2)} instead of ${formatNumber(s.now_avg, 2)} per kWh.`
        : `Charging in the cheap window until ${hm(s.end)}.`;
    }
    const w = props.v.cheapest_now;
    if (!c().enabled) return "Off: the charger charges as soon as the car is plugged in.";
    if (!w) return "No electricity prices yet: the car charges right away.";
    const gain = w.now != null ? w.now - w.average : 0;
    return gain >= 0.01
      ? `Plugged in now, it would charge ${hm(w.start)}–${hm(w.end)} at ${formatNumber(w.average, 2)} ${w.unit} (now ${formatNumber(w.now ?? 0, 2)}).`
      : "Plugged in now, it would charge right away: no cheaper hours before the ready-by time.";
  };
  return (
    <li class="flex flex-col gap-2 py-3 first:pt-0 last:pb-0">
      <div class="flex flex-wrap items-center gap-2.5">
        <Icon icon={Car} size={16} class="shrink-0 text-muted" />
        <span class="min-w-0 flex-1 truncate font-medium">{c().name}</span>
        <span class="text-xs text-muted">{statusText(props.v.status)}</span>
        <Switch size="sm" isDisabled={!isAdmin()} isSelected={() => c().enabled} onChange={(on: boolean) => set({ enabled: on })} aria-label={`Smart charging for ${c().name}`} />
        <Show when={isAdmin()}>
          <Button size="sm" variant="ghost" isIconOnly aria-label={`Stop smart charging for ${c().name}`} onPress={() => void props.onRemove(c())}>
            <Icon icon={Trash2} size={16} />
          </Button>
        </Show>
      </div>
      <Show when={c().enabled}>
        <div class="flex flex-wrap items-center gap-2 pl-[26px] text-sm">
          <span class="text-muted">Ready by</span>
          <TimeInput class="w-[5.5rem]" aria-label="Ready by" value={() => c().ready_by} onChange={(t) => t && isAdmin() && set({ ready_by: t })} />
          <Pick class="w-24" aria-label="Charging time needed" items={HOURS} value={String(c().hours)} isDisabled={!isAdmin()} onChange={(h) => set({ hours: Number(h) })} />
          <Pick class="w-28" aria-label="Charger power" items={POWER} value={String(c().power_kw)} isDisabled={!isAdmin()} onChange={(k) => set({ power_kw: Number(k) })} />
        </div>
      </Show>
      <p class="pl-[26px] text-xs leading-snug text-muted">{plan()}</p>
    </li>
  );
}
