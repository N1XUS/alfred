// Wi-Fi sensing (Advanced): CSI presence nodes, their room, live motion vs. threshold, and one action —
// guided calibration ("leave the room for 60 s"). Everything else (rooms, tuning, placement) goes through chat.
// Polls `wifi_sensing.list_nodes` every 3 s while the tab is visible.
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { For, Match, Show, Switch } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Activity, Wifi } from "lucide";
import { errorMessage } from "../api/client.ts";
import { toast } from "@rivetjs/ui/toast";
import { calibrateNode, listNodes, type CsiNode, type NodesResponse } from "../api/wifisensing.ts";
import { Empty, LoadError, Loading, PageHeader, SectionTitle, StatusChip, type StatusMap } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { formatNumber, now, relativeTime } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { attempt, isAdmin } from "../api/store.ts";
import { poll } from "../components/live.tsx";

const POLL_MS = 3000;

/** Status chip entry with a translated label (getter: read while rendering). */
const status = (key: string, tone: "default" | "success" | "danger" | "accent" | "warning") => ({
  get label() {
    return t(`devices.wifi.status.${key}`);
  },
  tone,
});
const STATUS: StatusMap = {
  quiet: status("quiet", "default"),
  motion: status("motion", "success"),
  offline: status("offline", "danger"),
  calibrating: status("calibrating", "accent"),
  disabled: status("disabled", "warning"),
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
  poll(POLL_MS, () => !document.hidden && void refresh(), { immediate: true });
  const load = () => (data() ? "ok" : error() ? "error" : "loading");

  return (
    <div>
      <PageHeader title={t("devices.wifi.title")} subtitle={t("devices.wifi.subtitle")} />
      <Switch>
        <Match when={load() === "error"}>
          <LoadError message={error() ?? ""} onRetry={() => void refresh()} />
        </Match>
        <Match when={load() === "loading"}>
          <Loading label={t("devices.wifi.loading")} />
        </Match>
      </Switch>
      <Show when={load() === "ok"}>
        <div class="flex flex-col gap-6">
          <section aria-label={t("devices.wifi.nodes")}>
            <SectionTitle title={t("devices.wifi.nodes")} icon={Wifi} count={data()?.nodes.length ?? 0} />
            {() =>
              (data()?.nodes.length ?? 0) === 0
                ? untrack(() => <Empty icon={Wifi} title={t("devices.wifi.none")} description={t("devices.wifi.none_hint")} />)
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
  const calibrate = async () => {
    const room = n().area_name;
    const ok = await confirm({
      title: t("devices.wifi.calibrate_q", { name: n().name }),
      body: room ? t("devices.wifi.calibrate_body", { room, s: 60 }) : t("devices.wifi.calibrate_body_any", { s: 60 }),
      confirmLabel: t("devices.wifi.calibrate_start"),
      danger: false,
    });
    if (!ok) return;
    await attempt(
      async () => {
        const r = await calibrateNode(n().id, 60);
        toast.success(t("devices.wifi.status.calibrating"), { description: r.message, timeout: 8000 });
        props.onChanged();
      },
      t("devices.wifi.calibrate_failed"),
      undefined,
      busy,
    );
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
            {n().area_name ?? t("devices.wifi.no_room")}
            {" · "}
            {n().source === "mqtt" ? "MQTT" : "ESPHome" /* i18n-ignore */}
          </p>
        </div>
        <StatusChip map={STATUS} value={n().status} />
      </div>
      <div class="relative h-1.5 overflow-hidden rounded-full bg-surface-secondary" title={t("devices.wifi.meter")}>
        <div class={["h-full rounded-full transition-[width] duration-500", (n().normalized ?? 0) >= 50 ? "bg-success" : "bg-accent/50"]} style={{ width: `${n().normalized ?? 0}%` }} />
        <div class="absolute inset-y-0 start-1/2 w-px bg-foreground/30" />
      </div>
      <dl class="grid grid-cols-2 gap-x-4 gap-y-2 text-sm">
        <div>
          <dt class="text-xs text-muted">{t("devices.wifi.status.motion")}</dt>
          <dd class="tabular-nums text-foreground">{n().normalized == null ? "–" : `${formatNumber(n().normalized!)} / ${formatNumber(50)}`}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.wifi.calibrated")}</dt>
          <dd class="text-foreground" title={n().last_calibration?.message ?? ""}>
            {n().calibrated ? (now(), relativeTime(n().calibrated_at)) : t("devices.wifi.automatic")}
          </dd>
        </div>
      </dl>
      {n().last_calibration && !n().last_calibration!.ok && <p class="text-xs text-danger">{n().last_calibration!.message}</p>}
      {/* Calibrating is admin-only on the hub (wifi_sensing ADMIN_ONLY); listing nodes is open to members. */}
      {isAdmin() && (
        <div class="flex justify-end">
          <Button size="sm" variant="secondary" isPending={busy()} isDisabled={n().status === "calibrating" || n().status === "offline"} onPress={() => void calibrate()}>
            {t("devices.wifi.calibrate")}
          </Button>
        </div>
      )}
    </div>
  );
}
