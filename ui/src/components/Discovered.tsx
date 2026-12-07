// "Discovered" inbox on the Integrations page: devices the hub's shared watchers (zeroconf, SSDP, passive Tuya)
// found that are not configured yet. Nothing is added without the admin pressing Configure and saving the form.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { EyeOff, Plug, Radar, RefreshCw, Settings2, Undo2 } from "lucide";
import { attempt, isAdmin } from "../api/store.ts";
import { discovered, discoveryApi, refreshDiscovered, type Discovered, type DiscoverySource } from "../api/discovery.ts";
import { SectionTitle } from "./common.tsx";

const SOURCE_LABEL: Record<DiscoverySource, string> = { mdns: "Zeroconf", ssdp: "SSDP", tuya: "Tuya broadcast", mqtt: "MQTT", bluetooth: "Bluetooth" };

export function DiscoveredSection(props: { onConfigure: (d: Discovered) => void }) {
  const showIgnored = signal(false);
  const scanning = signal(false);
  const busy = signal<string | null>(null);

  clientEffect(() => {
    if (isAdmin()) void refreshDiscovered();
  });

  const active = computed(() => (discovered() ?? []).filter((d) => !d.ignored));
  const ignored = computed(() => (discovered() ?? []).filter((d) => d.ignored));
  const shown = computed(() => (showIgnored() ? [...active(), ...ignored()] : active()));

  const scan = async () => {
    scanning.set(true);
    await attempt(() => discoveryApi.scan(), "Could not start a scan");
    // Answers trickle in over a few seconds; the live event refreshes the list too.
    setTimeout(() => {
      void refreshDiscovered().finally(() => scanning.set(false));
    }, 4000);
  };

  const toggleIgnore = async (d: Discovered) => {
    busy.set(d.id);
    const ok = await attempt(() => (d.ignored ? discoveryApi.unignore(d.id) : discoveryApi.ignore(d.id)), d.ignored ? "Could not un-ignore" : "Could not ignore");
    busy.set(null);
    if (ok) await refreshDiscovered();
  };

  return (
    <>
      {isAdmin() && (active().length > 0 || ignored().length > 0) && (
        <section aria-label="Discovered devices">
          <SectionTitle
            title="Discovered"
            icon={Radar}
            count={active().length}
            actions={
              <div class="flex items-center gap-1">
                {ignored().length > 0 && (
                  <Button size="sm" variant="ghost" onPress={() => showIgnored.update((v) => !v)}>
                    <Icon icon={EyeOff} size={14} />
                    {showIgnored() ? "Hide ignored" : `Ignored (${ignored().length})`}
                  </Button>
                )}
                <Button size="sm" variant="ghost" isPending={scanning()} onPress={scan}>
                  <Icon icon={RefreshCw} size={14} />
                  Scan
                </Button>
              </div>
            }
          />
          <div class="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
            <For each={shown()} by={(d) => d.id}>
              {(d) => (
                <div class={["flex flex-col gap-3 rounded-2xl border border-dashed border-accent/40 bg-surface p-4 shadow-xs", d().ignored && "opacity-60"]}>
                  <div class="flex items-start gap-3">
                    <div class="flex size-10 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-soft-foreground">
                      <Icon icon={d().kind === "plugin" ? Plug : Radar} size={20} />
                    </div>
                    <div class="min-w-0 flex-1">
                      <p class="truncate font-medium" title={d().name}>{d().name}</p>
                      <p class="truncate text-xs text-muted">
                        {d().host ?? d().properties.address ?? "not seen recently"}
                        {d().port ? `:${d().port}` : ""}
                        {d().sources.length ? ` · ${d().sources.map((s) => SOURCE_LABEL[s] ?? s).join(", ")}` : ""}
                      </p>
                    </div>
                  </div>
                  <div class="mt-auto flex items-center gap-1.5">
                    {!d().ignored && (
                      <Button size="sm" variant="primary" isDisabled={!d().host && !d().sources.includes("bluetooth")} onPress={() => props.onConfigure(d())}>
                        <Icon icon={Settings2} size={14} />
                        Configure
                      </Button>
                    )}
                    <Button size="sm" variant="ghost" isPending={busy() === d().id} onPress={() => toggleIgnore(d())}>
                      <Icon icon={d().ignored ? Undo2 : EyeOff} size={14} />
                      {d().ignored ? "Un-ignore" : "Ignore"}
                    </Button>
                    <span class="ml-auto flex min-w-0 justify-end overflow-hidden" title={d().integration}>
                      <Chip size="sm" variant="soft" class="max-w-full" color={d().ignored ? "default" : "accent"}>
                        <span class="truncate">{d().integration}</span>
                      </Chip>
                    </span>
                  </div>
                </div>
              )}
            </For>
          </div>
        </section>
      )}
    </>
  );
}
