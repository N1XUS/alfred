// Matter panel for one config entry (python-matter-server): fabric / server info, Thread networks, node list,
// "Add Matter device" (paste the pairing code or read the QR from a photo), share (open commissioning window
// with QR + manual code), re-interview, ping and remove.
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
import { navigate } from "../router.ts";
import { Tip } from "../components/Tip.tsx";

/** Accept "MT:…" QR payloads and 11/21-digit manual codes (dashes / spaces ignored). */
export function validPairingCode(raw: string): boolean {
  const s = raw.trim();
  if (s.toUpperCase().startsWith("MT:")) return s.length > 10;
  const d = s.replace(/[\s-]/g, "");
  return /^\d{11}$/.test(d) || /^\d{21}$/.test(d);
}

const NETWORK_LABEL: Record<string, string> = { wifi: "Wi-Fi", thread: "Thread", ethernet: "Ethernet" };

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
  clientEffect(() => {
    void refresh();
    const id = setInterval(() => void refresh(), 10000);
    return () => clearInterval(id);
  });

  const nodes = computed(() => [...(status()?.nodes ?? [])].sort((a, b) => a.node_id - b.node_id));
  const loadState = computed(() => (status() ? "ok" : error() ? "error" : "loading"));
  const connected = computed(() => !!status()?.connected);

  const addOpen = signal(false);
  const shareOpen = signal(false);
  const share = signal<MatterShare | null>(null);
  const shareBusy = signal<number | null>(null);

  async function onAction(n: MatterNode, key: string): Promise<void> {
    switch (key) {
      case "share": {
        shareBusy.set(n.node_id);
        const r = await attempt(() => matterApi.share(entry, n.node_id), `Could not open the commissioning window of ${n.name}`);
        shareBusy.set(null);
        if (r) {
          share.set(r);
          shareOpen.set(true);
        }
        return;
      }
      case "interview":
        await attempt(() => matterApi.interview(entry, n.node_id), `Interview of ${n.name} failed`, `${n.name} re-interviewed`);
        void refresh();
        return;
      case "ping": {
        const r = await attempt(() => matterApi.ping(entry, n.node_id), `Ping of ${n.name} failed`);
        if (r) {
          const ok = Object.values(r).some(Boolean);
          (ok ? toast.success : toast.danger)(ok ? `${n.name} responded` : `${n.name} did not respond`, {
            description: Object.entries(r)
              .map(([ip, up]) => `${ip}: ${up ? "ok" : "no answer"}`)
              .join(", "),
          });
        }
        return;
      }
      case "remove": {
        const ok = await confirm({
          title: `Remove ${n.name}?`,
          body: "Alfred's fabric is removed from the device and its entities are deleted. Other controllers it is shared with keep working. To add it again, factory-reset it or share it from another controller.",
          confirmLabel: "Remove",
        });
        if (!ok) return;
        await attempt(() => matterApi.remove(entry, n.node_id), `Could not remove ${n.name}`, `${n.name} removed`);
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
              <Icon icon={ArrowLeft} size={16} />
              Integrations
            </Button>
            <Button variant="primary" isDisabled={!connected()} onPress={() => addOpen.set(true)}>
              <Icon icon={Plus} size={16} />
              Add Matter device
            </Button>
          </div>
        }
      />
      <Switch>
        <Match when={loadState() === "error"}>
          <LoadError message={error() ?? ""} onRetry={() => void refresh()} />
        </Match>
        <Match when={loadState() === "loading"}>
          <Loading label="Loading Matter fabric…" />
        </Match>
      </Switch>
      <Show when={loadState() === "ok"}>
        <div class="flex flex-col gap-6">
          {() =>
            !connected() ? (
              <Alert status="danger">
                <Alert.Indicator />
                <Alert.Content>
                  <Alert.Title>Not connected to the Matter server</Alert.Title>
                  <Alert.Description>{status()?.error ?? "Reconnecting…"}</Alert.Description>
                </Alert.Content>
                <Button size="sm" variant="secondary" onPress={() => void matterApi.reconnect(entry).then(refresh)}>
                  Retry now
                </Button>
              </Alert>
            ) : null
          }
          <ServerCard status={status} />
          {() =>
            nodes().length ? (
              <NodeTable nodes={nodes} busy={shareBusy} onAction={(n, k) => void onAction(n, k)} />
            ) : (
              <Empty icon={Waypoints} title="No Matter devices" description="Commission a device with its pairing code, or share one from another controller (Apple Home, Google Home, …)." />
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
          <Modal.Heading>Share with another controller</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col items-center gap-4">
          {() => {
            const s = share();
            if (!s) return null;
            return (
              <>
                {s.setup_qr_code ? (
                  <div class="rounded-xl bg-white p-3">
                    <QRCode value={s.setup_qr_code} size={180} aria-label="Matter pairing QR code" />
                  </div>
                ) : null}
                <div class="text-center">
                  <p class="text-xs uppercase tracking-wide text-muted">Manual pairing code</p>
                  <p class="font-mono text-2xl font-semibold tracking-wider tabular-nums">{fmtManual(s.setup_manual_code)}</p>
                </div>
                <p class="text-center text-sm text-muted">
                  The commissioning window is open for about 3 minutes. In the other app choose "Add device" → "Matter" and scan or type the code.
                </p>
              </>
            );
          }}
        </Modal.Body>
        <Modal.Footer>
          <Button
            variant="tertiary"
            onPress={() => {
              const c = share()?.setup_manual_code;
              if (c) void navigator.clipboard.writeText(c).then(() => toast.success("Code copied"));
            }}
          >
            Copy code
          </Button>
          <Button variant="primary" slot="close">
            Done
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
            <h2 class="text-lg font-semibold text-foreground">Matter server</h2>
            <Chip size="sm" variant="soft" color={s()?.connected ? "success" : "danger"}>
              {s()?.connected ? "Connected" : "Disconnected"}
            </Chip>
          </div>
          <p class="text-sm text-muted">
            Fabric <span class="font-mono">{s()?.server.compressed_fabric_id ?? "–"}</span>
            {s()?.server.sdk_version ? ` · SDK ${s()?.server.sdk_version}` : ""}
            {s()?.server.schema_version ? ` · schema ${s()?.server.schema_version}` : ""}
          </p>
        </div>
      </div>
      <dl class="mt-4 grid grid-cols-2 gap-x-6 gap-y-3 text-sm sm:grid-cols-4">
        <div>
          <dt class="text-xs text-muted">Devices</dt>
          <dd class="font-medium text-foreground">{s()?.nodes.length ?? 0}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">Bluetooth commissioning</dt>
          <dd class="font-medium text-foreground">{s()?.server.bluetooth_enabled ? "Enabled" : "Off"}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">Wi-Fi credentials</dt>
          <dd class="font-medium text-foreground">{s()?.server.wifi_credentials_set ? "Set" : "Not set"}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">Thread dataset</dt>
          <dd class="font-medium text-foreground">{s()?.server.thread_credentials_set ? "Set" : "Not set"}</dd>
        </div>
      </dl>
      {() => {
        const nets = s()?.thread.networks ?? [];
        if (!nets.length) return null;
        return (
          <div class="mt-4 flex flex-col gap-2">
            <p class="flex items-center gap-1.5 text-xs font-medium uppercase tracking-wide text-muted">
              <Icon icon={Network} size={14} />
              Thread networks
            </p>
            {nets.map((n) => (
              <div class="flex flex-wrap gap-x-4 gap-y-1 rounded-lg bg-surface-secondary px-3 py-2 text-sm">
                <span class="font-medium text-foreground">{n.network_name ?? "Unnamed"}</span>
                <span class="text-muted">channel {n.channel ?? "–"}</span>
                <span class="text-muted">PAN {n.pan_id !== null ? `0x${n.pan_id.toString(16).padStart(4, "0")}` : "–"}</span>
                <span class="font-mono text-muted">{n.ext_pan_id ?? ""}</span>
                <span class="text-muted">
                  {n.nodes} {n.nodes === 1 ? "device" : "devices"} · {n.routers} {n.routers === 1 ? "router" : "routers"}
                </span>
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
        <Table.Content aria-label="Matter devices" class="min-w-[820px]">
          <Table.Header>
            <Table.Column id="id" class="w-16">
              Node
            </Table.Column>
            <Table.Column isRowHeader id="name">
              Device
            </Table.Column>
            <Table.Column id="status">Status</Table.Column>
            <Table.Column id="network">Network</Table.Column>
            <Table.Column id="fw">Firmware</Table.Column>
            <Table.Column id="actions" class="w-12">
              <span class="sr-only">Actions</span>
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
                      {[n.vendor, n.product].filter(Boolean).join(" ") || "Unknown device"}
                      {n.device_types.length ? ` · ${n.device_types.join(", ")}` : ""}
                    </p>
                    {n.is_bridge && n.bridged.length ? (
                      <p class="truncate text-xs text-muted">
                        Bridge: {n.bridged.map((b) => `${b.name}${b.reachable === false ? " (unreachable)" : ""}`).join(", ")}
                      </p>
                    ) : null}
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <Chip size="sm" variant="soft" color={n.available ? "success" : "danger"}>
                    {n.available ? "Online" : "Offline"}
                  </Chip>
                </Table.Cell>
                <Table.Cell>
                  <div class="min-w-0 text-sm">
                    <p class="text-foreground">{NETWORK_LABEL[n.network_type ?? ""] ?? n.network_type ?? "–"}</p>
                    {n.thread ? (
                      <p class="truncate text-xs text-muted">
                        {[n.thread.role, n.thread.network_name, n.thread.channel !== null ? `ch ${n.thread.channel}` : null].filter(Boolean).join(" · ")}
                      </p>
                    ) : null}
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <span class="font-mono text-muted">{n.sw_version ?? "–"}</span>
                </Table.Cell>
                <Table.Cell>
                  <Dropdown>
                    <Tip label="Device actions">
                      <Button size="sm" variant="ghost" isIconOnly aria-label={`Actions for ${n.name}`} isPending={props.busy() === n.node_id}>
                        <Icon icon={EllipsisVertical} size={16} />
                      </Button>
                    </Tip>
                    <Dropdown.Menu aria-label="Device actions" onAction={(key: string | number) => props.onAction(n, String(key))}>
                      <Dropdown.Item id="share" textValue="Share">
                        Share with another controller
                      </Dropdown.Item>
                      <Dropdown.Item id="interview" textValue="Re-interview">
                        Re-interview
                      </Dropdown.Item>
                      <Dropdown.Item id="ping" textValue="Ping">
                        Ping
                      </Dropdown.Item>
                      <Dropdown.Item id="remove" textValue="Remove" variant="danger">
                        Remove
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
    try {
      const v = await decodeQrImage(file);
      if (!v) toast.danger("No QR code found in the image");
      else code.set(v);
    } catch (e) {
      toast.danger("Could not read the QR code", { description: errorMessage(e) });
    }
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
        <Modal.Heading>Add Matter device</Modal.Heading>
      </Modal.Header>
      <Modal.Body class="flex flex-col gap-4">
        <Switch>
          <Match when={phase() === "input"}>
            <p class="text-sm text-muted">
              Use the QR code or 11-digit code on the device or its box. For a device already in another ecosystem, use that app's "Share" / "Turn on pairing mode" and
              paste the code it shows.
            </p>
            <div class="flex items-end gap-2">
              <TextField variant={FIELD} label="Pairing code" value={code} placeholder="MT:Y.K9042C00KA0648G00 or 3497-011-2332" autoFocus class="min-w-0 flex-1" />
              <label class="inline-flex shrink-0 cursor-pointer items-center gap-1.5 whitespace-nowrap rounded-lg px-3 py-2 text-sm font-medium text-accent hover:bg-surface-secondary focus-within:ring-2 focus-within:ring-focus">
                <input type="file" accept="image/*" class="sr-only" onChange={(e) => void onImage(e.currentTarget)} />
                <Icon icon={ImageUp} size={16} />
                QR photo
              </label>
            </div>
            <Toggle
              isSelected={useBle}
              isDisabled={!bleAvailable()}
              label="New device (pair over Bluetooth)"
            />
            <p class="-mt-2 text-xs text-muted">
              {bleAvailable()
                ? "Bluetooth: for a factory-new device. Off: the device is already on the network (shared from another controller)."
                : "The Matter server runs without Bluetooth, so only devices already on the network (shared from another controller) can be added."}
            </p>
          </Match>
          <Match when={phase() === "working"}>
            <div class="flex items-center gap-3">
              <Spinner size="sm" />
              <p class="text-sm text-muted">Commissioning… this can take up to two minutes. Keep the device powered and close by.</p>
            </div>
          </Match>
          <Match when={phase() === "done"}>
            <div class="flex items-center gap-2 text-success">
              <Icon icon={CircleCheck} size={20} />
              <span class="font-medium">Device added{added() !== null ? ` as node ${added()}` : ""}</span>
            </div>
          </Match>
          <Match when={phase() === "failed"}>
            <Alert status="danger">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>Commissioning failed</Alert.Title>
                <Alert.Description>{failure()}</Alert.Description>
              </Alert.Content>
            </Alert>
            <p class="text-sm text-muted">
              Check that the code is current (shared codes expire after a few minutes), the device and this hub are on the same network with IPv6 enabled, and the
              Matter server runs with host networking.
            </p>
          </Match>
        </Switch>
      </Modal.Body>
      <Modal.Footer>
        <Switch>
          <Match when={phase() === "input"}>
            <Button variant="tertiary" slot="close">
              Cancel
            </Button>
            <Button variant="primary" isDisabled={!validPairingCode(code())} onPress={() => void commission()}>
              Add device
            </Button>
          </Match>
          <Match when={phase() === "failed"}>
            <Button variant="tertiary" slot="close">
              Close
            </Button>
            <Button variant="primary" onPress={() => phase.set("input")}>
              Try again
            </Button>
          </Match>
          <Match when={phase() === "done"}>
            <Button variant="primary" slot="close">
              Done
            </Button>
          </Match>
        </Switch>
      </Modal.Footer>
    </Modal.Content>
  );
}
