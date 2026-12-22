// i18n: strict
// Settings › System, in tabs: Overview (safe mode, repairs, hub info, diagnostics / restart, logs), Backups, Updates &
// devices (hub update, device firmware, HTTPS) and Advanced (owner: dashboard resources, terminal, factory reset).
import { Icon } from "@rivetjs/kit/icon";
import { Tip } from "../../components/Tip.tsx";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { CodeBlock } from "@rivetjs/ui/code-block";
import { DescriptionList } from "@rivetjs/ui/description-list";
import { Tabs } from "@rivetjs/ui/tabs";
import { Copy, FileJson, Power, RefreshCw } from "lucide";
import { api } from "../../api/client.ts";
import { downloadHubDiagnostics } from "../../api/flows.ts";
import { attempt, isAdmin, isOwner } from "../../api/store.ts";
import { ResetPanel } from "../../components/ResetPanel.tsx";
import type { SafeMode } from "../../api/types.ts";
import { Loading, Panel, Loaded, useLoad } from "../../components/common.tsx";
import { confirm } from "../../components/confirm.tsx";
import { HttpsPanel } from "../../components/HttpsPanel.tsx";
import { TerminalPanel } from "../../components/TerminalPanel.tsx";
import { UpdatePanel } from "../../components/UpdatePanel.tsx";
import { FirmwarePanel } from "../../components/FirmwarePanel.tsx";
import { BackupsPanel } from "../../components/BackupsPanel.tsx";
import { DashboardResourcesPanel } from "../../components/DashboardResourcesPanel.tsx";
import { RepairsPanel } from "../../components/RepairsPanel.tsx";
import { bytes, count, duration, timeOnly } from "../../lib/format.ts";
import { copy } from "../../lib/clipboard.ts";
import { hubText, t } from "../../lib/i18n.ts";
import { route } from "../../router.ts";
import { tabFor, tabHash, type SystemTab } from "./systemTabs.ts";
import { Snippet } from "../../components/Snippet.tsx";

interface LogLine {
  time?: string;
  level?: string;
  message: string;
}

function normalizeLogs(raw: unknown): LogLine[] {
  const arr = Array.isArray(raw)
    ? raw
    : raw &&
        typeof raw === "object" &&
        Array.isArray((raw as { lines?: unknown[] }).lines)
      ? (raw as { lines: unknown[] }).lines
      : [];
  return arr.map((l) =>
    typeof l === "string"
      ? { message: l }
      : {
          time: (l as LogLine).time,
          level: (l as LogLine).level,
          message: String((l as LogLine).message ?? JSON.stringify(l)),
        },
  );
}

function SafeModePanel(props: {
  mode: SafeMode;
  restarting: boolean;
  onStart: () => void;
}) {
  const m = props.mode;
  return (
    <Alert status="danger">
      <Alert.Content>
        <Alert.Title>{t("admin.system.safe_mode.title")}</Alert.Title>
        <Alert.Description>
          <p>{hubText(m, "reason")}</p>
          <p class="mt-1">{t("admin.system.safe_mode.body")}</p>
          {m.crash && (
            <details class="mt-2">
              <summary class="cursor-pointer">{t("admin.system.safe_mode.crash_note")}</summary>
              <Snippet class="mt-2" code={m.crash} label={t("admin.system.safe_mode.crash_note")} maxHeight="16rem" wrap copy />
            </details>
          )}
          {m.forced ? (
            <p class="mt-1">
              {t("admin.system.safe_mode.forced", {
                name: "ALFRED_SAFE_MODE", // i18n-ignore
              })}
            </p>
          ) : (
            isAdmin() && (
              <div class="mt-3">
                <Button
                  size="sm"
                  variant="secondary"
                  isPending={props.restarting}
                  onPress={props.onStart}
                >
                  <Icon icon={Power} size={14} />
                  {t("admin.system.safe_mode.start")}
                </Button>
              </div>
            )
          )}
        </Alert.Description>
      </Alert.Content>
    </Alert>
  );
}

export function SystemSection() {
  const loader = useLoad(() => api.system());
  const { data: info, reload: load } = loader;
  const logs = signal<LogLine[] | null>(null);
  const restarting = signal(false);

  // The open tab: from `#/settings/system/<tab or panel>` (repair fixes, links, a reload), kept in the URL.
  const tab = signal<string | number | null>(untrack(() => tabFor(route().segments[2], isOwner()) ?? "overview"));
  clientEffect(() => {
    const [a, b, c] = route().segments;
    if (a !== "settings" || b !== "system") return;
    const want = tabFor(c, untrack(isOwner));
    if (want) untrack(() => tab.set(want));
  });
  clientEffect(() => {
    const k = tab() as SystemTab;
    const target = tabHash(k);
    if (location.hash.startsWith("#/settings/system") && location.hash !== target)
      history.replaceState(null, "", location.pathname + location.search + target);
  });

  const loadLogs = async () => {
    logs.set(null);
    try {
      logs.set(normalizeLogs(await api.systemLogs(200)));
    } catch {
      logs.set([]);
    }
  };
  clientEffect(() => {
    void loadLogs();
  });
  const logText = () =>
    (logs() ?? [])
      .map((l) =>
        [l.time ? timeOnly(l.time) : "", l.level ? l.level.toUpperCase().padEnd(5) : "", l.message]
          .filter(Boolean)
          .join("  "),
      )
      .join("\n");

  const diagnosing = signal(false);
  const diagnostics = () =>
    void attempt(() => downloadHubDiagnostics(), t("admin.system.diagnostics_failed"), t("admin.system.diagnostics_downloaded"), diagnosing);

  const restart = async () => {
    const yes = await confirm({
      title: t("admin.system.restart_q"),
      body: t("admin.system.restart_body"),
      confirmLabel: t("admin.system.restart"),
    });
    if (!yes) return;
    restarting.set(true);
    const ok = await attempt(
      () => api.restart(),
      t("admin.system.restart_failed"),
      t("admin.system.restarting"),
    );
    if (!ok) restarting.set(false);
    else setTimeout(() => restarting.set(false), 8000);
  };

  // Leaving safe mode is a clean restart: a clean stop resets the failed-start count.
  const startNormally = async () => {
    restarting.set(true);
    const ok = await attempt(
      () => api.restart(),
      t("admin.system.restart_failed"),
      t("admin.system.starting_normally"),
    );
    if (!ok) restarting.set(false);
    else setTimeout(() => restarting.set(false), 8000);
  };

  const rows = computed(() => {
    const i = info();
    if (!i) return [];
    return [
      [t("admin.system.info.version"), i.version],
      [t("admin.system.info.uptime"), duration(i.uptime_s)],
      [
        t("admin.system.info.memory"),
        i.memory_rss_kb ? bytes(i.memory_rss_kb * 1024) : "–",
      ],
      [
        t("admin.system.info.platform"),
        t("admin.system.info.platform_value", {
          os: i.os,
          arch: i.arch,
          n: i.cpu_count,
        }),
      ],
      [t("admin.system.info.entities"), count(i.entities)],
      [t("admin.system.info.automations"), count(i.automations)],
      [t("admin.system.info.plugins"), count(i.plugins)],
      [t("admin.system.info.database"), bytes(i.db_size_bytes)],
      ...(i.disk_writes
        ? [
            [
              t("admin.system.info.disk_syncs"),
              i.disk_writes.since_s < 600
                ? t("admin.system.info.syncs_since_start", {
                    n: i.disk_writes.synced,
                  })
                : t("admin.system.info.syncs_per_hour", {
                    n: i.disk_writes.synced_per_hour,
                  }),
            ],
          ]
        : []),
      ...(i.keepalive
        ? [
            [
              t("admin.system.info.watchdog"),
              i.keepalive.watchdog
                ? t("common.state.on")
                : t("admin.system.info.watchdog_off"),
            ],
          ]
        : []),
    ];
  });

  // One column: every panel gets the section's full width (capped for reading), so forms inside have room.
  const COLUMN = "flex flex-col gap-5 pt-5 [&>*]:min-w-0";

  return (
    <Tabs class="w-full max-w-3xl" selectedKey={tab}>
      <Tabs.List aria-label={t("settings.section.system")}>
        <Tabs.Tab id="overview" class="whitespace-nowrap">{t("admin.system.tab.overview")}</Tabs.Tab>
        <Tabs.Tab id="backups" class="whitespace-nowrap">{t("admin.system.tab.backups")}</Tabs.Tab>
        <Tabs.Tab id="updates" class="whitespace-nowrap">{t("admin.system.tab.updates")}</Tabs.Tab>
        {isOwner() && <Tabs.Tab id="advanced" class="whitespace-nowrap">{t("admin.system.tab.advanced")}</Tabs.Tab>}
      </Tabs.List>

      <Tabs.Panel id="overview" class={COLUMN}>
        {() => (
          <>
            {() => {
              const sm = info()?.keepalive?.safe_mode;
              return sm ? (
                <SafeModePanel mode={sm} restarting={restarting()} onStart={startNormally} />
              ) : null;
            }}
            {isAdmin() && <div id="settings-repairs" class="scroll-mt-4"><RepairsPanel /></div>}
            <Panel>
              <div class="mb-3 flex items-center justify-between gap-2">
                <h2 class="font-semibold">{t("admin.system.info.title")}</h2>
                <Tip label={t("admin.system.refresh")}>
                  <Button isIconOnly size="sm" variant="ghost" aria-label={t("admin.system.refresh")} onPress={load}>
                    <Icon icon={RefreshCw} size={14} />
                  </Button>
                </Tip>
              </div>
              <Loaded of={loader}>
                {() => (
                  <DescriptionList class="text-sm">
                    {rows().map(([k, v]) => (
                      <DescriptionList.Item>
                        <DescriptionList.Term>{k}</DescriptionList.Term>
                        <DescriptionList.Details class="tabular-nums">{v}</DescriptionList.Details>
                      </DescriptionList.Item>
                    ))}
                  </DescriptionList>
                )}
              </Loaded>
            </Panel>
            {isAdmin() && (
              <Panel>
                <h2 class="mb-1 font-semibold">{t("admin.system.maintenance.title")}</h2>
                <p class="mb-3 text-sm text-muted">{t("admin.system.maintenance.intro")}</p>
                <div class="flex flex-wrap gap-2">
                  <Button variant="secondary" isPending={diagnosing()} onPress={diagnostics}>
                    <Icon icon={FileJson} size={16} />
                    {t("admin.system.maintenance.diagnostics")}
                  </Button>
                  <Button variant="danger-soft" isPending={restarting()} onPress={restart}>
                    <Icon icon={Power} size={16} />
                    {t("admin.system.maintenance.restart")}
                  </Button>
                </div>
                <p class="mt-3 text-xs text-muted">{t("admin.system.maintenance.diagnostics_hint")}</p>
              </Panel>
            )}
            <div id="settings-logs" class="scroll-mt-4">
              <Panel>
                <div class="mb-3 flex items-center justify-between gap-2">
                  <h2 class="font-semibold">{t("admin.system.logs.title")}</h2>
                  <div class="flex items-center gap-1">
                    <Tip label={t("admin.system.logs.copy")}>
                      <Button
                        isIconOnly
                        size="sm"
                        variant="ghost"
                        aria-label={t("admin.system.logs.copy")}
                        isDisabled={!logs()?.length}
                        onPress={() => void copy(logText())}
                      >
                        <Icon icon={Copy} size={14} />
                      </Button>
                    </Tip>
                    <Tip label={t("admin.system.refresh")}>
                      <Button isIconOnly size="sm" variant="ghost" aria-label={t("admin.system.refresh")} onPress={loadLogs}>
                        <Icon icon={RefreshCw} size={14} />
                      </Button>
                    </Tip>
                  </div>
                </div>
                {() =>
                  logs() === null ? (
                    <Loading />
                  ) : !logs()!.length ? (
                    <p class="py-6 text-center text-sm text-muted">{t("admin.system.logs.empty")}</p>
                  ) : (
                    <CodeBlock dir="ltr" style={{ "--code-block-max-height": "24rem" }}>
                      <CodeBlock.Code language="log" code={logText()} />
                    </CodeBlock>
                  )
                }
              </Panel>
            </div>
          </>
        )}
      </Tabs.Panel>

      <Tabs.Panel id="backups" class={COLUMN}>
        {() => <div id="settings-backups" class="scroll-mt-4"><BackupsPanel /></div>}
      </Tabs.Panel>

      <Tabs.Panel id="updates" class={COLUMN}>
        {() => (
          <>
            {isAdmin() && <div id="settings-update" class="scroll-mt-4"><UpdatePanel /></div>}
            <div id="settings-firmware" class="scroll-mt-4"><FirmwarePanel /></div>
            <div id="settings-https" class="scroll-mt-4"><HttpsPanel /></div>
          </>
        )}
      </Tabs.Panel>

      {isOwner() && (
        <Tabs.Panel id="advanced" class={COLUMN}>
          {() => (
            <>
              <div id="settings-resources" class="scroll-mt-4"><DashboardResourcesPanel /></div>
              <div id="settings-terminal" class="scroll-mt-4"><TerminalPanel /></div>
              <div id="settings-reset" class="scroll-mt-4"><ResetPanel /></div>
            </>
          )}
        </Tabs.Panel>
      )}
    </Tabs>
  );
}
