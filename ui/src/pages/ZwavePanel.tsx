// Z-Wave JS panel for one config entry: controller status, node table (status / security / interview stage),
// add (inclusion with S2 grant + DSK PIN) and remove (exclusion) dialogs, route rebuild and per-node
// configuration parameters. Polls the backend (fast while a controller action runs) and refreshes on
// `zwave_js_inclusion` events.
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
import { connection, subscribeEvents } from "../api/ws.ts";
import {
  SECURITY_CLASSES,
  zwaveApi,
  type ZwaveConfigParam,
  type ZwaveInclusion,
  type ZwaveNode,
  type ZwaveStatus,
  type ZwaveStrategy,
} from "../api/zwave_matter.ts";
import { Empty, FIELD, LoadError, Loading, PageHeader, Panel } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { navigate } from "../router.ts";
import { Tip } from "../components/Tip.tsx";

const STATUS_COLOR: Record<string, "success" | "danger" | "warning" | "default" | "accent"> = {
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
  clientEffect(() => {
    const ms = busy() ? 2000 : 10000;
    const id = setInterval(() => void refresh(), ms);
    return () => clearInterval(id);
  });
  clientEffect(() => {
    if (connection() !== "connected") return;
    return subscribeEvents("zwave_js_inclusion", () => void refresh());
  });

  const nodes = computed(() => [...(status()?.nodes ?? [])].sort((a, b) => a.node_id - b.node_id));
  const loadState = computed(() => (status() ? "ok" : error() ? "error" : "loading"));
  const connected = computed(() => !!status()?.connected);

  // ---------- dialogs ----------
  const addOpen = signal(false);
  const removeOpen = signal(false);
  const renameOpen = signal(false);
  const renameNode = signal<ZwaveNode | null>(null);
  const renameName = signal("");
  const renameLocation = signal("");
  const configOpen = signal(false);
  const configNode = signal<ZwaveNode | null>(null);

  async function heal(): Promise<void> {
    if (status()?.heal.active) {
      await attempt(() => zwaveApi.stopHeal(entry), "Could not stop the route rebuild", "Route rebuild stopped");
    } else {
      const ok = await confirm({
        title: "Rebuild network routes?",
        body: "Every node is asked for its neighbours and gets new routes. Takes minutes on big networks and slows traffic meanwhile; battery devices update when they wake up.",
        confirmLabel: "Rebuild routes",
        danger: false,
      });
      if (!ok) return;
      await attempt(() => zwaveApi.heal(entry), "Could not start the route rebuild", "Rebuilding routes…");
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
        const r = await attempt(() => zwaveApi.pingNode(entry, n.node_id), `Ping of ${name} failed`);
        if (r) (r.responded ? toast.success : toast.danger)(r.responded ? `${name} responded` : `${name} did not respond`);
        void refresh();
        return;
      }
      case "refresh":
        await attempt(() => zwaveApi.refreshNode(entry, n.node_id), `Could not re-interview ${name}`, `Re-interviewing ${name}…`);
        void refresh();
        return;
      case "heal": {
        const r = await attempt(() => zwaveApi.healNode(entry, n.node_id), `Route rebuild of ${name} failed`);
        if (r) (r.success ? toast.success : toast.danger)(r.success ? `Routes of ${name} rebuilt` : `Route rebuild of ${name} failed`);
        return;
      }
      case "remove_failed": {
        const ok = await confirm({
          title: `Remove ${name}?`,
          body: "Removes a dead node from the controller without excluding it. Only works if the controller also considers it failed. Its entities are removed.",
          confirmLabel: "Remove node",
        });
        if (!ok) return;
        await attempt(() => zwaveApi.removeFailed(entry, n.node_id), `Could not remove ${name}`, `${name} removed`);
        void refresh();
        return;
      }
    }
  }

  async function saveRename(): Promise<void> {
    const n = renameNode();
    if (!n) return;
    const ok = await attempt(() => zwaveApi.renameNode(entry, n.node_id, renameName(), renameLocation()), "Could not rename the node", "Node renamed");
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
              <Icon icon={ArrowLeft} size={16} />
              Integrations
            </Button>
            <Button variant="secondary" isDisabled={!connected() || inclusion().state !== "idle"} onPress={() => removeOpen.set(true)}>
              <Icon icon={Minus} size={16} />
              Remove device
            </Button>
            <Button variant="primary" isDisabled={!connected() || inclusion().state === "excluding"} onPress={() => addOpen.set(true)}>
              <Icon icon={Plus} size={16} />
              Add device
            </Button>
          </div>
        }
      />
      <Switch>
        <Match when={loadState() === "error"}>
          <LoadError message={error() ?? ""} onRetry={() => void refresh()} />
        </Match>
        <Match when={loadState() === "loading"}>
          <Loading label="Loading Z-Wave network…" />
        </Match>
      </Switch>
      <Show when={loadState() === "ok"}>
        <div class="flex flex-col gap-6">
          {() =>
            !connected() ? (
              <Alert status="danger">
                <Alert.Indicator />
                <Alert.Content>
                  <Alert.Title>Not connected to zwave-js-server</Alert.Title>
                  <Alert.Description>{status()?.error ?? "Reconnecting…"}</Alert.Description>
                </Alert.Content>
                <Button size="sm" variant="secondary" onPress={() => void zwaveApi.reconnect(entry).then(refresh)}>
                  Retry now
                </Button>
              </Alert>
            ) : null
          }
          <ControllerCard status={status} onHeal={() => void heal()} />
          {() =>
            nodes().length ? (
              <NodeTable nodes={nodes} onAction={(n, k) => void onAction(n, k)} />
            ) : (
              <Empty icon={Radio} title="No nodes" description="Add a device to include it in the Z-Wave network." />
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
          <Modal.Heading>Rename node {renameNode()?.node_id}</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col gap-4">
          <TextField variant={FIELD} label="Name" value={renameName} autoFocus description="Stored on the device (Node Naming CC) when supported." />
          <TextField variant={FIELD} label="Location" value={renameLocation} />
        </Modal.Body>
        <Modal.Footer>
          <Button variant="tertiary" slot="close">
            Cancel
          </Button>
          <Button variant="primary" onPress={() => void saveRename()}>
            Save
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
              <h2 class="text-lg font-semibold text-foreground">Controller</h2>
              <Chip size="sm" variant="soft" color={s()?.connected ? "success" : "danger"}>
                {s()?.connected ? "Connected" : "Disconnected"}
              </Chip>
              {s()?.inclusion.state === "including" && (
                <Chip size="sm" variant="soft" color="accent">
                  Inclusion running
                </Chip>
              )}
              {s()?.inclusion.state === "excluding" && (
                <Chip size="sm" variant="soft" color="warning">
                  Exclusion running
                </Chip>
              )}
            </div>
            <p class="text-sm text-muted">
              Home ID <span class="font-mono">{s()?.controller.home_id ?? "–"}</span>
              {s()?.server.server_version ? ` · server ${s()?.server.server_version}` : ""}
              {s()?.server.driver_version ? ` · driver ${s()?.server.driver_version}` : ""}
              {s()?.server.schema ? ` · schema ${s()?.server.schema}` : ""}
            </p>
          </div>
        </div>
        <Button variant="secondary" size="sm" isDisabled={!s()?.connected} onPress={() => props.onHeal()}>
          <Icon icon={Route} size={14} />
          {s()?.heal.active ? `Stop rebuild (${healDone()}/${healTotal()})` : "Rebuild routes"}
        </Button>
      </div>
      <dl class="mt-4 grid grid-cols-2 gap-x-6 gap-y-3 text-sm sm:grid-cols-4">
        <div>
          <dt class="text-xs text-muted">Controller node</dt>
          <dd class="font-medium text-foreground">{s()?.controller.own_node_id ?? "–"}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">SDK / firmware</dt>
          <dd class="font-medium text-foreground">
            {s()?.controller.sdk_version ?? "–"} / {s()?.controller.firmware_version ?? "–"}
          </dd>
        </div>
        <div>
          <dt class="text-xs text-muted">Nodes</dt>
          <dd class="font-medium text-foreground">{(s()?.nodes ?? []).filter((n) => !n.is_controller).length}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">Dead</dt>
          <dd class="font-medium text-foreground">{(s()?.nodes ?? []).filter((n) => n.status === "dead").length}</dd>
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
        <Table.Content aria-label="Z-Wave nodes" class="min-w-[880px]">
          <Table.Header>
            <Table.Column id="id" class="w-16">
              Node
            </Table.Column>
            <Table.Column isRowHeader id="name">
              Device
            </Table.Column>
            <Table.Column id="status">Status</Table.Column>
            <Table.Column id="security">Security</Table.Column>
            <Table.Column id="interview">Interview</Table.Column>
            <Table.Column id="fw">Firmware</Table.Column>
            <Table.Column id="actions" class="w-12">
              <span class="sr-only">Actions</span>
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
                      {label(n) || n.device_class || "Unknown device"}
                      {n.entities.length ? ` · ${n.entities.length} ${n.entities.length === 1 ? "entity" : "entities"}` : ""}
                    </p>
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <Chip size="sm" variant="soft" color={STATUS_COLOR[n.status] ?? "default"}>
                    {n.status.charAt(0).toUpperCase() + n.status.slice(1)}
                  </Chip>
                </Table.Cell>
                <Table.Cell>
                  {n.is_controller ? (
                    <span class="text-muted">–</span>
                  ) : (
                    <span class={["flex items-center gap-1", n.security === "None" ? "text-warning" : "text-foreground"]}>
                      {n.security === "None" && <Icon icon={ShieldAlert} size={14} />}
                      {n.security ?? "Unknown"}
                    </span>
                  )}
                </Table.Cell>
                <Table.Cell>
                  {n.ready ? (
                    <span class="flex items-center gap-1 text-success">
                      <Icon icon={CircleCheck} size={14} />
                      Complete
                    </span>
                  ) : (
                    <Chip size="sm" variant="soft" color="accent">
                      {n.interview_stage || "Pending"}
                    </Chip>
                  )}
                </Table.Cell>
                <Table.Cell>
                  <span class="font-mono text-muted">{n.firmware_version || "–"}</span>
                </Table.Cell>
                <Table.Cell>
                  {n.is_controller ? null : (
                    <Dropdown>
                      <Tip label="Device actions">
                        <Button size="sm" variant="ghost" isIconOnly aria-label={`Actions for ${n.name}`}>
                          <Icon icon={EllipsisVertical} size={16} />
                        </Button>
                      </Tip>
                      <Dropdown.Menu aria-label="Node actions" onAction={(key: string | number) => props.onAction(n, String(key))}>
                        <Dropdown.Item id="config" textValue="Configure">
                          Configuration parameters
                        </Dropdown.Item>
                        <Dropdown.Item id="rename" textValue="Rename">
                          Rename
                        </Dropdown.Item>
                        <Dropdown.Item id="ping" textValue="Ping">
                          Ping
                        </Dropdown.Item>
                        <Dropdown.Item id="refresh" textValue="Re-interview">
                          Re-interview
                        </Dropdown.Item>
                        <Dropdown.Item id="heal" textValue="Rebuild routes">
                          Rebuild routes
                        </Dropdown.Item>
                        <Dropdown.Item id="remove_failed" textValue="Remove failed node" variant="danger" isDisabled={n.status !== "dead"}>
                          Remove failed node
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

const STRATEGIES: { value: ZwaveStrategy; label: string; description: string }[] = [
  { value: "default", label: "Default (recommended)", description: "S2 when the device supports it, else S0 for locks, else no encryption." },
  { value: "s2", label: "Security S2", description: "Fail unless the device supports S2." },
  { value: "s0", label: "Security S0 (legacy)", description: "Older secure devices; slower and chattier than S2." },
  { value: "insecure", label: "No encryption", description: "For devices that misbehave with security." },
];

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
    starting.set(true);
    await attempt(() => zwaveApi.beginInclusion(props.entry, (strategy() ?? "default") as ZwaveStrategy), "Could not start inclusion");
    starting.set(false);
    await props.refresh();
  }
  async function stop(): Promise<void> {
    await attempt(() => zwaveApi.stopInclusion(props.entry), "Could not stop inclusion");
    await props.refresh();
  }
  async function grant(): Promise<void> {
    const i = inc();
    if (i.state !== "grant_security_classes") return;
    sending.set(true);
    await attempt(() => zwaveApi.grant(props.entry, granted().map(Number), i.client_side_auth), "Could not grant security classes");
    sending.set(false);
    await props.refresh();
  }
  async function sendPin(): Promise<void> {
    sending.set(true);
    await attempt(() => zwaveApi.validateDsk(props.entry, pin().trim()), "PIN rejected");
    sending.set(false);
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
        <Modal.Heading>Add Z-Wave device</Modal.Heading>
      </Modal.Header>
      <Modal.Body class="flex flex-col gap-4">
        <Switch>
          <Match when={view() === "choose"}>
            <RadioGroup variant={FIELD} label="Security" value={strategy} items={STRATEGIES} />
          </Match>
          <Match when={view() === "waiting"}>
            <div class="flex items-center gap-3">
              <Spinner size="sm" />
              <div>
                <p class="font-medium text-foreground">Inclusion mode is on</p>
                <p class="text-sm text-muted">
                  Put the device in inclusion (pairing) mode now, usually a button press or triple-click. It times out after a minute.
                </p>
              </div>
            </div>
          </Match>
          <Match when={view() === "working"}>
            <div class="flex items-center gap-3">
              <Spinner size="sm" />
              <p class="text-sm text-muted">{inc().state === "securing" ? "Exchanging security keys…" : "Device found, adding it to the network…"}</p>
            </div>
          </Match>
          <Match when={view() === "grant_security_classes"}>
            <p class="text-sm text-muted">The device asks for these security classes. Grant the highest it supports unless it misbehaves.</p>
            <CheckboxGroup variant={FIELD} label="Grant" items={grantItems()} value={() => granted()} onChange={(v: string[]) => granted.set(v)} />
          </Match>
          <Match when={view() === "validate_dsk"}>
            <div class="flex items-start gap-3">
              <Icon icon={KeyRound} size={20} class="mt-0.5 shrink-0 text-accent" />
              <p class="text-sm text-muted">Enter the first five digits of the device's DSK (the underlined PIN on the label or QR sticker).</p>
            </div>
            <div class="flex items-end gap-2">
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
                    <span class="font-medium">Node {i.node_id} added</span>
                  </div>
                  <p class="text-sm text-muted">
                    The interview continues in the background; entities appear when it completes. Battery devices may need a wake-up.
                  </p>
                  {i.low_security && (
                    <Alert status="warning">
                      <Alert.Indicator />
                      <Alert.Content>
                        <Alert.Title>Added with lower security than requested</Alert.Title>
                        <Alert.Description>{i.low_security_reason ?? "Security bootstrapping failed."}</Alert.Description>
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
                <Alert.Title>Inclusion failed</Alert.Title>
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
              Cancel
            </Button>
            <Button variant="primary" isPending={starting()} onPress={() => void start()}>
              Start inclusion
            </Button>
          </Match>
          <Match when={view() === "waiting" || view() === "working"}>
            <Button variant="secondary" onPress={() => void stop()}>
              Cancel inclusion
            </Button>
          </Match>
          <Match when={view() === "grant_security_classes"}>
            <Button variant="tertiary" onPress={() => void stop()}>
              Cancel
            </Button>
            <Button variant="primary" isPending={sending()} onPress={() => void grant()}>
              Grant
            </Button>
          </Match>
          <Match when={view() === "validate_dsk"}>
            <Button variant="tertiary" onPress={() => void stop()}>
              Cancel
            </Button>
            <Button variant="primary" isPending={sending()} isDisabled={!/^\d{5}$/.test(pin().trim())} onPress={() => void sendPin()}>
              Submit PIN
            </Button>
          </Match>
          <Match when={view() === "added" || view() === "failed"}>
            <Button variant="tertiary" onPress={() => void again()}>
              Add another
            </Button>
            <Button variant="primary" slot="close">
              Done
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
        void attempt(() => zwaveApi.beginExclusion(props.entry), "Could not start exclusion").then(props.refresh);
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
        <Modal.Heading>Remove Z-Wave device</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        {() => {
          const i = inc();
          if (i.state === "removed")
            return (
              <div class="flex items-center gap-2 text-success">
                <Icon icon={CircleCheck} size={20} />
                <span class="font-medium">Node {i.node_id} removed</span>
              </div>
            );
          return (
            <div class="flex items-center gap-3">
              <Spinner size="sm" />
              <p class="text-sm text-muted">Exclusion mode is on. Put the device in exclusion mode (usually the same button sequence as pairing).</p>
            </div>
          );
        }}
      </Modal.Body>
      <Modal.Footer>
        <Button variant="secondary" slot="close">
          {inc().state === "removed" ? "Done" : "Cancel"}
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
        <Modal.Heading>Configuration · {props.node()?.name ?? ""}</Modal.Heading>
      </Modal.Header>
      <Modal.Body class="flex flex-col gap-3">
        {() =>
          asleep() ? (
            <Alert status="warning">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Description>The device is asleep: changes are queued and applied when it wakes up.</Alert.Description>
              </Alert.Content>
            </Alert>
          ) : null
        }
        {() => {
          if (error()) return <LoadError message={error() ?? ""} onRetry={() => void load()} />;
          const list = params();
          if (!list) return <Loading label="Loading parameters…" />;
          if (!list.length) return <p class="text-sm text-muted">This device has no configuration parameters (or its interview is not complete).</p>;
          return (
            <For each={() => params() ?? []} by={(p) => p.key}>
              {(p) => <ParamRow param={p} entry={props.entry} nodeId={props.node()?.node_id ?? 0} onSaved={() => void load()} />}
            </For>
          );
        }}
      </Modal.Body>
      <Modal.Footer>
        <Button variant="secondary" slot="close">
          Close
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
    saving.set(true);
    const ok = await attempt(
      () => zwaveApi.setConfig(props.entry, props.nodeId, p().parameter, p().bitmask, Number(value())),
      `Could not set ${p().label}`,
      `${p().label} set`,
    );
    saving.set(false);
    if (ok !== undefined) props.onSaved();
  }
  const range = () => {
    const parts = [];
    if (p().min !== null && p().max !== null) parts.push(`${p().min}–${p().max}`);
    if (p().unit) parts.push(p().unit);
    if (p().default !== null && p().default !== undefined) parts.push(`default ${String(p().default)}`);
    return parts.join(" · ");
  };
  return (
    <div class="flex flex-col gap-2 rounded-xl border border-separator p-3 sm:flex-row sm:items-end">
      <div class="min-w-0 flex-1">
        <p class="text-sm font-medium text-foreground">
          <span class="mr-1 font-mono text-xs text-muted">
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
          Set
        </Button>
      </div>
    </div>
  );
}
