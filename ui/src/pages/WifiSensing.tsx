// Wi-Fi sensing (Advanced): CSI presence nodes, their room, live motion vs. threshold, and one action —
// guided calibration ("leave the room for 60 s"). Everything else (rooms, tuning, placement) goes through chat.
// Polls `wifi_sensing.list_nodes` every 3 s while the tab is visible.
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, Match, Show, Switch } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Activity, Wifi } from "lucide";
import { errorMessage } from "../api/client.ts";
import { toast } from "@rivetjs/ui/toast";
import { calibrateNode, listNodes, type CsiNode, type NodesResponse } from "../api/wifisensing.ts";
import { Empty, LoadError, Loading, PageHeader, SectionTitle } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { now, relativeTime } from "../lib/format.ts";

const POLL_MS = 3000;

const STATUS: Record<string, { label: string; color: "success" | "default" | "danger" | "warning" | "accent" }> = {
  quiet: { label: "Quiet", color: "default" },
  motion: { label: "Motion", color: "success" },
  offline: { label: "Offline", color: "danger" },
  calibrating: { label: "Calibrating", color: "accent" },
  disabled: { label: "Disabled", color: "warning" },
};

export function WifiSensing(_props: Record<string, never> = {}) {
  const data = signal<NodesResponse | null>(null);
  const error = signal<string | null>(null);
  const refresh = async () => {
    try {
      data.set(await listNodes());
      error.set(null);
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    const tick = () => {
      if (!document.hidden) void refresh();
    };
    tick();
    const id = setInterval(tick, POLL_MS);
    return () => clearInterval(id);
  });
  const load = () => (data() ? "ok" : error() ? "error" : "loading");

  return (
    <div>
      <PageHeader title="Wi-Fi sensing" subtitle="ESP32 nodes that sense movement in a room from Wi-Fi signals. Ask Alfred to set rooms, tune or place devices." />
      <Switch>
        <Match when={load() === "error"}>
          <LoadError message={error() ?? ""} onRetry={() => void refresh()} />
        </Match>
        <Match when={load() === "loading"}>
          <Loading label="Loading nodes…" />
        </Match>
      </Switch>
      <Show when={load() === "ok"}>
        <div class="flex flex-col gap-6">
          <section aria-label="Nodes">
            <SectionTitle title="Nodes" icon={Wifi} count={data()?.nodes.length ?? 0} />
            {() =>
              (data()?.nodes.length ?? 0) === 0
                ? untrack(() => <Empty icon={Wifi} title="No nodes yet" description="Flash an ESP32 with the ESPHome template (docs/wifi-sensing.md) and add it like any ESPHome device." />)
                : null
            }
            <div class="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
              <For each={data()?.nodes ?? []} by={(n) => n.id}>
                {(n) => <NodeCard node={n} onChanged={() => void refresh()} />}
              </For>
            </div>
          </section>
        </div>
      </Show>
    </div>
  );
}

function NodeCard(props: { node: () => CsiNode; onChanged: () => void }) {
  const n = () => props.node();
  const busy = signal(false);
  const st = () => STATUS[n().status] ?? { label: n().status, color: "default" as const };
  const calibrate = async () => {
    const room = n().area_name ?? "the room";
    const ok = await confirm({
      title: `Calibrate ${n().name}?`,
      body: `Everyone leaves ${room} now and it stays empty and still (pets out, fans off) for 60 seconds. Alfred learns what "empty" looks like.`,
      confirmLabel: "Start, room is empty",
      danger: false,
    });
    if (!ok) return;
    busy.set(true);
    try {
      const r = await calibrateNode(n().id, 60);
      toast.success("Calibrating", { description: r.message, timeout: 8000 });
      props.onChanged();
    } catch (err) {
      toast.danger("Calibration failed", { description: errorMessage(err), timeout: 7000 });
    } finally {
      busy.set(false);
    }
  };
  return (
    <div class="flex flex-col gap-3 rounded-2xl border border-separator bg-surface p-4 shadow-xs">
      <div class="flex items-start gap-3">
        <div class="flex size-10 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-soft-foreground">
          <Icon icon={n().status === "motion" ? Activity : Wifi} size={20} />
        </div>
        <div class="min-w-0 flex-1">
          <p class="truncate font-medium text-foreground" title={n().name}>
            {n().name}
          </p>
          <p class="truncate text-xs text-muted">
            {n().area_name ?? "No room yet"}
            {" · "}
            {n().source === "mqtt" ? "MQTT" : "ESPHome"}
          </p>
        </div>
        <Chip size="sm" variant="soft" color={st().color}>
          {st().label}
        </Chip>
      </div>
      <div class="relative h-1.5 overflow-hidden rounded-full bg-surface-secondary" title="Motion vs. threshold (middle mark)">
        <div class={["h-full rounded-full transition-[width] duration-500", (n().normalized ?? 0) >= 50 ? "bg-success" : "bg-accent/50"]} style={{ width: `${n().normalized ?? 0}%` }} />
        <div class="absolute inset-y-0 left-1/2 w-px bg-foreground/30" />
      </div>
      <dl class="grid grid-cols-2 gap-x-4 gap-y-2 text-sm">
        <div>
          <dt class="text-xs text-muted">Motion</dt>
          <dd class="tabular-nums text-foreground">{n().normalized == null ? "–" : `${n().normalized} / 50`}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">Calibrated</dt>
          <dd class="text-foreground" title={n().last_calibration?.message ?? ""}>
            {n().calibrated ? (now(), relativeTime(n().calibrated_at)) : "Automatic"}
          </dd>
        </div>
      </dl>
      {n().last_calibration && !n().last_calibration!.ok && <p class="text-xs text-danger">{n().last_calibration!.message}</p>}
      <div class="flex justify-end">
        <Button size="sm" variant="secondary" isPending={busy()} isDisabled={n().status === "calibrating" || n().status === "offline"} onPress={() => void calibrate()}>
          Calibrate
        </Button>
      </div>
    </div>
  );
}
