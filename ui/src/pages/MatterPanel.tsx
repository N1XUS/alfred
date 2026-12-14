// Matter panel for one config entry (python-matter-server): fabric / server info, Thread networks, node list,
// "Add Matter device" (paste the pairing code or read the QR from a photo), share (open commissioning window
// with QR + manual code), re-interview, ping and remove.
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, Match, Show, Switch } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { Modal } from "@rivetjs/ui/modal";
import { QRCode } from "@rivetjs/ui/qr-code";
import { Spinner } from "@rivetjs/ui/spinner";
import { Switch as Toggle } from "@rivetjs/ui/switch";
import { Table } from "@rivetjs/ui/table";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ArrowLeft, CircleCheck, EllipsisVertical, ImageUp, Network, Plus, Share2, Waypoints } from "lucide";
import { errorMessage } from "../api/client.ts";
import { attempt } from "../api/store.ts";
import { matterApi, decodeQrImage, type MatterNode, type MatterShare, type MatterStatus } from "../api/zwave_matter.ts";
import { Empty, FIELD, LoadError, Loading, PageHeader, Panel } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { navigate, route } from "../router.ts";
import { Tip } from "../components/Tip.tsx";
import { copy } from "../lib/clipboard.ts";
import { formatNumber } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { poll } from "../components/live.tsx";

/** Accept "MT:…" QR payloads and 11/21-digit manual codes (dashes / spaces ignored). */
function validPairingCode(raw: string): boolean {
  const s = raw.trim();
  if (s.toUpperCase().startsWith("MT:")) return s.length > 10;
  const d = s.replace(/[\s-]/g, "");
  return /^\d{11}$/.test(d) || /^\d{21}$/.test(d);
}

/** Node network type in words (Wi-Fi / Thread stay untranslated). */
const networkLabel = (type: string | null | undefined): string =>
  type === "wifi" ? "Wi-Fi" : type === "thread" ? "Thread" : type === "ethernet" ? t("devices.matter.ethernet") : (type ?? "–");

function fmtManual(code: string | null): string {
  if (!code) return "–";
  const d = code.replace(/\D/g, "");
  return d.length === 11 ? `${d.slice(0, 4)}-${d.slice(4, 7)}-${d.slice(7)}` : code;
}

export function MatterPanel(props: { entryId: string }) {
  const entry = untrack(() => props.entryId);
  const status = signal<MatterStatus | null>(null);
  const error = signal<string | null>(null);

  async function refresh(): Promise<void> {
    try {
      status.set(await matterApi.status(entry));
      error.set(null);
    } catch (e) {
      error.set(errorMessage(e));
    }
  }
  poll(10000, () => void refresh(), { immediate: true });

  const nodes = computed(() => [...(status()?.nodes ?? [])].sort((a, b) => a.node_id - b.node_id));
  const loadState = computed(() => (status() ? "ok" : error() ? "error" : "loading"));
  const connected = computed(() => !!status()?.connected);

  const addOpen = signal(false);
  // `?add` (the Add device sheet): open the add dialog once the controller is connected; the query is dropped.
  clientEffect(() => {
    if (!route().query.has("add") || !connected()) return;
    navigate(`/matter/${encodeURIComponent(entry)}`, { replace: true });
    addOpen.set(true);
  });
  const shareOpen = signal(false);
  const share = signal<MatterShare | null>(null);
  const shareBusy = signal<number | null>(null);

  async function onAction(n: MatterNode, key: string): Promise<void> {
    switch (key) {
      case "share": {
        shareBusy.set(n.node_id);
        const r = await attempt(() => matterApi.share(entry, n.node_id), t("devices.matter.share_failed", { name: n.name }));
        shareBusy.set(null);
        if (r) {
          share.set(r);
          shareOpen.set(true);
        }
        return;
      }
      case "interview":
        await attempt(() => matterApi.interview(entry, n.node_id), t("devices.zigbee.interview_failed", { name: n.name }), t("devices.matter.reinterviewed", { name: n.name }));
        void refresh();
        return;
      case "ping": {
        const r = await attempt(() => matterApi.ping(entry, n.node_id), t("devices.matter.ping_failed", { name: n.name }));
        if (r) {
          const ok = Object.values(r).some(Boolean);
          (ok ? toast.success : toast.danger)(ok ? t("devices.matter.responded", { name: n.name }) : t("devices.matter.no_response", { name: n.name }), {
            description: Object.entries(r)
              .map(([ip, up]) => `${ip}: ${up ? t("common.state.ok") : t("devices.matter.no_answer")}`)
              .join(", "),
          });
        }
        return;
      }
      case "remove": {
        const ok = await confirm({
          title: t("devices.zigbee.remove_q", { name: n.name }),
          body: t("devices.matter.remove_body"),
          confirmLabel: t("common.action.remove"),
        });
        if (!ok) return;
        await attempt(() => matterApi.remove(entry, n.node_id), t("devices.zigbee.remove_failed", { name: n.name }), t("devices.zigbee.removed", { name: n.name }));
        void refresh();
        return;
      }
    }
  }

  return (
    <div>
      <PageHeader
        title="Matter"
        subtitle={status()?.url ?? "python-matter-server"}
        actions={
          <div class="flex flex-wrap gap-2">
            <Button variant="ghost" onPress={() => navigate("/integrations")}>
              <Icon icon={ArrowLeft} size={16} class="rtl:-scale-x-100" />
              {t("devices.integrations.tab_integrations")}
            </Button>
            <Button variant="primary" isDisabled={!connected()} onPress={() => addOpen.set(true)}>
              <Icon icon={Plus} size={16} />
              {t("devices.matter.add")}
            </Button>
          </div>
        }
      />
      <Switch>
        <Match when={loadState() === "error"}>
          <LoadError message={error() ?? ""} onRetry={() => void refresh()} />
        </Match>
        <Match when={loadState() === "loading"}>
          <Loading label={t("devices.matter.loading")} />
        </Match>
      </Switch>
      <Show when={loadState() === "ok"}>
        <div class="flex flex-col gap-6">
          {() =>
            !connected() ? (
              <Alert status="danger">
                <Alert.Indicator />
                <Alert.Content>
                  <Alert.Title>{t("devices.matter.not_connected")}</Alert.Title>
                  <Alert.Description>{status()?.error ?? t("devices.matter.reconnecting")}</Alert.Description>
                </Alert.Content>
                <Button size="sm" variant="secondary" onPress={() => void matterApi.reconnect(entry).then(refresh)}>
                  {t("devices.matter.retry_now")}
                </Button>
              </Alert>
            ) : null
          }
          <ServerCard status={status} />
          {() =>
            nodes().length ? (
              <NodeTable nodes={nodes} busy={shareBusy} onAction={(n, k) => void onAction(n, k)} />
            ) : (
              <Empty icon={Waypoints} title={t("devices.matter.none")} description={t("devices.matter.none_hint")} />
            )
          }
        </div>
      </Show>

      <AddDialog open={addOpen} entry={entry} status={status} refresh={refresh} />

      <Modal.Content isOpen={shareOpen} size="sm" placement="center">
        <Modal.Header>
          <Modal.Icon class="bg-accent-soft text-accent-soft-foreground">
            <Icon icon={Share2} size={20} />
          </Modal.Icon>
          <Modal.Heading>{t("devices.matter.share")}</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col items-center gap-4">
          {() => {
            const s = share();
            if (!s) return null;
            return (
              <>
                {s.setup_qr_code ? (
                  <div class="rounded-xl bg-white p-3">
                    <QRCode value={s.setup_qr_code} size={180} aria-label={t("devices.matter.qr")} />
                  </div>
                ) : null}
                <div class="text-center">
                  <p class="text-xs uppercase tracking-wide text-muted">{t("devices.matter.manual_code")}</p>
                  <p class="font-mono text-2xl font-semibold tracking-wider tabular-nums" dir="ltr">{fmtManual(s.setup_manual_code)}</p>
                </div>
                <p class="text-center text-sm text-muted">{t("devices.matter.share_hint")}</p>
              </>
            );
          }}
        </Modal.Body>
        <Modal.Footer>
          <Button
            variant="tertiary"
            onPress={() => {
              const c = share()?.setup_manual_code;
              if (c) void copy(c, t("devices.oauth.code_copied"));
            }}
          >
            {t("devices.oauth.copy_code")}
          </Button>
          <Button variant="primary" slot="close">
            {t("common.action.done")}
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

function ServerCard(props: { status: () => MatterStatus | null }) {
  const s = () => props.status();
  return (
    <Panel>
      <div class="flex flex-wrap items-start gap-3">
        <div class="flex size-11 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-soft-foreground">
          <Icon icon={Waypoints} size={22} />
        </div>
        <div class="min-w-0">
          <div class="flex flex-wrap items-center gap-2">
            <h2 class="text-lg font-semibold text-foreground">{t("devices.matter.server")}</h2>
            <Chip size="sm" variant="soft" color={s()?.connected ? "success" : "danger"}>
              {s()?.connected ? t("common.state.connected") : t("common.state.disconnected")}
            </Chip>
          </div>
          <p class="text-sm text-muted">
            {t("devices.matter.fabric")} <span class="font-mono">{s()?.server.compressed_fabric_id ?? "–"}</span>
            {s()?.server.sdk_version ? ` · ${t("devices.matter.sdk", { version: s()?.server.sdk_version ?? "" })}` : ""}
            {s()?.server.schema_version ? ` · ${t("devices.matter.schema", { version: s()?.server.schema_version ?? "" })}` : ""}
          </p>
        </div>
      </div>
      <dl class="mt-4 grid grid-cols-2 gap-x-6 gap-y-3 text-sm sm:grid-cols-4">
        <div>
          <dt class="text-xs text-muted">{t("devices.zigbee.tab_devices")}</dt>
          <dd class="font-medium text-foreground">{formatNumber(s()?.nodes.length ?? 0)}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.matter.ble_commissioning")}</dt>
          <dd class="font-medium text-foreground">{s()?.server.bluetooth_enabled ? t("devices.matter.enabled") : t("common.state.off")}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.matter.wifi_creds")}</dt>
          <dd class="font-medium text-foreground">{s()?.server.wifi_credentials_set ? t("devices.matter.set") : t("devices.matter.not_set")}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.matter.thread_dataset")}</dt>
          <dd class="font-medium text-foreground">{s()?.server.thread_credentials_set ? t("devices.matter.set") : t("devices.matter.not_set")}</dd>
        </div>
      </dl>
      {() => {
        const nets = s()?.thread.networks ?? [];
        if (!nets.length) return null;
        return (
          <div class="mt-4 flex flex-col gap-2">
            <p class="flex items-center gap-1.5 text-xs font-medium uppercase tracking-wide text-muted">
              <Icon icon={Network} size={14} />
              {t("devices.matter.thread_networks")}
            </p>
            {nets.map((n) => (
              <div class="flex flex-wrap gap-x-4 gap-y-1 rounded-lg bg-surface-secondary px-3 py-2 text-sm">
                <span class="font-medium text-foreground">{n.network_name ?? t("devices.bt.unnamed")}</span>
                <span class="text-muted">{t("devices.matter.channel", { channel: n.channel ?? "–" })}</span>
                <span class="text-muted">{`PAN ${n.pan_id !== null ? `0x${n.pan_id.toString(16).padStart(4, "0")}` : "–"}` /* i18n-ignore */}</span>
                <span class="font-mono text-muted">{n.ext_pan_id ?? ""}</span>
                <span class="text-muted">{t("devices.matter.thread_counts", { nodes: n.nodes, routers: n.routers })}</span>
              </div>
            ))}
          </div>
        );
      }}
    </Panel>
  );
}

function NodeTable(props: { nodes: () => MatterNode[]; busy: () => number | null; onAction: (n: MatterNode, key: string) => void }) {
  const items = computed(() => props.nodes().map((n) => ({ ...n, id: n.node_id })));
  return untrack(() => (
    <Table>
      <Table.ScrollContainer>
        <Table.Content aria-label={t("devices.matter.devices_aria")} class="min-w-[820px]">
          <Table.Header>
            <Table.Column id="id" class="w-16">
              {t("devices.matter.node")}
            </Table.Column>
            <Table.Column isRowHeader id="name">
              {t("devices.device.title")}
            </Table.Column>
            <Table.Column id="status">{t("devices.zigbee.col_status")}</Table.Column>
            <Table.Column id="network">{t("devices.matter.network")}</Table.Column>
            <Table.Column id="fw">{t("devices.device.firmware")}</Table.Column>
            <Table.Column id="actions" class="w-12">
              <span class="sr-only">{t("devices.zigbee.col_actions")}</span>
            </Table.Column>
          </Table.Header>
          <Table.Body items={items}>
            {(n: MatterNode & { id: number }) => (
              <Table.Row id={n.id}>
                <Table.Cell>
                  <span class="font-mono tabular-nums text-muted">{n.node_id}</span>
                </Table.Cell>
                <Table.Cell>
                  <div class="min-w-0">
                    <p class="truncate font-medium text-foreground">{n.name}</p>
                    <p class="truncate text-xs text-muted">
                      {[n.vendor, n.product].filter(Boolean).join(" ") || t("devices.matter.unknown_device")}
                      {n.device_types.length ? ` · ${n.device_types.join(", ")}` : ""}
                    </p>
                    {n.is_bridge && n.bridged.length ? (
                      <p class="truncate text-xs text-muted">
                        {t("devices.matter.bridge", {
                          devices: n.bridged.map((b) => (b.reachable === false ? t("devices.matter.unreachable", { name: b.name }) : b.name)).join(", "),
                        })}
                      </p>
                    ) : null}
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <Chip size="sm" variant="soft" color={n.available ? "success" : "danger"}>
                    {n.available ? t("devices.zigbee.online") : t("devices.wifi.status.offline")}
                  </Chip>
                </Table.Cell>
                <Table.Cell>
                  <div class="min-w-0 text-sm">
                    <p class="text-foreground">{networkLabel(n.network_type)}</p>
                    {n.thread ? (
                      <p class="truncate text-xs text-muted">
                        {[n.thread.role, n.thread.network_name, n.thread.channel !== null ? t("devices.matter.ch", { channel: n.thread.channel }) : null].filter(Boolean).join(" · ")}
                      </p>
                    ) : null}
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <span class="font-mono text-muted">{n.sw_version ?? "–"}</span>
                </Table.Cell>
                <Table.Cell>
                  <Dropdown>
                    <Tip label={t("devices.zigbee.device_actions")}>
                      <Button size="sm" variant="ghost" isIconOnly aria-label={t("devices.integration.actions_for", { name: n.name })} isPending={props.busy() === n.node_id}>
                        <Icon icon={EllipsisVertical} size={16} />
                      </Button>
                    </Tip>
                    <Dropdown.Menu aria-label={t("devices.zigbee.device_actions")} onAction={(key: string | number) => props.onAction(n, String(key))}>
                      <Dropdown.Item id="share" textValue={t("devices.matter.share")}>
                        {t("devices.matter.share")}
                      </Dropdown.Item>
                      <Dropdown.Item id="interview" textValue={t("devices.matter.reinterview")}>
                        {t("devices.matter.reinterview")}
                      </Dropdown.Item>
                      <Dropdown.Item id="ping" textValue={t("devices.matter.ping")}>
                        {t("devices.matter.ping")}
                      </Dropdown.Item>
                      <Dropdown.Item id="remove" textValue={t("common.action.remove")} variant="danger">
                        {t("common.action.remove")}
                      </Dropdown.Item>
                    </Dropdown.Menu>
                  </Dropdown>
                </Table.Cell>
              </Table.Row>
            )}
          </Table.Body>
        </Table.Content>
      </Table.ScrollContainer>
    </Table>
  ));
}

function AddDialog(props: { open: ReturnType<typeof signal<boolean>>; entry: string; status: () => MatterStatus | null; refresh: () => Promise<void> }) {
  const code = signal("");
  const useBle = signal(false);
  const phase = signal<"input" | "working" | "done" | "failed">("input");
  const failure = signal("");
  const added = signal<number | null>(null);

  clientEffect(() => {
    if (!props.open()) return;
    code.set("");
    phase.set("input");
    failure.set("");
    useBle.set(false);
  });

  async function onImage(input: HTMLInputElement): Promise<void> {
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
    await attempt(async () => {
      const v = await decodeQrImage(file);
      if (!v) toast.danger(t("devices.matter.no_qr"));
      else code.set(v);
    }, t("devices.matter.qr_failed"));
  }

  async function commission(): Promise<void> {
    phase.set("working");
    try {
      const r = await matterApi.commission(props.entry, code().trim(), !useBle());
      added.set(r.node_id ?? null);
      phase.set("done");
      void props.refresh();
    } catch (e) {
      failure.set(errorMessage(e));
      phase.set("failed");
    }
  }

  const bleAvailable = () => !!props.status()?.server.bluetooth_enabled;

  return (
    <Modal.Content isOpen={props.open} size="md" placement="center" isDismissable={phase() !== "working"}>
      <Modal.Header>
        <Modal.Icon class="bg-accent-soft text-accent-soft-foreground">
          <Icon icon={Plus} size={20} />
        </Modal.Icon>
        <Modal.Heading>{t("devices.matter.add")}</Modal.Heading>
      </Modal.Header>
      <Modal.Body class="flex flex-col gap-4">
        <Switch>
          <Match when={phase() === "input"}>
            <p class="text-sm text-muted">{t("devices.matter.add_hint")}</p>
            <div class="flex items-end gap-2">
              <TextField variant={FIELD} label={t("devices.matter.pairing_code")} value={code} placeholder={t("devices.matter.code_placeholder")} autoFocus class="min-w-0 flex-1" />
              <label class="inline-flex shrink-0 cursor-pointer items-center gap-1.5 whitespace-nowrap rounded-lg px-3 py-2 text-sm font-medium text-accent hover:bg-surface-secondary focus-within:ring-2 focus-within:ring-focus">
                <input type="file" accept="image/*" class="sr-only" onChange={(e) => void onImage(e.currentTarget)} />
                <Icon icon={ImageUp} size={16} />
                {t("devices.matter.qr_photo")}
              </label>
            </div>
            <Toggle
              isSelected={useBle}
              isDisabled={!bleAvailable()}
              label={t("devices.matter.use_ble")}
            />
            <p class="-mt-2 text-xs text-muted">{bleAvailable() ? t("devices.matter.ble_hint") : t("devices.matter.no_ble_hint")}</p>
          </Match>
          <Match when={phase() === "working"}>
            <div class="flex items-center gap-3">
              <Spinner size="sm" />
              <p class="text-sm text-muted">{t("devices.matter.working")}</p>
            </div>
          </Match>
          <Match when={phase() === "done"}>
            <div class="flex items-center gap-2 text-success">
              <Icon icon={CircleCheck} size={20} />
              <span class="font-medium">{added() !== null ? t("devices.matter.added_node", { node: added()! }) : t("devices.matter.added")}</span>
            </div>
          </Match>
          <Match when={phase() === "failed"}>
            <Alert status="danger">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>{t("devices.matter.failed")}</Alert.Title>
                <Alert.Description>{failure()}</Alert.Description>
              </Alert.Content>
            </Alert>
            <p class="text-sm text-muted">{t("devices.matter.failed_hint")}</p>
          </Match>
        </Switch>
      </Modal.Body>
      <Modal.Footer>
        <Switch>
          <Match when={phase() === "input"}>
            <Button variant="tertiary" slot="close">
              {t("common.action.cancel")}
            </Button>
            <Button variant="primary" isDisabled={!validPairingCode(code())} onPress={() => void commission()}>
              {t("devices.zigbee.add_device")}
            </Button>
          </Match>
          <Match when={phase() === "failed"}>
            <Button variant="tertiary" slot="close">
              {t("common.action.close")}
            </Button>
            <Button variant="primary" onPress={() => phase.set("input")}>
              {t("common.action.try_again")}
            </Button>
          </Match>
          <Match when={phase() === "done"}>
            <Button variant="primary" slot="close">
              {t("common.action.done")}
            </Button>
          </Match>
        </Switch>
      </Modal.Footer>
    </Modal.Content>
  );
}
