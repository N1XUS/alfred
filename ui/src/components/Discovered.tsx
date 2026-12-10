// "Discovered" inbox on the Integrations page: devices the hub's shared watchers (zeroconf, SSDP, passive Tuya)
// found that are not configured yet. Nothing is added without the admin pressing Configure and saving the form.
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { EyeOff, Plug, Radar, RefreshCw, Settings2, Undo2 } from "lucide";
import { attempt, isAdmin } from "../api/store.ts";
import { discovered, discoveryApi, refreshDiscovered, type Discovered, type DiscoverySource } from "../api/discovery.ts";
import { t } from "../lib/i18n.ts";
import { SectionTitle } from "./common.tsx";

/** Discovery source → its name (protocol names stay untranslated). */
const sourceLabel = (s: DiscoverySource): string =>
  s === "tuya" ? t("devices.discovered.source_tuya") : ({ mdns: "Zeroconf", ssdp: "SSDP", mqtt: "MQTT", bluetooth: "Bluetooth" } as Record<string, string>)[s] ?? s;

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
    await attempt(() => discoveryApi.scan(), t("devices.discovered.scan_failed"));
    // Answers trickle in over a few seconds; the live event refreshes the list too.
    setTimeout(() => {
      void refreshDiscovered().finally(() => scanning.set(false));
    }, 4000);
  };

  const toggleIgnore = async (d: Discovered) => {
    busy.set(d.id);
    const ok = await attempt(() => (d.ignored ? discoveryApi.unignore(d.id) : discoveryApi.ignore(d.id)), d.ignored ? t("devices.discovered.unignore_failed") : t("devices.discovered.ignore_failed"));
    busy.set(null);
    if (ok) await refreshDiscovered();
  };

  return (
    <>
      {isAdmin() && (active().length > 0 || ignored().length > 0) && (
        <section aria-label={t("devices.discovered.aria")}>
          <SectionTitle
            title={t("devices.discovered.title")}
            icon={Radar}
            count={active().length}
            actions={
              <div class="flex items-center gap-1">
                {ignored().length > 0 && (
                  <Button size="sm" variant="ghost" onPress={() => showIgnored.update((v) => !v)}>
                    <Icon icon={EyeOff} size={14} />
                    {showIgnored() ? t("devices.discovered.hide_ignored") : t("devices.discovered.ignored_count", { n: ignored().length })}
                  </Button>
                )}
                <Button size="sm" variant="ghost" isPending={scanning()} onPress={scan}>
                  <Icon icon={RefreshCw} size={14} />
                  {t("devices.discovered.scan")}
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
                        {d().host ?? d().properties.address ?? t("devices.discovered.not_seen")}
                        {d().port ? `:${d().port}` : ""}
                        {d().sources.length ? ` · ${d().sources.map(sourceLabel).join(", ")}` : ""}
                      </p>
                    </div>
                  </div>
                  <div class="mt-auto flex items-center gap-1.5">
                    {!d().ignored && (
                      <Button size="sm" variant="primary" isDisabled={!d().host && !d().sources.includes("bluetooth")} onPress={() => props.onConfigure(d())}>
                        <Icon icon={Settings2} size={14} />
                        {t("devices.discovered.configure")}
                      </Button>
                    )}
                    <Button size="sm" variant="ghost" isPending={busy() === d().id} onPress={() => toggleIgnore(d())}>
                      <Icon icon={d().ignored ? Undo2 : EyeOff} size={14} />
                      {d().ignored ? t("devices.discovered.unignore") : t("common.action.ignore")}
                    </Button>
                    <span class="ms-auto flex min-w-0 justify-end overflow-hidden" title={d().integration}>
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
