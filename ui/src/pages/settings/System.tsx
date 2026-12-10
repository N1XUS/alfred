// Settings › System: hub info, logs, safe mode, repairs, updates, HTTPS, backups and restart.
import { Icon } from "@rivetjs/kit/icon";
import { Tip } from "../../components/Tip.tsx";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { CodeBlock } from "@rivetjs/ui/code-block";
import { DescriptionList } from "@rivetjs/ui/description-list";
import { Download, Power, RefreshCw } from "lucide";
import { api, downloadBackup } from "../../api/client.ts";
import { attempt, isAdmin, isOwner } from "../../api/store.ts";
import { ResetPanel } from "../../components/ResetPanel.tsx";
import type { SafeMode } from "../../api/types.ts";
import { Loading, Panel, Loaded, useLoad } from "../../components/common.tsx";
import { confirm } from "../../components/confirm.tsx";
import { HttpsPanel } from "../../components/HttpsPanel.tsx";
import { UpdatePanel } from "../../components/UpdatePanel.tsx";
import { BackupsPanel } from "../../components/BackupsPanel.tsx";
import { RepairsPanel } from "../../components/RepairsPanel.tsx";
import { bytes, duration, timeOnly } from "../../lib/format.ts";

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
        <Alert.Title>Alfred is in safe mode</Alert.Title>
        <Alert.Description>
          <p>{m.reason}</p>
          <p class="mt-1">
            Devices, automations and plugins are off. Backups, updates and
            remote access still work.
          </p>
          {m.crash && (
            <details class="mt-2">
              <summary class="cursor-pointer">Crash note</summary>
              <pre class="mt-2 max-h-64 overflow-auto whitespace-pre-wrap text-xs">
                {m.crash}
              </pre>
            </details>
          )}
          {m.forced ? (
            <p class="mt-1">
              To leave it, remove ALFRED_SAFE_MODE from the service settings and
              restart.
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
                  Start normally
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
  const downloading = signal(false);
  const restarting = signal(false);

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

  const backup = async () => {
    await attempt(() => downloadBackup(), "Backup failed", "Backup downloaded", downloading);
  };

  const restart = async () => {
    const yes = await confirm({
      title: "Restart the hub?",
      body: "Automations pause and the app reconnects in a few seconds.",
      confirmLabel: "Restart",
    });
    if (!yes) return;
    restarting.set(true);
    const ok = await attempt(
      () => api.restart(),
      "Could not restart",
      "Restarting…",
    );
    if (!ok) restarting.set(false);
    else setTimeout(() => restarting.set(false), 8000);
  };

  // Leaving safe mode is a clean restart: a clean stop resets the failed-start count.
  const startNormally = async () => {
    restarting.set(true);
    const ok = await attempt(
      () => api.restart(),
      "Could not restart",
      "Starting normally…",
    );
    if (!ok) restarting.set(false);
    else setTimeout(() => restarting.set(false), 8000);
  };

  const rows = computed(() => {
    const i = info();
    if (!i) return [];
    return [
      ["Version", i.version],
      ["Uptime", duration(i.uptime_s)],
      ["Memory", i.memory_rss_kb ? bytes(i.memory_rss_kb * 1024) : "–"],
      ["Platform", `${i.os} · ${i.arch} · ${i.cpu_count} CPU`],
      ["Entities", String(i.entities)],
      ["Automations", String(i.automations)],
      ["Plugins", String(i.plugins)],
      ["Database", bytes(i.db_size_bytes)],
      ...(i.disk_writes
        ? [
            [
              "Disk syncs",
              i.disk_writes.since_s < 600
                ? `${i.disk_writes.synced} since start`
                : `${i.disk_writes.synced_per_hour} per hour`,
            ],
          ]
        : []),
      ...(i.keepalive
        ? [["Watchdog", i.keepalive.watchdog ? "On" : "Off (needs systemd)"]]
        : []),
    ];
  });

  return (
    <div class="grid gap-5 lg:grid-cols-[1fr_1.4fr] [&>*]:min-w-0">
      <div class="flex flex-col gap-5">
        {() => {
          const sm = info()?.keepalive?.safe_mode;
          return sm ? (
            <SafeModePanel
              mode={sm}
              restarting={restarting()}
              onStart={startNormally}
            />
          ) : null;
        }}
        {isAdmin() && <RepairsPanel />}
        <Panel>
          <div class="mb-3 flex items-center justify-between">
            <h2 class="font-semibold">System</h2>
            <Tip label="Refresh">
              <Button
                isIconOnly
                size="sm"
                variant="ghost"
                aria-label="Refresh"
                onPress={load}
              >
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
                    <DescriptionList.Details class="tabular-nums">
                      {v}
                    </DescriptionList.Details>
                  </DescriptionList.Item>
                ))}
              </DescriptionList>
            )}
          </Loaded>
        </Panel>
        <Panel>
          <h2 class="mb-1 font-semibold">Maintenance</h2>
          <p class="mb-3 text-sm text-muted">
            Download a fresh backup archive, or restart the hub process.
          </p>
          <div class="flex flex-wrap gap-2">
            <Button
              variant="secondary"
              isPending={downloading()}
              onPress={backup}
            >
              <Icon icon={Download} size={16} />
              Download backup
            </Button>
            {isAdmin() && (
              <Button
                variant="danger-soft"
                isPending={restarting()}
                onPress={restart}
              >
                <Icon icon={Power} size={16} />
                Restart hub
              </Button>
            )}
          </div>
        </Panel>
        {isAdmin() && <BackupsPanel />}
        <HttpsPanel />
        {isAdmin() && <UpdatePanel />}
        {isOwner() && <ResetPanel />}
      </div>
      <Panel>
        <div class="mb-3 flex items-center justify-between">
          <h2 class="font-semibold">Logs</h2>
          <Button size="sm" variant="ghost" onPress={loadLogs}>
            <Icon icon={RefreshCw} size={14} />
            Refresh
          </Button>
        </div>
        {() =>
          logs() === null ? (
            <Loading />
          ) : !logs()!.length ? (
            <p class="py-6 text-center text-sm text-muted">No log lines.</p>
          ) : (
            <CodeBlock>
              <CodeBlock.Code
                language="log"
                code={logs()!
                  .map((l) =>
                    [
                      l.time ? timeOnly(l.time) : "",
                      l.level ? l.level.toUpperCase().padEnd(5) : "",
                      l.message,
                    ]
                      .filter(Boolean)
                      .join("  "),
                  )
                  .join("\n")}
              />
            </CodeBlock>
          )
        }
      </Panel>
    </div>
  );
}
