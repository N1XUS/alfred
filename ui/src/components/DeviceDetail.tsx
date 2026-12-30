// Device page (in the entity dialog): what the device is, its live readings with
// 24 h history, every entity, the automations/scripts/scenes that use it and its
// recent activity. Data: GET /api/devices/{id}/related. Admins: Download diagnostics
// (GET /api/diagnostics/device/{id}).
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { ChevronRight, Cpu, Download, Film, Play, Replace, SlidersHorizontal, Workflow } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { downloadDeviceDiagnostics } from "../api/flows.ts";
import { attempt, entityName, isAdmin, registryById } from "../api/store.ts";
import type { DeviceRelated } from "../api/types.ts";
import { entity } from "../api/ws.ts";
import { cap, formatState, isActive, isNumeric, relativeTime } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { entityIcon } from "../lib/icons.ts";
import { canReplace } from "../lib/replace.ts";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { detailOpen, openEntity, openReplace } from "./entityDialog.ts";
import { HistoryChart } from "./HistoryChart.tsx";
import { SetupFlow } from "./SetupFlow.tsx";

export function DeviceDetailBody(props: { deviceId: string }) {
  const data = signal<DeviceRelated | null>(null);
  const error = signal("");
  const downloading = signal(false);
  /** Bumped to load the device again (after its settings changed). */
  const loads = signal(0);
  const diagnostics = () =>
    void attempt(() => downloadDeviceDiagnostics(props.deviceId), t("devices.integration.diagnostics_failed"), t("devices.device.diagnostics_downloaded"), downloading);
  clientEffect(() => {
    const id = props.deviceId;
    loads();
    let live = true;
    api
      .deviceRelated(id)
      .then((d) => live && data.set(d))
      .catch((e) => live && error.set(errorMessage(e)));
    return () => {
      live = false;
    };
  });

  // An ESPHome board: the entry whose switches (movement, voice, Bluetooth…) and room can be changed here.
  const board = signal<string | null>(null);
  const editing = signal(false);
  clientEffect(() => {
    const d = data()?.device;
    board.set(null);
    if (!d || d.platform !== "esphome" || !isAdmin()) return;
    let live = true;
    api
      .integrations()
      .then((list) => {
        const entry = list.find((i) => i.domain === "esphome")?.entries.find((e) => !!e.options.mac && d.identifiers.includes(e.options.mac));
        if (live) board.set(entry?.entry_id ?? null);
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  });

  const subtitle = computed(() => {
    const d = data();
    if (!d) return "";
    return [[d.device.manufacturer, d.device.model].filter(Boolean).join(" "), d.area?.name].filter(Boolean).join(" · ");
  });
  // Numeric measurements get a chart; at most four so the sheet stays a glance.
  const readings = computed(() => (data()?.entities ?? []).filter((e) => isNumeric(e.state) && (e.state_class === "measurement" || !!e.unit)).slice(0, 4));
  const usedBy = computed(() => {
    const d = data();
    if (!d) return [];
    return [
      ...d.automations.map((a) => ({ key: `a:${a.id}`, icon: Workflow, label: a.alias || a.id, hint: a.enabled ? (a.last_triggered ? t("devices.device.ran", { when: relativeTime(a.last_triggered) }) : t("devices.device.never_ran")) : t("devices.device.off"), href: `#/automations/edit/${encodeURIComponent(a.id)}` })),
      ...d.scripts.map((s) => ({ key: `s:${s.id}`, icon: Play, label: s.alias || s.id, hint: t("devices.device.script"), href: "#/scripts" })),
      ...d.scenes.map((s) => ({ key: `c:${s.id}`, icon: Film, label: s.name, hint: t("devices.device.scene"), href: "#/scripts/scenes" })),
    ];
  });

  return (
    <>
      <Modal.Header>
        <div class="flex items-center gap-3">
          <div class="flex size-11 shrink-0 items-center justify-center rounded-xl bg-default text-muted">
            <Icon icon={Cpu} size={22} />
          </div>
          <div class="min-w-0">
            <Modal.Heading class="truncate">{data()?.device.name ?? t("devices.device.title")}</Modal.Heading>
            <p class="truncate text-xs text-muted">{subtitle() || " "}</p>
          </div>
        </div>
      </Modal.Header>
      {() => {
        const entryId = board();
        return entryId && editing() ? untrack(() => <SetupFlow handler="esphome" entryId={entryId} source="options" onDone={(entry) => { editing.set(false); if (entry) loads.update((n) => n + 1); }} />) : null;
      }}
      <Modal.Body class={editing() ? "hidden" : "pb-2"}>
        {() =>
          error() ? (
            <p class="text-sm text-danger">{error()}</p>
          ) : !data() ? (
            <div class="flex flex-col gap-3">
              <Skeleton class="h-24 rounded-2xl" />
              <Skeleton class="h-40 rounded-2xl" />
            </div>
          ) : (
            <div class="flex flex-col gap-6">
              <Facts data={data()!} />

              {readings().length > 0 && (
                <Section title={t("devices.device.last_24h")}>
                  <div class="grid gap-3 sm:grid-cols-2">
                    {readings().map((r) => (
                      <button
                        type="button"
                        class="rounded-2xl border border-separator p-3 text-start transition-colors hover:bg-default/60"
                        onClick={() => openEntity(r.entity_id)}
                      >
                        <div class="flex items-baseline justify-between gap-2">
                          <span class="truncate text-xs text-muted">{entityName(r.entity_id)}</span>
                          <span class="font-display text-lg font-semibold tabular-nums text-foreground">{formatState(entity(r.entity_id)())}</span>
                        </div>
                        <HistoryChart entityId={r.entity_id} hours={24} height={72} unit={r.unit ?? undefined} compact />
                      </button>
                    ))}
                  </div>
                </Section>
              )}

              <Section title={t("devices.device.entities", { n: data()!.entities.length })}>
                <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator">
                  <For each={data()!.entities} by={(e) => e.entity_id}>
                    {(e) => <EntityRow entityId={e().entity_id} />}
                  </For>
                </ul>
              </Section>

              <Section title={t("devices.device.used_by")}>
                {usedBy().length === 0 ? (
                  <p class="text-sm text-muted">{t("devices.device.used_by_none")}</p>
                ) : (
                  <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator">
                    {usedBy().map((u) => (
                      <li>
                        <a href={u.href} class="flex items-center gap-3 px-3 py-2.5 hover:bg-default/60" onClick={() => detailOpen.set(false)}>
                          <Icon icon={u.icon} size={16} class="shrink-0 text-muted" />
                          <span class="min-w-0 flex-1 truncate text-sm text-foreground">{u.label}</span>
                          <span class="shrink-0 text-xs text-muted">{u.hint}</span>
                          <Icon icon={ChevronRight} size={14} class="shrink-0 text-muted rtl:-scale-x-100" />
                        </a>
                      </li>
                    ))}
                  </ul>
                )}
              </Section>

              <Section title={t("devices.device.recent")}>
                {data()!.logbook.length === 0 ? (
                  <p class="text-sm text-muted">{t("devices.device.recent_none")}</p>
                ) : (
                  <ol class="flex flex-col gap-2">
                    {data()!
                      .logbook.slice(0, 12)
                      .map((l) => (
                        <li class="flex items-baseline gap-3 text-sm">
                          <span class="w-20 shrink-0 text-xs tabular-nums text-muted">{relativeTime(l.when)}</span>
                          <span class="min-w-0 text-foreground">
                            <span class="font-medium">{l.name}</span> <span class="text-muted">{l.message}</span>
                          </span>
                        </li>
                      ))}
                  </ol>
                )}
              </Section>
            </div>
          )
        }
      </Modal.Body>
      <Modal.Footer class={editing() ? "hidden" : "flex-wrap"}>
        {board() && (
          <Button variant="ghost" onPress={() => editing.set(true)}>
            <Icon icon={SlidersHorizontal} size={16} />
            {t("devices.device.features")}
          </Button>
        )}
        {isAdmin() && (
          <Button variant="ghost" isPending={downloading()} onPress={diagnostics}>
            <Icon icon={Download} size={16} />
            {t("devices.integration.diagnostics")}
          </Button>
        )}
        {isAdmin() && data() && canReplace(data()!.device) && (
          <Button variant="ghost" onPress={() => openReplace(props.deviceId)}>
            <Icon icon={Replace} size={16} />
            {t("devices.replace.button")}
          </Button>
        )}
        <Button slot="close" variant="secondary" class="ms-auto">
          {t("common.action.close")}
        </Button>
      </Modal.Footer>
    </>
  );
}

function Section(props: { title: string; children?: Content }) {
  return (
    <section class="flex flex-col gap-2">
      <h3 class="text-xs font-medium uppercase tracking-wide text-muted">{props.title}</h3>
      {props.children}
    </section>
  );
}

/** The device's firmware update entity offering a new version, if any. */
function FirmwareNotice(props: { entityId: string }) {
  const st = entity(props.entityId);
  return (
    <>
      {st()?.state === "on" && (
        <button type="button" class="rounded-xl bg-accent-soft px-3 py-1.5 text-start hover:opacity-90" onClick={() => openEntity(props.entityId)}>
          <p class="text-[0.6875rem] uppercase tracking-wide text-accent">{t("devices.device.firmware")}</p>
          <p class="text-sm font-medium text-foreground" dir="auto">
            {t("devices.device.firmware_update", { installed: String(st()?.attributes.installed_version ?? "–"), latest: String(st()?.attributes.latest_version ?? "–") })}
          </p>
        </button>
      )}
    </>
  );
}

function Facts(props: { data: DeviceRelated }) {
  const d = props.data.device;
  const fwUpdate = props.data.entities.find((e) => e.entity_id.startsWith("update.") && e.device_class === "firmware");
  const rows = [
    [t("devices.device.integration"), d.platform ? cap(d.platform.replace(/_/g, " ")) : null],
    [t("devices.device.firmware"), d.sw_version],
    [t("devices.device.room"), props.data.area?.name],
  ].filter((r): r is [string, string] => !!r[1]);
  return (
    <div class="flex flex-wrap gap-2">
      {rows.map(([k, v]) => (
        <div class="rounded-xl bg-default px-3 py-1.5">
          <p class="text-[0.6875rem] uppercase tracking-wide text-muted">{k}</p>
          <p class="text-sm font-medium text-foreground">{v}</p>
        </div>
      ))}
      {fwUpdate && <FirmwareNotice entityId={fwUpdate.entity_id} />}
    </div>
  );
}

function EntityRow(props: { entityId: string }) {
  const st = entity(props.entityId);
  const icon = computed(() => entityIcon(props.entityId, st(), registryById().get(props.entityId)?.icon));
  return (
    <li>
      <button type="button" class="flex w-full items-center gap-3 px-3 py-2.5 text-start hover:bg-default/60" onClick={() => openEntity(props.entityId)}>
        <Icon icon={icon()} size={16} class={["shrink-0", isActive(st()) ? "text-accent" : "text-muted"]} />
        <span class="min-w-0 flex-1 truncate text-sm text-foreground">{entityName(props.entityId, st())}</span>
        <span class="shrink-0 text-sm tabular-nums text-muted">{formatState(st())}</span>
        <Icon icon={ChevronRight} size={14} class="shrink-0 text-muted rtl:-scale-x-100" />
      </button>
    </li>
  );
}
