// HomeKit Bridge entry details: pairing QR / setup code (admins), paired controllers, exposed accessories,
// TVs that need their own accessory-mode entry, and the reset-pairing action.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { QRCode } from "@rivetjs/ui/qr-code";
import { House, RotateCcw, Tv } from "lucide";
import { errorMessage } from "../api/client.ts";
import { homekitApi, type HomeKitStatus } from "../api/homekit.ts";
import { attempt, entityName, isAdmin } from "../api/store.ts";
import { LoadError, Loading } from "./common.tsx";
import { confirm } from "./confirm.tsx";

const KIND_LABEL: Record<string, string> = {
  light: "Light",
  switch: "Switch",
  outlet: "Outlet",
  media_switch: "Switch",
  stateless: "Button",
  fan: "Fan",
  garage: "Garage door",
  covering: "Window covering",
  lock: "Lock",
  thermostat: "Thermostat",
  temperature: "Temperature",
  humidity: "Humidity",
  light_sensor: "Light sensor",
  co2: "CO₂",
  air_quality: "Air quality",
  battery: "Battery",
  motion: "Motion",
  contact: "Contact",
  occupancy: "Occupancy",
  leak: "Leak",
  smoke: "Smoke",
  co: "CO",
  security: "Security system",
  valve: "Valve",
  tv: "Television",
  remote_tv: "Television",
};

export function HomeKitPanel(props: { entryId: string; onEntriesChanged: () => void }) {
  const status = signal<HomeKitStatus | null>(null);
  const error = signal("");
  const busy = signal(false);

  const load = async () => {
    error.set("");
    try {
      status.set(await homekitApi.status(props.entryId));
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    void load();
    // Pairing happens on the phone: refresh while the panel is open.
    const id = setInterval(() => void load(), 5000);
    return () => clearInterval(id);
  });

  const reset = async () => {
    const yes = await confirm({
      title: "Reset HomeKit pairing?",
      body: "Every paired Apple device loses access. The bridge gets a new identity and setup code; add it again in the Home app.",
      confirmLabel: "Reset pairing",
      danger: true,
    });
    if (!yes) return;
    busy.set(true);
    const s = await attempt(() => homekitApi.reset(props.entryId), "Could not reset pairing", "Pairing reset");
    busy.set(false);
    if (s) status.set(s);
  };

  const createTv = async (entityId: string) => {
    busy.set(true);
    const e = await attempt(() => homekitApi.createAccessory(entityId), "Could not create the TV accessory", `HomeKit accessory created for ${entityName(entityId)}`);
    busy.set(false);
    if (e) {
      props.onEntriesChanged();
      void load();
    }
  };

  return (
    <div class="flex flex-col gap-5">
      {() => {
        const s = status();
        if (!s) return error() ? <LoadError message={error()} onRetry={load} /> : <Loading label="Loading HomeKit status…" />;
        return (
          <>
            <div class="flex flex-wrap items-center gap-2">
              <Chip size="sm" variant="soft" color={s.paired ? "success" : "warning"}>
                {s.paired ? "Paired" : "Not paired"}
              </Chip>
              <Chip size="sm" variant="soft">
                {s.mode === "accessory" ? "Accessory mode" : "Bridge"}
              </Chip>
              <span class="text-xs text-muted">
                Port {s.port} · {s.accessories.length} {s.accessories.length === 1 ? "accessory" : "accessories"} · {s.connections} active{" "}
                {s.connections === 1 ? "session" : "sessions"}
              </span>
            </div>

            {isAdmin() && s.setup_code && s.setup_uri ? (
              <div class="flex flex-col items-center gap-4 rounded-2xl bg-surface-secondary p-4 sm:flex-row sm:items-start">
                <div class="rounded-xl bg-white p-2">
                  <QRCode value={s.setup_uri} size={168} aria-label="HomeKit pairing QR code" />
                </div>
                <div class="flex min-w-0 flex-1 flex-col gap-2">
                  <p class="text-xs uppercase tracking-wide text-muted">Setup code</p>
                  <p class="whitespace-nowrap font-mono text-2xl font-semibold tracking-wider tabular-nums sm:text-3xl">{s.setup_code}</p>
                  <ol class="list-decimal pl-4 text-sm text-muted">
                    <li>On the iPhone open Home → + → Add Accessory.</li>
                    <li>Scan this QR code, or tap “More options…”, pick “{s.name}” and type the code.</li>
                    <li>Accept “Uncertified Accessory”, then pick rooms.</li>
                  </ol>
                </div>
              </div>
            ) : !isAdmin() ? (
              <Alert status="default">
                <Alert.Content>
                  <Alert.Description>Ask an administrator for the HomeKit setup code.</Alert.Description>
                </Alert.Content>
              </Alert>
            ) : null}

            {isAdmin() && (
              <section class="flex flex-col gap-2">
                <h3 class="text-sm font-semibold">Paired controllers</h3>
                {s.controllers?.length ? (
                  <ul class="flex flex-col gap-1">
                    <For each={s.controllers} by={(c) => c.id}>
                      {(c) => (
                        <li class="flex items-center gap-2 rounded-xl bg-surface-secondary px-3 py-2 text-sm">
                          <Icon icon={House} size={14} class="text-muted" />
                          <span class="min-w-0 flex-1 truncate font-mono text-xs">{c().id}</span>
                          {c().admin && (
                            <Chip size="sm" variant="soft">
                              Admin
                            </Chip>
                          )}
                        </li>
                      )}
                    </For>
                  </ul>
                ) : (
                  <p class="text-sm text-muted">None yet. Apple devices in the same home share one pairing.</p>
                )}
                <div>
                  <Button size="sm" variant="danger-soft" isPending={busy()} onPress={reset}>
                    <Icon icon={RotateCcw} size={14} />
                    Reset pairing
                  </Button>
                </div>
              </section>
            )}

            {s.needs_accessory_mode.length > 0 && (
              <section class="flex flex-col gap-2">
                <h3 class="text-sm font-semibold">TVs need their own accessory</h3>
                <p class="text-xs text-muted">Apple Home only shows televisions that are paired on their own, not through a bridge.</p>
                <ul class="flex flex-col gap-1">
                  <For each={s.needs_accessory_mode} by={(id) => id}>
                    {(id) => (
                      <li class="flex items-center gap-2 rounded-xl bg-surface-secondary px-3 py-2 text-sm">
                        <Icon icon={Tv} size={14} class="text-muted" />
                        <span class="min-w-0 flex-1 truncate">{entityName(id())}</span>
                        {isAdmin() && (
                          <Button size="sm" variant="secondary" isPending={busy()} onPress={() => createTv(id())}>
                            Create accessory
                          </Button>
                        )}
                      </li>
                    )}
                  </For>
                </ul>
              </section>
            )}

            {s.truncated > 0 && (
              <Alert status="warning">
                <Alert.Content>
                  <Alert.Description>
                    {s.truncated} entities are over the 150-accessory limit of a bridge. Narrow the filter or add a second bridge.
                  </Alert.Description>
                </Alert.Content>
              </Alert>
            )}

            <section class="flex flex-col gap-2">
              <h3 class="text-sm font-semibold">Exposed ({s.accessories.length})</h3>
              <ul class="flex max-h-64 flex-col gap-1 overflow-y-auto">
                <For each={s.accessories} by={(a) => a.entity_id}>
                  {(a) => (
                    <li class="flex items-center gap-2 px-1 py-1 text-sm">
                      <span class="min-w-0 flex-1 truncate">{a().name}</span>
                      <span class="text-xs text-muted">{KIND_LABEL[a().kind] ?? a().kind}</span>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          </>
        );
      }}
    </div>
  );
}
