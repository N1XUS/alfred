// Z-Wave JS panel for one config entry: controller status, node table (status / security / interview stage),
// add (inclusion with S2 grant + DSK PIN) and remove (exclusion) dialogs, route rebuild and per-node
// configuration parameters. Polls the backend (fast while a controller action runs) and refreshes on
// `zwave_js_inclusion` events.
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, Match, Show, Switch } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { CheckboxGroup } from "@rivetjs/ui/checkbox-group";
import { Chip } from "@rivetjs/ui/chip";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { Modal } from "@rivetjs/ui/modal";
import { Pick } from "../components/Pick.tsx";
import { RadioGroup } from "@rivetjs/ui/radio-group";
import { Spinner } from "@rivetjs/ui/spinner";
import { Table } from "@rivetjs/ui/table";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ArrowLeft, CircleCheck, EllipsisVertical, KeyRound, Minus, PencilLine, Plus, Radio, Route, ShieldAlert, SlidersHorizontal } from "lucide";
import { errorMessage } from "../api/client.ts";
import { attempt } from "../api/store.ts";
import {
  SECURITY_CLASSES,
  zwaveApi,
  type ZwaveConfigParam,
  type ZwaveInclusion,
  type ZwaveNode,
  type ZwaveStatus,
  type ZwaveStrategy,
} from "../api/zwave_matter.ts";
import { Empty, FIELD, LoadError, Loading, PageHeader, Panel, StatusChip, type StatusMap } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { navigate, route } from "../router.ts";
import { Tip } from "../components/Tip.tsx";
import { onHubEvent, poll } from "../components/live.tsx";
import { formatNumber } from "../lib/format.ts";
import { hasKey, t } from "../lib/i18n.ts";

/** Node status in words (`devices.zwave.status.<status>`), else the raw status. */
const nodeStatusLabel = (s: string): string => (hasKey(`devices.zwave.status.${s}`) ? t(`devices.zwave.status.${s}`) : s);

const STATUS_COLOR: StatusMap = {
  alive: "success",
  awake: "success",
  asleep: "accent",
  dead: "danger",
  unknown: "default",
};

function label(n: ZwaveNode): string {
  return [n.manufacturer, n.product_label || n.product].filter(Boolean).join(" ");
}

export function ZwavePanel(props: { entryId: string }) {
  const entry = untrack(() => props.entryId);
  const status = signal<ZwaveStatus | null>(null);
  const error = signal<string | null>(null);

  async function refresh(): Promise<void> {
    try {
      status.set(await zwaveApi.status(entry));
      error.set(null);
    } catch (e) {
      error.set(errorMessage(e));
    }
  }

  const inclusion = computed<ZwaveInclusion>(() => status()?.inclusion ?? { state: "idle" });
  const busy = computed(() => inclusion().state !== "idle" || !!status()?.heal.active);

  clientEffect(() => {
    void refresh();
  });
  // Poll: every 2 s while inclusion / exclusion / rebuild runs, else every 10 s (node status, interview stage).
  poll(() => (busy() ? 2000 : 10000), () => void refresh());
  onHubEvent("zwave_js_inclusion", () => void refresh());

  const nodes = computed(() => [...(status()?.nodes ?? [])].sort((a, b) => a.node_id - b.node_id));
  const loadState = computed(() => (status() ? "ok" : error() ? "error" : "loading"));
  const connected = computed(() => !!status()?.connected);

  // ---------- dialogs ----------
  const addOpen = signal(false);
  // `?add` (the Add device sheet): open the add dialog once the controller is connected; the query is dropped.
  clientEffect(() => {
    if (!route().query.has("add") || !connected()) return;
    navigate(`/zwave/${encodeURIComponent(entry)}`, { replace: true });
    addOpen.set(true);
  });
  const removeOpen = signal(false);
  const renameOpen = signal(false);
  const renameNode = signal<ZwaveNode | null>(null);
  const renameName = signal("");
  const renameLocation = signal("");
  const configOpen = signal(false);
  const configNode = signal<ZwaveNode | null>(null);

  async function heal(): Promise<void> {
    if (status()?.heal.active) {
      await attempt(() => zwaveApi.stopHeal(entry), t("devices.zwave.heal_stop_failed"), t("devices.zwave.heal_stopped"));
    } else {
      const ok = await confirm({
        title: t("devices.zwave.heal_q"),
        body: t("devices.zwave.heal_body"),
        confirmLabel: t("devices.zwave.heal"),
        danger: false,
      });
      if (!ok) return;
      await attempt(() => zwaveApi.heal(entry), t("devices.zwave.heal_start_failed"), t("devices.zwave.healing"));
    }
    void refresh();
  }

  async function onAction(n: ZwaveNode, key: string): Promise<void> {
    const name = n.name;
    switch (key) {
      case "config":
        configNode.set(n);
        configOpen.set(true);
        return;
      case "rename":
        renameNode.set(n);
        renameName.set(n.user_name);
        renameLocation.set(n.location);
        renameOpen.set(true);
        return;
      case "ping": {
        const r = await attempt(() => zwaveApi.pingNode(entry, n.node_id), t("devices.matter.ping_failed", { name }));
        if (r) (r.responded ? toast.success : toast.danger)(r.responded ? t("devices.matter.responded", { name }) : t("devices.matter.no_response", { name }));
        void refresh();
        return;
      }
      case "refresh":
        await attempt(() => zwaveApi.refreshNode(entry, n.node_id), t("devices.zwave.reinterview_failed", { name }), t("devices.zwave.reinterviewing", { name }));
        void refresh();
        return;
      case "heal": {
        const r = await attempt(() => zwaveApi.healNode(entry, n.node_id), t("devices.zwave.heal_node_failed", { name }));
        if (r) (r.success ? toast.success : toast.danger)(r.success ? t("devices.zwave.heal_node_done", { name }) : t("devices.zwave.heal_node_failed", { name }));
        return;
      }
      case "remove_failed": {
        const ok = await confirm({
          title: t("devices.zigbee.remove_q", { name }),
          body: t("devices.zwave.remove_failed_body"),
          confirmLabel: t("devices.zwave.remove_node"),
        });
        if (!ok) return;
        await attempt(() => zwaveApi.removeFailed(entry, n.node_id), t("devices.zigbee.remove_failed", { name }), t("devices.zigbee.removed", { name }));
        void refresh();
        return;
      }
    }
  }

  async function saveRename(): Promise<void> {
    const n = renameNode();
    if (!n) return;
    const ok = await attempt(() => zwaveApi.renameNode(entry, n.node_id, renameName(), renameLocation()), t("devices.zwave.rename_failed"), t("devices.zwave.renamed"));
    if (ok !== undefined) {
      renameOpen.set(false);
      void refresh();
    }
  }

  return (
    <div>
      <PageHeader
        title="Z-Wave"
        subtitle={status()?.url ?? "zwave-js-server"}
        actions={
          <div class="flex flex-wrap gap-2">
            <Button variant="ghost" onPress={() => navigate("/integrations")}>
              <Icon icon={ArrowLeft} size={16} class="rtl:-scale-x-100" />
              {t("devices.integrations.tab_integrations")}
            </Button>
            <Button variant="secondary" isDisabled={!connected() || inclusion().state !== "idle"} onPress={() => removeOpen.set(true)}>
              <Icon icon={Minus} size={16} />
              {t("devices.zwave.remove_device")}
            </Button>
            <Button variant="primary" isDisabled={!connected() || inclusion().state === "excluding"} onPress={() => addOpen.set(true)}>
              <Icon icon={Plus} size={16} />
              {t("devices.zigbee.add_device")}
            </Button>
          </div>
        }
      />
      <Switch>
        <Match when={loadState() === "error"}>
          <LoadError message={error() ?? ""} onRetry={() => void refresh()} />
        </Match>
        <Match when={loadState() === "loading"}>
          <Loading label={t("devices.zwave.loading")} />
        </Match>
      </Switch>
      <Show when={loadState() === "ok"}>
        <div class="flex flex-col gap-6">
          {() =>
            !connected() ? (
              <Alert status="danger">
                <Alert.Indicator />
                <Alert.Content>
                  <Alert.Title>{t("devices.zwave.not_connected")}</Alert.Title>
                  <Alert.Description>{status()?.error ?? t("devices.matter.reconnecting")}</Alert.Description>
                </Alert.Content>
                <Button size="sm" variant="secondary" onPress={() => void zwaveApi.reconnect(entry).then(refresh)}>
                  {t("devices.matter.retry_now")}
                </Button>
              </Alert>
            ) : null
          }
          <ControllerCard status={status} onHeal={() => void heal()} />
          {() =>
            nodes().length ? (
              <NodeTable nodes={nodes} onAction={(n, k) => void onAction(n, k)} />
            ) : (
              <Empty icon={Radio} title={t("devices.zwave.none")} description={t("devices.zwave.none_hint")} />
            )
          }
        </div>
      </Show>

      <AddDialog open={addOpen} entry={entry} inclusion={inclusion} refresh={refresh} />
      <RemoveDialog open={removeOpen} entry={entry} inclusion={inclusion} refresh={refresh} />
      <ConfigDialog open={configOpen} entry={entry} node={configNode} />

      <Modal.Content isOpen={renameOpen} size="sm" placement="center">
        <Modal.Header>
          <Modal.Icon class="bg-default text-foreground">
            <Icon icon={PencilLine} size={20} />
          </Modal.Icon>
          <Modal.Heading>{t("devices.zwave.rename_title", { node: renameNode()?.node_id ?? "" })}</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col gap-4">
          <TextField variant={FIELD} label={t("devices.integration.name")} value={renameName} autoFocus description={t("devices.zwave.name_hint")} />
          <TextField variant={FIELD} label={t("devices.zwave.location")} value={renameLocation} />
        </Modal.Body>
        <Modal.Footer>
          <Button variant="tertiary" slot="close">
            {t("common.action.cancel")}
          </Button>
          <Button variant="primary" onPress={() => void saveRename()}>
            {t("common.action.save")}
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </div>
  );
}

function ControllerCard(props: { status: () => ZwaveStatus | null; onHeal: () => void }) {
  const s = () => props.status();
  const healDone = () => Object.values(s()?.heal.progress ?? {}).filter((v) => v !== "pending").length;
  const healTotal = () => Object.keys(s()?.heal.progress ?? {}).length;
  return (
    <Panel>
      <div class="flex flex-wrap items-start justify-between gap-4">
        <div class="flex min-w-0 items-center gap-3">
          <div class="flex size-11 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-soft-foreground">
            <Icon icon={Radio} size={22} />
          </div>
          <div class="min-w-0">
            <div class="flex flex-wrap items-center gap-2">
              <h2 class="text-lg font-semibold text-foreground">{t("devices.zwave.controller")}</h2>
              <Chip size="sm" variant="soft" color={s()?.connected ? "success" : "danger"}>
                {s()?.connected ? t("common.state.connected") : t("common.state.disconnected")}
              </Chip>
              {s()?.inclusion.state === "including" && (
                <Chip size="sm" variant="soft" color="accent">
                  {t("devices.zwave.including")}
                </Chip>
              )}
              {s()?.inclusion.state === "excluding" && (
                <Chip size="sm" variant="soft" color="warning">
                  {t("devices.zwave.excluding")}
                </Chip>
              )}
            </div>
            <p class="text-sm text-muted">
              {t("devices.zwave.home_id")} <span class="font-mono">{s()?.controller.home_id ?? "–"}</span>
              {s()?.server.server_version ? ` · ${t("devices.zwave.server_v", { version: s()?.server.server_version ?? "" })}` : ""}
              {s()?.server.driver_version ? ` · ${t("devices.zwave.driver_v", { version: s()?.server.driver_version ?? "" })}` : ""}
              {s()?.server.schema ? ` · ${t("devices.matter.schema", { version: s()?.server.schema ?? "" })}` : ""}
            </p>
          </div>
        </div>
        <Button variant="secondary" size="sm" isDisabled={!s()?.connected} onPress={() => props.onHeal()}>
          <Icon icon={Route} size={14} />
          {s()?.heal.active ? t("devices.zwave.heal_stop", { done: healDone(), total: healTotal() }) : t("devices.zwave.heal")}
        </Button>
      </div>
      <dl class="mt-4 grid grid-cols-2 gap-x-6 gap-y-3 text-sm sm:grid-cols-4">
        <div>
          <dt class="text-xs text-muted">{t("devices.zwave.controller_node")}</dt>
          <dd class="font-medium text-foreground">{s()?.controller.own_node_id ?? "–"}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.zwave.sdk_firmware")}</dt>
          <dd class="font-medium text-foreground">
            {s()?.controller.sdk_version ?? "–"} / {s()?.controller.firmware_version ?? "–"}
          </dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.zwave.nodes")}</dt>
          <dd class="font-medium text-foreground">{formatNumber((s()?.nodes ?? []).filter((n) => !n.is_controller).length)}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.zwave.status.dead")}</dt>
          <dd class="font-medium text-foreground">{formatNumber((s()?.nodes ?? []).filter((n) => n.status === "dead").length)}</dd>
        </div>
      </dl>
    </Panel>
  );
}

function NodeTable(props: { nodes: () => ZwaveNode[]; onAction: (n: ZwaveNode, key: string) => void }) {
  const items = computed(() => props.nodes().map((n) => ({ ...n, id: n.node_id })));
  return untrack(() => (
    <Table>
      <Table.ScrollContainer>
        <Table.Content aria-label={t("devices.zwave.nodes_aria")} class="min-w-[880px]">
          <Table.Header>
            <Table.Column id="id" class="w-16">
              {t("devices.matter.node")}
            </Table.Column>
            <Table.Column isRowHeader id="name">
              {t("devices.device.title")}
            </Table.Column>
            <Table.Column id="status">{t("devices.zigbee.col_status")}</Table.Column>
            <Table.Column id="security">{t("devices.zwave.security")}</Table.Column>
            <Table.Column id="interview">{t("devices.zigbee.interview")}</Table.Column>
            <Table.Column id="fw">{t("devices.device.firmware")}</Table.Column>
            <Table.Column id="actions" class="w-12">
              <span class="sr-only">{t("devices.zigbee.col_actions")}</span>
            </Table.Column>
          </Table.Header>
          <Table.Body items={items}>
            {(n: ZwaveNode & { id: number }) => (
              <Table.Row id={n.id}>
                <Table.Cell>
                  <span class="font-mono tabular-nums text-muted">{n.node_id}</span>
                </Table.Cell>
                <Table.Cell>
                  <div class="min-w-0">
                    <p class="truncate font-medium text-foreground">
                      {n.name}
                      {n.location ? <span class="font-normal text-muted"> · {n.location}</span> : null}
                    </p>
                    <p class="truncate text-xs text-muted">
                      {label(n) || n.device_class || t("devices.matter.unknown_device")}
                      {n.entities.length ? ` · ${t("devices.zwave.entities_count", { n: n.entities.length })}` : ""}
                    </p>
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <StatusChip map={STATUS_COLOR} value={n.status} label={nodeStatusLabel(n.status)} />
                </Table.Cell>
                <Table.Cell>
                  {n.is_controller ? (
                    <span class="text-muted">–</span>
                  ) : (
                    <span class={["flex items-center gap-1", n.security === "None" ? "text-warning" : "text-foreground"]}>
                      {n.security === "None" && <Icon icon={ShieldAlert} size={14} />}
                      {n.security === "None" ? t("devices.zwave.security_none") : (n.security ?? t("common.state.unknown"))}
                    </span>
                  )}
                </Table.Cell>
                <Table.Cell>
                  {n.ready ? (
                    <span class="flex items-center gap-1 text-success">
                      <Icon icon={CircleCheck} size={14} />
                      {t("devices.zwave.interview_complete")}
                    </span>
                  ) : (
                    <Chip size="sm" variant="soft" color="accent">
                      {n.interview_stage || t("common.state.pending")}
                    </Chip>
                  )}
                </Table.Cell>
                <Table.Cell>
                  <span class="font-mono text-muted">{n.firmware_version || "–"}</span>
                </Table.Cell>
                <Table.Cell>
                  {n.is_controller ? null : (
                    <Dropdown>
                      <Tip label={t("devices.zigbee.device_actions")}>
                        <Button size="sm" variant="ghost" isIconOnly aria-label={t("devices.integration.actions_for", { name: n.name })}>
                          <Icon icon={EllipsisVertical} size={16} />
                        </Button>
                      </Tip>
                      <Dropdown.Menu aria-label={t("devices.zwave.node_actions")} onAction={(key: string | number) => props.onAction(n, String(key))}>
                        <Dropdown.Item id="config" textValue={t("devices.zwave.config_params")}>
                          {t("devices.zwave.config_params")}
                        </Dropdown.Item>
                        <Dropdown.Item id="rename" textValue={t("devices.zigbee.rename")}>
                          {t("devices.zigbee.rename")}
                        </Dropdown.Item>
                        <Dropdown.Item id="ping" textValue={t("devices.matter.ping")}>
                          {t("devices.matter.ping")}
                        </Dropdown.Item>
                        <Dropdown.Item id="refresh" textValue={t("devices.matter.reinterview")}>
                          {t("devices.matter.reinterview")}
                        </Dropdown.Item>
                        <Dropdown.Item id="heal" textValue={t("devices.zwave.heal")}>
                          {t("devices.zwave.heal")}
                        </Dropdown.Item>
                        <Dropdown.Item id="remove_failed" textValue={t("devices.zwave.remove_failed_node")} variant="danger" isDisabled={n.status !== "dead"}>
                          {t("devices.zwave.remove_failed_node")}
                        </Dropdown.Item>
                      </Dropdown.Menu>
                    </Dropdown>
                  )}
                </Table.Cell>
              </Table.Row>
            )}
          </Table.Body>
        </Table.Content>
      </Table.ScrollContainer>
    </Table>
  ));
}

// ---------------------------------------------------------------- inclusion

/** Inclusion strategies with translated labels (call while rendering). */
const strategies = (): { value: ZwaveStrategy; label: string; description: string }[] =>
  (["default", "s2", "s0", "insecure"] as const).map((value) => ({
    value,
    label: t(`devices.zwave.strategy.${value}`),
    description: t(`devices.zwave.strategy.${value}_hint`),
  }));

function AddDialog(props: { open: ReturnType<typeof signal<boolean>>; entry: string; inclusion: () => ZwaveInclusion; refresh: () => Promise<void> }) {
  const strategy = signal<string | null>("default");
  const granted = signal<string[]>([]);
  const pin = signal("");
  const starting = signal(false);
  const sending = signal(false);
  const inc = () => props.inclusion();

  // Pre-select every requested class when the device asks.
  clientEffect(() => {
    const i = inc();
    if (i.state === "grant_security_classes") granted.set(i.requested.map(String));
    if (i.state === "validate_dsk") pin.set("");
  });
  // Closing the dialog while inclusion runs stops it.
  clientEffect(() => {
    if (props.open()) return;
    const s = untrack(inc).state;
    if (["including", "node_found", "grant_security_classes", "validate_dsk"].includes(s)) {
      void zwaveApi.stopInclusion(props.entry).then(props.refresh);
    } else if (s === "added" || s === "failed") {
      void zwaveApi.resetInclusion(props.entry).then(props.refresh);
    }
  });

  async function start(): Promise<void> {
    await attempt(() => zwaveApi.beginInclusion(props.entry, (strategy() ?? "default") as ZwaveStrategy), t("devices.zwave.include_start_failed"), undefined, starting);
    await props.refresh();
  }
  async function stop(): Promise<void> {
    await attempt(() => zwaveApi.stopInclusion(props.entry), t("devices.zwave.include_stop_failed"));
    await props.refresh();
  }
  async function grant(): Promise<void> {
    const i = inc();
    if (i.state !== "grant_security_classes") return;
    await attempt(() => zwaveApi.grant(props.entry, granted().map(Number), i.client_side_auth), t("devices.zwave.grant_failed"), undefined, sending);
    await props.refresh();
  }
  async function sendPin(): Promise<void> {
    await attempt(() => zwaveApi.validateDsk(props.entry, pin().trim()), t("devices.zwave.pin_rejected"), undefined, sending);
    await props.refresh();
  }
  async function again(): Promise<void> {
    await zwaveApi.resetInclusion(props.entry).catch(() => undefined);
    await props.refresh();
  }

  const view = computed(() => {
    const s = inc().state;
    if (s === "idle" || s === "excluding" || s === "removed") return "choose";
    if (s === "including") return "waiting";
    if (s === "node_found" || s === "securing") return "working";
    return s;
  });
  const grantItems = computed(() => {
    const i = inc();
    const req = i.state === "grant_security_classes" ? i.requested : [];
    return SECURITY_CLASSES.filter((c) => req.includes(c.id)).map((c) => ({ value: String(c.id), label: c.label, description: c.description }));
  });
  const dskTail = () => {
    const i = inc();
    return i.state === "validate_dsk" ? i.dsk.replace(/^[0-9x_]{5}-?/i, "") : "";
  };

  return (
    <Modal.Content isOpen={props.open} size="md" placement="center">
      <Modal.Header>
        <Modal.Icon class="bg-accent-soft text-accent-soft-foreground">
          <Icon icon={Plus} size={20} />
        </Modal.Icon>
        <Modal.Heading>{t("devices.zwave.add_title")}</Modal.Heading>
      </Modal.Header>
      <Modal.Body class="flex flex-col gap-4">
        <Switch>
          <Match when={view() === "choose"}>
            <RadioGroup variant={FIELD} label={t("devices.zwave.security")} value={strategy} items={strategies()} />
          </Match>
          <Match when={view() === "waiting"}>
            <div class="flex items-center gap-3">
              <Spinner size="sm" />
              <div>
                <p class="font-medium text-foreground">{t("devices.zwave.inclusion_on")}</p>
                <p class="text-sm text-muted">{t("devices.zwave.inclusion_hint")}</p>
              </div>
            </div>
          </Match>
          <Match when={view() === "working"}>
            <div class="flex items-center gap-3">
              <Spinner size="sm" />
              <p class="text-sm text-muted">{inc().state === "securing" ? t("devices.zwave.securing") : t("devices.zwave.node_found")}</p>
            </div>
          </Match>
          <Match when={view() === "grant_security_classes"}>
            <p class="text-sm text-muted">{t("devices.zwave.grant_hint")}</p>
            <CheckboxGroup variant={FIELD} label={t("devices.zwave.grant")} items={grantItems()} value={() => granted()} onChange={(v: string[]) => granted.set(v)} />
          </Match>
          <Match when={view() === "validate_dsk"}>
            <div class="flex items-start gap-3">
              <Icon icon={KeyRound} size={20} class="mt-0.5 shrink-0 text-accent" />
              <p class="text-sm text-muted">{t("devices.zwave.dsk_hint")}</p>
            </div>
            <div class="flex items-end gap-2" dir="ltr">
              <TextField variant={FIELD} label="PIN" value={pin} inputMode="numeric" maxLength={5} placeholder="12345" autoFocus class="w-28" />
              <span class="min-w-0 break-all pb-2 font-mono text-sm text-muted">-{dskTail()}</span>
            </div>
          </Match>
          <Match when={view() === "added"}>
            {() => {
              const i = inc();
              if (i.state !== "added") return null;
              return (
                <div class="flex flex-col gap-3">
                  <div class="flex items-center gap-2 text-success">
                    <Icon icon={CircleCheck} size={20} />
                    <span class="font-medium">{t("devices.zwave.node_added", { node: i.node_id })}</span>
                  </div>
                  <p class="text-sm text-muted">{t("devices.zwave.added_hint")}</p>
                  {i.low_security && (
                    <Alert status="warning">
                      <Alert.Indicator />
                      <Alert.Content>
                        <Alert.Title>{t("devices.zwave.low_security")}</Alert.Title>
                        <Alert.Description>{i.low_security_reason ?? t("devices.zwave.bootstrap_failed")}</Alert.Description>
                      </Alert.Content>
                    </Alert>
                  )}
                </div>
              );
            }}
          </Match>
          <Match when={view() === "failed"}>
            <Alert status="danger">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>{t("devices.zwave.inclusion_failed")}</Alert.Title>
                <Alert.Description>
                  {(() => {
                    const i = inc();
                    return i.state === "failed" ? i.reason : "";
                  })()}
                </Alert.Description>
              </Alert.Content>
            </Alert>
          </Match>
        </Switch>
      </Modal.Body>
      <Modal.Footer>
        <Switch>
          <Match when={view() === "choose"}>
            <Button variant="tertiary" slot="close">
              {t("common.action.cancel")}
            </Button>
            <Button variant="primary" isPending={starting()} onPress={() => void start()}>
              {t("devices.zwave.start_inclusion")}
            </Button>
          </Match>
          <Match when={view() === "waiting" || view() === "working"}>
            <Button variant="secondary" onPress={() => void stop()}>
              {t("devices.zwave.cancel_inclusion")}
            </Button>
          </Match>
          <Match when={view() === "grant_security_classes"}>
            <Button variant="tertiary" onPress={() => void stop()}>
              {t("common.action.cancel")}
            </Button>
            <Button variant="primary" isPending={sending()} onPress={() => void grant()}>
              {t("devices.zwave.grant")}
            </Button>
          </Match>
          <Match when={view() === "validate_dsk"}>
            <Button variant="tertiary" onPress={() => void stop()}>
              {t("common.action.cancel")}
            </Button>
            <Button variant="primary" isPending={sending()} isDisabled={!/^\d{5}$/.test(pin().trim())} onPress={() => void sendPin()}>
              {t("devices.zwave.submit_pin")}
            </Button>
          </Match>
          <Match when={view() === "added" || view() === "failed"}>
            <Button variant="tertiary" onPress={() => void again()}>
              {t("devices.integration.add_another")}
            </Button>
            <Button variant="primary" slot="close">
              {t("common.action.done")}
            </Button>
          </Match>
        </Switch>
      </Modal.Footer>
    </Modal.Content>
  );
}

function RemoveDialog(props: { open: ReturnType<typeof signal<boolean>>; entry: string; inclusion: () => ZwaveInclusion; refresh: () => Promise<void> }) {
  const inc = () => props.inclusion();
  clientEffect(() => {
    if (props.open()) {
      if (untrack(inc).state === "idle" || untrack(inc).state === "removed") {
        void attempt(() => zwaveApi.beginExclusion(props.entry), t("devices.zwave.exclude_start_failed")).then(props.refresh);
      }
    } else if (untrack(inc).state === "excluding") {
      void zwaveApi.stopExclusion(props.entry).then(props.refresh);
    } else if (untrack(inc).state === "removed") {
      void zwaveApi.resetInclusion(props.entry).then(props.refresh);
    }
  });
  return (
    <Modal.Content isOpen={props.open} size="sm" placement="center">
      <Modal.Header>
        <Modal.Icon class="bg-danger-soft text-danger">
          <Icon icon={Minus} size={20} />
        </Modal.Icon>
        <Modal.Heading>{t("devices.zwave.remove_title")}</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        {() => {
          const i = inc();
          if (i.state === "removed")
            return (
              <div class="flex items-center gap-2 text-success">
                <Icon icon={CircleCheck} size={20} />
                <span class="font-medium">{t("devices.zwave.node_removed", { node: i.node_id })}</span>
              </div>
            );
          return (
            <div class="flex items-center gap-3">
              <Spinner size="sm" />
              <p class="text-sm text-muted">{t("devices.zwave.exclusion_hint")}</p>
            </div>
          );
        }}
      </Modal.Body>
      <Modal.Footer>
        <Button variant="secondary" slot="close">
          {inc().state === "removed" ? t("common.action.done") : t("common.action.cancel")}
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

// ---------------------------------------------------------------- configuration parameters

function ConfigDialog(props: { open: ReturnType<typeof signal<boolean>>; entry: string; node: () => ZwaveNode | null }) {
  const params = signal<ZwaveConfigParam[] | null>(null);
  const error = signal<string | null>(null);
  const asleep = signal(false);
  async function load(): Promise<void> {
    const n = untrack(props.node);
    if (!n) return;
    try {
      const r = await zwaveApi.getConfig(props.entry, n.node_id);
      params.set([...r.params].sort((a, b) => Number(a.parameter) - Number(b.parameter) || String(a.bitmask ?? "").localeCompare(String(b.bitmask ?? ""))));
      asleep.set(r.status === "asleep");
      error.set(null);
    } catch (e) {
      error.set(errorMessage(e));
    }
  }
  clientEffect(() => {
    if (!props.open()) return;
    params.set(null);
    error.set(null);
    void load();
  });
  return (
    <Modal.Content isOpen={props.open} size="lg" placement="center" scroll="inside">
      <Modal.Header>
        <Modal.Icon class="bg-default text-foreground">
          <Icon icon={SlidersHorizontal} size={20} />
        </Modal.Icon>
        <Modal.Heading>{t("devices.zwave.config_title", { name: props.node()?.name ?? "" })}</Modal.Heading>
      </Modal.Header>
      <Modal.Body class="flex flex-col gap-3">
        {() =>
          asleep() ? (
            <Alert status="warning">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Description>{t("devices.zwave.asleep_hint")}</Alert.Description>
              </Alert.Content>
            </Alert>
          ) : null
        }
        {() => {
          if (error()) return <LoadError message={error() ?? ""} onRetry={() => void load()} />;
          const list = params();
          if (!list) return <Loading label={t("devices.zwave.params_loading")} />;
          if (!list.length) return <p class="text-sm text-muted">{t("devices.zwave.no_params")}</p>;
          return (
            <For each={() => params() ?? []} by={(p) => p.key}>
              {(p) => <ParamRow param={p} entry={props.entry} nodeId={props.node()?.node_id ?? 0} onSaved={() => void load()} />}
            </For>
          );
        }}
      </Modal.Body>
      <Modal.Footer>
        <Button variant="secondary" slot="close">
          {t("common.action.close")}
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

function ParamRow(props: { param: () => ZwaveConfigParam; entry: string; nodeId: number; onSaved: () => void }) {
  const p = () => props.param();
  const value = signal(untrack(() => (p().value === null || p().value === undefined ? "" : String(p().value))));
  const saving = signal(false);
  const useSelect = () => p().states.length > 0 && !p().allow_manual_entry;
  const dirty = () => value() !== (p().value === null || p().value === undefined ? "" : String(p().value));
  const invalid = () => {
    if (useSelect() || value() === "") return false;
    const n = Number(value());
    if (!Number.isFinite(n)) return true;
    return (p().min !== null && n < (p().min as number)) || (p().max !== null && n > (p().max as number));
  };
  async function save(): Promise<void> {
    const ok = await attempt(
      () => zwaveApi.setConfig(props.entry, props.nodeId, p().parameter, p().bitmask, Number(value())),
      t("devices.zwave.param_failed", { name: p().label }),
      t("devices.zwave.param_set", { name: p().label }),
      saving,
    );
    if (ok !== undefined) props.onSaved();
  }
  const range = () => {
    const parts = [];
    if (p().min !== null && p().max !== null) parts.push(`${formatNumber(p().min as number, 6)}–${formatNumber(p().max as number, 6)}`);
    if (p().unit) parts.push(p().unit);
    if (p().default !== null && p().default !== undefined) parts.push(t("devices.zwave.param_default", { value: String(p().default) }));
    return parts.join(" · ");
  };
  return (
    <div class="flex flex-col gap-2 rounded-xl border border-separator p-3 sm:flex-row sm:items-end">
      <div class="min-w-0 flex-1">
        <p class="text-sm font-medium text-foreground">
          <span class="me-1 font-mono text-xs text-muted">
            #{String(p().parameter)}
            {p().bitmask !== null ? `/${String(p().bitmask)}` : ""}
          </span>
          {p().label}
        </p>
        {p().description && <p class="text-xs text-muted">{p().description}</p>}
        {range() && <p class="text-xs text-muted">{range()}</p>}
      </div>
      <div class="flex shrink-0 items-end gap-2">
        {() =>
          useSelect() ? (
            <Pick
              variant={FIELD}
              aria-label={p().label}
              items={p().states.map((s) => ({ value: String(s.value), label: s.label }))}
              value={value}
              isDisabled={!p().writeable}
            />
          ) : (
            <TextField variant={FIELD} aria-label={p().label} value={value} inputMode="numeric" isInvalid={invalid} isDisabled={!p().writeable} class="w-32" />
          )
        }
        <Button
          size="sm"
          variant="secondary"
          isPending={saving()}
          isDisabled={!p().writeable || !dirty() || invalid() || value() === ""}
          onPress={() => void save()}
        >
          {t("devices.zwave.set")}
        </Button>
      </div>
    </div>
  );
}
