// Zigbee2MQTT: bridge status + pairing, device table with per-device actions (rename, reconfigure, interview, OTA,
// remove) and an on-demand network map. Live: re-fetches on every `zigbee2mqtt_updated` WebSocket event.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, Match, Show, Switch } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { AlertDialog } from "@rivetjs/ui/alert-dialog";
import { Button } from "@rivetjs/ui/button";
import { Checkbox } from "@rivetjs/ui/checkbox";
import { Chip } from "@rivetjs/ui/chip";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { Modal } from "@rivetjs/ui/modal";
import { ProgressBar } from "@rivetjs/ui/progress-bar";
import { SearchField } from "@rivetjs/ui/search-field";
import { Table } from "@rivetjs/ui/table";
import { Tabs } from "@rivetjs/ui/tabs";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { BatteryLow, BatteryMedium, BatteryFull, EllipsisVertical, ExternalLink, PencilLine, Plus, Radio, RadioTower, SearchX, Square } from "lucide";
import { attempt } from "../api/store.ts";
import { connection, subscribeEvents } from "../api/ws.ts";
import { PERMIT_JOIN_MAX, refreshZigbee, zigbeeApi, zigbeeError, zigbeeStatus, type Z2mBridge, type Z2mDevice } from "../api/zigbee.ts";
import { Empty, FIELD, FIELD_CLASS, LoadError, Loading, PageHeader, Panel } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { ZigbeeNetworkMap } from "../components/ZigbeeNetworkMap.tsx";
import { startPairing, ZigbeePairingDialog } from "../components/ZigbeePairing.tsx";
import { now, relativeTime } from "../lib/format.ts";
import { navigate } from "../router.ts";
import { Tip } from "../components/Tip.tsx";

interface Row {
  id: string;
  name: string;
  model: string;
  vendor: string;
  description: string;
  type: string;
  lqi: number | null;
  battery: number | null;
  lastSeen: string | null;
  lastSeenLabel: string;
  interview: string;
  updateState: string | null;
  updateProgress: number | null;
  availability: "online" | "offline" | null;
  supported: boolean;
  disabled: boolean;
  frontendUrl: string | null;
}

function toRow(d: Z2mDevice): Row {
  return {
    id: d.ieee_address,
    name: d.friendly_name,
    model: d.model ?? d.model_id ?? "",
    vendor: d.vendor ?? d.manufacturer ?? "",
    description: d.description ?? "",
    type: d.type,
    lqi: d.lqi,
    battery: d.battery,
    lastSeen: d.last_seen,
    lastSeenLabel: d.last_seen ? relativeTime(d.last_seen) : "–",
    interview: d.interview_state,
    updateState: d.update?.state ?? null,
    updateProgress: d.update?.progress ?? null,
    availability: d.availability,
    supported: d.supported,
    disabled: d.disabled,
    frontendUrl: d.frontend_url,
  };
}

function fmtCountdown(s: number): string {
  const m = Math.floor(s / 60);
  return `${m}:${String(s % 60).padStart(2, "0")}`;
}

function hex16(n: number | null | undefined): string {
  return n === null || n === undefined ? "–" : `0x${n.toString(16).padStart(4, "0")}`;
}

export function Zigbee(_props: Record<string, never> = {}) {
  // ---------- data + live refresh ----------
  clientEffect(() => {
    void refreshZigbee();
  });
  clientEffect(() => {
    if (connection() !== "connected") return;
    void refreshZigbee();
    return subscribeEvents("zigbee2mqtt_updated", () => void refreshZigbee());
  });

  const bridge = computed(() => zigbeeStatus()?.bridge ?? null);
  const bridgeOnline = computed(() => bridge()?.state === "online");

  // ---------- permit-join countdown (ticks only while pairing is open) ----------
  const tick = signal(0);
  const permitEnd = computed(() => (bridge()?.permit_join ? (bridge()?.permit_join_end ?? null) : null));
  clientEffect(() => {
    const end = permitEnd();
    if (!end) return;
    tick.set(Date.now());
    const id = setInterval(() => tick.set(Date.now()), 1000);
    return () => clearInterval(id);
  });
  const remaining = computed(() => {
    const end = permitEnd();
    const t = tick();
    return end && t ? Math.max(0, Math.ceil((end - t) / 1000)) : 0;
  });

  // ---------- table ----------
  const query = signal("");
  const rows = computed<Row[]>(() => {
    now();
    return (zigbeeStatus()?.devices ?? []).map(toRow);
  });
  const filtered = computed(() => {
    const q = query().trim().toLowerCase();
    const list = q
      ? rows().filter((r) => [r.name, r.id, r.model, r.vendor, r.description].some((v) => v.toLowerCase().includes(q)))
      : rows();
    return [...list].sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }));
  });

  // Coarse view switches: computed booleans so a data refresh does not re-create the table / dialogs subtree.
  const configured = computed(() => !!zigbeeStatus()?.configured);
  const loadState = computed(() => {
    const st = zigbeeStatus();
    if (!st) return zigbeeError() ? "error" : "loading";
    return st.configured ? "ok" : "unconfigured";
  });
  const mqttDown = computed(() => zigbeeStatus()?.mqtt_connected === false);
  const listView = computed(() => (!rows().length ? "empty" : !filtered().length ? "nomatch" : "table"));

  // ---------- pairing ----------
  const pairOpen = signal(false);
  async function openPairing(): Promise<void> {
    pairOpen.set(true);
    await startPairing();
  }
  const permitBusy = signal(false);
  async function permit(duration: number): Promise<void> {
    permitBusy.set(true);
    await attempt(() => zigbeeApi.permitJoin(duration), duration ? "Could not start pairing" : "Could not stop pairing", duration ? undefined : "Pairing stopped");
    await refreshZigbee();
    permitBusy.set(false);
  }

  // ---------- per-device actions ----------
  const renameOpen = signal(false);
  const renameTarget = signal<Row | null>(null);
  const renameName = signal("");
  const renameEntities = signal(true);
  const renameBusy = signal(false);

  const removeOpen = signal(false);
  const removeTarget = signal<Row | null>(null);
  const removeForce = signal(false);
  const removeBusy = signal(false);

  async function rename(): Promise<void> {
    const t = renameTarget();
    const name = renameName().trim();
    if (!t || !name) return;
    renameBusy.set(true);
    const ok = await attempt(() => zigbeeApi.rename(t.name, name, renameEntities()), `Could not rename ${t.name}`, `Renamed to ${name}`);
    renameBusy.set(false);
    if (ok !== undefined) {
      renameOpen.set(false);
      void refreshZigbee();
    }
  }

  async function remove(): Promise<void> {
    const t = removeTarget();
    if (!t) return;
    removeBusy.set(true);
    const ok = await attempt(() => zigbeeApi.remove(t.name, removeForce()), `Could not remove ${t.name}`, `${t.name} removed`);
    removeBusy.set(false);
    if (ok !== undefined) {
      removeOpen.set(false);
      void refreshZigbee();
    }
  }

  async function onAction(row: Row, key: string): Promise<void> {
    switch (key) {
      case "rename":
        renameTarget.set(row);
        renameName.set(row.name);
        renameEntities.set(true);
        renameOpen.set(true);
        return;
      case "reconfigure":
        await attempt(() => zigbeeApi.reconfigure(row.name), `Could not reconfigure ${row.name}`, `${row.name} reconfigured`);
        return;
      case "interview":
        await attempt(() => zigbeeApi.interview(row.name), `Interview of ${row.name} failed`, `${row.name} interviewed`);
        void refreshZigbee();
        return;
      case "ota_check": {
        const r = await attempt(() => zigbeeApi.otaCheck(row.name), `Update check for ${row.name} failed`);
        if (r) {
          if (r.updateAvailable) toast.success(`Firmware update available for ${row.name}`);
          else toast(`${row.name} is up to date`);
          void refreshZigbee();
        }
        return;
      }
      case "ota_update": {
        const ok = await confirm({
          title: `Update ${row.name}?`,
          body: "The firmware is sent over Zigbee and can take 10-30 minutes. Keep the device powered and in range until it finishes.",
          confirmLabel: "Update firmware",
          danger: false,
        });
        if (!ok) return;
        await attempt(() => zigbeeApi.otaUpdate(row.name), `Could not start the update of ${row.name}`, `Updating ${row.name}…`);
        void refreshZigbee();
        return;
      }
      case "remove":
        removeTarget.set(row);
        removeForce.set(false);
        removeOpen.set(true);
        return;
      case "frontend":
        if (row.frontendUrl) window.open(row.frontendUrl, "_blank", "noopener");
        return;
    }
  }

  return (
    <div>
      <PageHeader
        title="Zigbee"
        subtitle="Zigbee2MQTT bridge, devices and network"
        actions={
          configured() ? (
            <Button variant="primary" onPress={() => void openPairing()} isDisabled={!bridgeOnline()}>
              <Icon icon={Plus} size={16} />
              Add device
            </Button>
          ) : null
        }
      />
      <Switch>
        <Match when={loadState() === "error"}>
          <LoadError message={zigbeeError() ?? ""} onRetry={() => void refreshZigbee()} />
        </Match>
        <Match when={loadState() === "loading"}>
          <Loading label="Loading Zigbee2MQTT…" />
        </Match>
        <Match when={loadState() === "unconfigured"}>
            <Empty
              icon={RadioTower}
              title="Zigbee2MQTT is not set up"
              description="Add the Zigbee2MQTT integration on the Integrations page. It uses your MQTT broker connection, so set up MQTT first."
              action={
                <Button variant="primary" onPress={() => navigate("/integrations")}>
                  Go to Integrations
                </Button>
              }
            />
        </Match>
      </Switch>
      <Show when={configured()}>
          <div class="flex flex-col gap-6">
            {mqttDown() && (
              <Alert status="warning">
                <Alert.Indicator />
                <Alert.Content>
                  <Alert.Title>MQTT broker disconnected</Alert.Title>
                  <Alert.Description>Alfred cannot reach the MQTT broker; bridge data may be stale.</Alert.Description>
                </Alert.Content>
              </Alert>
            )}
            <BridgeCard
              bridge={bridge}
              remaining={remaining()}
              busy={permitBusy()}
              onPermit={() => void permit(PERMIT_JOIN_MAX)}
              onStop={() => void permit(0)}
            />
            <Tabs class="w-full">
              <Tabs.List aria-label="Zigbee sections">
                <Tabs.Tab id="devices">Devices</Tabs.Tab>
                <Tabs.Tab id="map">Network map</Tabs.Tab>
              </Tabs.List>
              <Tabs.Panel id="devices" class="pt-4">
                <div class="mb-4 flex flex-wrap items-center justify-between gap-3">
                  <SearchField class={`w-full sm:max-w-sm ${FIELD_CLASS.searchField}`} value={query} aria-label="Search devices">
                    <SearchField.Group>
                      <SearchField.SearchIcon />
                      <SearchField.Input placeholder="Search name, model, vendor or IEEE…" />
                      <SearchField.ClearButton />
                    </SearchField.Group>
                  </SearchField>
                  <span class="text-sm text-muted">
                    {filtered().length} of {rows().length} devices
                  </span>
                </div>
                <Switch>
                  <Match when={listView() === "empty"}>
                    <Empty
                      icon={Radio}
                      title="No devices yet"
                      description="Start pairing and put a device in pairing mode to add it."
                      action={
                        <Button variant="primary" onPress={() => void openPairing()}>
                          <Icon icon={Plus} size={16} />
                          Add device
                        </Button>
                      }
                    />
                  </Match>
                  <Match when={listView() === "nomatch"}>
                    <Empty icon={SearchX} title="No devices match" description="Try a different search." />
                  </Match>
                  <Match when={listView() === "table"}>
                    <DeviceTable rows={filtered} onAction={(row, key) => void onAction(row, key)} />
                  </Match>
                </Switch>
              </Tabs.Panel>
              <Tabs.Panel id="map" class="pt-4">
                <ZigbeeNetworkMap />
              </Tabs.Panel>
            </Tabs>
          </div>
      </Show>

      <ZigbeePairingDialog open={pairOpen} remaining={() => remaining()} />

      <Modal.Content isOpen={renameOpen} size="sm" placement="center">
        <Modal.Header>
          <Modal.Icon class="bg-default text-foreground">
            <Icon icon={PencilLine} size={20} />
          </Modal.Icon>
          <Modal.Heading>Rename device</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col gap-4">
          <TextField variant={FIELD} label="Friendly name" value={renameName} isRequired autoFocus />
          <Checkbox
            variant={FIELD}
            isSelected={renameEntities}
            label="Also rename entities"
            description="Update the entity IDs and names in Alfred to match the new name."
          />
        </Modal.Body>
        <Modal.Footer>
          <Button variant="tertiary" slot="close">
            Cancel
          </Button>
          <Button variant="primary" isPending={renameBusy()} isDisabled={!renameName().trim() || renameName().trim() === renameTarget()?.name} onPress={() => void rename()}>
            Rename
          </Button>
        </Modal.Footer>
      </Modal.Content>

      <AlertDialog.Backdrop isOpen={removeOpen}>
        <AlertDialog.Container>
          <AlertDialog.Dialog class="sm:max-w-[440px]">
            <AlertDialog.Header>
              <AlertDialog.Icon status="danger" />
              <AlertDialog.Heading>Remove {removeTarget()?.name}?</AlertDialog.Heading>
            </AlertDialog.Header>
            <AlertDialog.Body class="flex flex-col gap-4">
              <p class="text-sm text-muted">The device leaves the network and its entities are removed. To add it again, pair it anew.</p>
              <Checkbox
                variant={FIELD}
                isSelected={removeForce}
                label="Force remove"
                description="Only delete it from Zigbee2MQTT's database, without asking the device to leave (use for dead devices)."
              />
            </AlertDialog.Body>
            <AlertDialog.Footer>
              <Button variant="tertiary" slot="close">
                Cancel
              </Button>
              <Button variant="danger" isPending={removeBusy()} onPress={() => void remove()}>
                Remove
              </Button>
            </AlertDialog.Footer>
          </AlertDialog.Dialog>
        </AlertDialog.Container>
      </AlertDialog.Backdrop>
    </div>
  );
}

function BridgeCard(props: { bridge: () => Z2mBridge | null; remaining: number; busy: boolean; onPermit: () => void; onStop: () => void }) {
  const b = () => props.bridge();
  return (
    <Panel>
      <div class="flex flex-wrap items-start justify-between gap-4">
        <div class="flex min-w-0 items-center gap-3">
          <div class="flex size-11 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-soft-foreground">
            <Icon icon={RadioTower} size={22} />
          </div>
          <div class="min-w-0">
            <div class="flex flex-wrap items-center gap-2">
              <h2 class="text-lg font-semibold text-foreground">Zigbee2MQTT bridge</h2>
              {() => {
                const s = b()?.state ?? "unknown";
                return (
                  <Chip size="sm" variant="soft" color={s === "online" ? "success" : s === "offline" ? "danger" : "default"}>
                    {s === "online" ? "Online" : s === "offline" ? "Offline" : "Unknown"}
                  </Chip>
                );
              }}
              {b()?.restart_required && (
                <Chip size="sm" variant="soft" color="warning">
                  Restart required
                </Chip>
              )}
            </div>
            <p class="text-sm text-muted">
              Base topic <span class="font-mono">{b()?.base_topic ?? "–"}</span>
              {b()?.version ? ` · v${b()?.version}` : ""}
              {b()?.commit ? ` (${b()?.commit})` : ""}
            </p>
          </div>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          {b()?.frontend_url && (
            <Button variant="secondary" size="sm" onPress={() => window.open(b()?.frontend_url ?? "", "_blank", "noopener")}>
              <Icon icon={ExternalLink} size={14} />
              Zigbee2MQTT frontend
            </Button>
          )}
          {() =>
            props.remaining > 0 ? (
              <>
                <span class="flex items-center gap-2 rounded-full bg-accent-soft px-3 py-1 text-sm font-medium text-accent-soft-foreground">
                  <Icon icon={Radio} size={14} />
                  Pairing · <span class="font-mono tabular-nums">{fmtCountdown(props.remaining)}</span>
                </span>
                <Button variant="secondary" size="sm" isPending={props.busy} onPress={() => props.onStop()}>
                  <Icon icon={Square} size={14} />
                  Stop
                </Button>
              </>
            ) : (
              <Button variant="secondary" size="sm" isPending={props.busy} isDisabled={b()?.state !== "online"} onPress={() => props.onPermit()}>
                <Icon icon={Radio} size={14} />
                Permit join
              </Button>
            )
          }
        </div>
      </div>
      <dl class="mt-4 grid grid-cols-2 gap-x-6 gap-y-3 text-sm sm:grid-cols-4">
        <div>
          <dt class="text-xs text-muted">Coordinator</dt>
          <dd class="font-medium text-foreground">{b()?.coordinator?.type ?? "–"}</dd>
        </div>
        <div class="min-w-0">
          <dt class="text-xs text-muted">IEEE address</dt>
          <dd class="truncate font-mono text-foreground">{b()?.coordinator?.ieee_address ?? "–"}</dd>
        </div>
        <div class="min-w-0">
          <dt class="text-xs text-muted">Firmware</dt>
          <dd class="truncate text-foreground">{b()?.coordinator?.revision ?? "–"}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">Channel / PAN ID</dt>
          <dd class="text-foreground">
            {b()?.network?.channel ?? "–"} / <span class="font-mono">{hex16(b()?.network?.pan_id)}</span>
          </dd>
        </div>
      </dl>
    </Panel>
  );
}

function lqiColor(lqi: number): string {
  if (lqi >= 150) return "text-success";
  if (lqi >= 80) return "text-warning";
  return "text-danger";
}

function DeviceTable(props: { rows: () => Row[]; onAction: (row: Row, key: string) => void }) {
  const items = computed(() => props.rows());
  // The table builds its collection while it is created: untracked, so a data refresh updates rows in place
  // instead of re-creating the parent subtree (which would also close an open row menu).
  return untrack(() => (
    <Table>
      <Table.ScrollContainer>
        <Table.Content aria-label="Zigbee devices" class="min-w-[960px]">
          <Table.Header>
            <Table.Column isRowHeader id="name">
              Device
            </Table.Column>
            <Table.Column id="type">Type</Table.Column>
            <Table.Column id="lqi">LQI</Table.Column>
            <Table.Column id="battery">Battery</Table.Column>
            <Table.Column id="seen">Last seen</Table.Column>
            <Table.Column id="status">Status</Table.Column>
            <Table.Column id="ota">Firmware</Table.Column>
            <Table.Column id="actions" class="w-12">
              <span class="sr-only">Actions</span>
            </Table.Column>
          </Table.Header>
          <Table.Body items={items}>
            {(row: Row) => (
              <Table.Row id={row.id}>
                <Table.Cell>
                  <div class="min-w-0">
                    <p class="truncate font-medium text-foreground">{row.name}</p>
                    <p class="truncate text-xs text-muted" title={row.id}>
                      {[row.vendor, row.model].filter(Boolean).join(" ") || row.id}
                      {row.description ? ` · ${row.description}` : ""}
                    </p>
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <span class="text-muted">{row.type === "EndDevice" ? "End device" : row.type}</span>
                </Table.Cell>
                <Table.Cell>
                  {row.lqi === null ? <span class="text-muted">–</span> : <span class={["font-mono tabular-nums", lqiColor(row.lqi)]}>{row.lqi}</span>}
                </Table.Cell>
                <Table.Cell>
                  {row.battery === null ? (
                    <span class="text-muted">–</span>
                  ) : (
                    <span class={["flex items-center gap-1 tabular-nums", row.battery < 20 ? "text-danger" : "text-foreground"]}>
                      <Icon icon={row.battery < 20 ? BatteryLow : row.battery < 60 ? BatteryMedium : BatteryFull} size={16} />
                      {row.battery}%
                    </span>
                  )}
                </Table.Cell>
                <Table.Cell>
                  <span class="text-muted" title={row.lastSeen ?? ""}>
                    {row.lastSeenLabel}
                  </span>
                </Table.Cell>
                <Table.Cell>
                  <div class="flex flex-wrap gap-1">
                    {row.availability === "offline" ? (
                      <Chip size="sm" variant="soft" color="danger">
                        Offline
                      </Chip>
                    ) : row.availability === "online" ? (
                      <Chip size="sm" variant="soft" color="success">
                        Online
                      </Chip>
                    ) : null}
                    {row.interview !== "SUCCESSFUL" && (
                      <Chip size="sm" variant="soft" color={row.interview === "FAILED" ? "danger" : "accent"}>
                        {row.interview === "FAILED" ? "Interview failed" : row.interview === "IN_PROGRESS" ? "Interviewing" : "Interview pending"}
                      </Chip>
                    )}
                    {!row.supported && row.interview === "SUCCESSFUL" && (
                      <Chip size="sm" variant="soft" color="warning">
                        Unsupported
                      </Chip>
                    )}
                    {row.disabled && (
                      <Chip size="sm" variant="soft">
                        Disabled
                      </Chip>
                    )}
                  </div>
                </Table.Cell>
                <Table.Cell>
                  {row.updateState === "updating" ? (
                    <ProgressBar aria-label={`Updating ${row.name}`} class="w-28" size="sm" value={row.updateProgress ?? 0}>
                      <ProgressBar.Output class="text-xs" />
                      <ProgressBar.Track>
                        <ProgressBar.Fill />
                      </ProgressBar.Track>
                    </ProgressBar>
                  ) : row.updateState === "available" ? (
                    <Chip size="sm" variant="soft" color="accent">
                      Update available
                    </Chip>
                  ) : (
                    <span class="text-muted">–</span>
                  )}
                </Table.Cell>
                <Table.Cell>
                  <Dropdown>
                    <Tip label="Device actions">
                      <Button size="sm" variant="ghost" isIconOnly aria-label={`Actions for ${row.name}`}>
                        <Icon icon={EllipsisVertical} size={16} />
                      </Button>
                    </Tip>
                    <Dropdown.Menu aria-label="Device actions" onAction={(key: string | number) => props.onAction(row, String(key))}>
                      <Dropdown.Item id="rename" textValue="Rename">
                        Rename
                      </Dropdown.Item>
                      <Dropdown.Item id="reconfigure" textValue="Reconfigure">
                        Reconfigure
                      </Dropdown.Item>
                      <Dropdown.Item id="interview" textValue="Interview">
                        Interview
                      </Dropdown.Item>
                      <Dropdown.Item id="ota_check" textValue="Check for update">
                        Check for firmware update
                      </Dropdown.Item>
                      <Dropdown.Item id="ota_update" textValue="Update firmware" isDisabled={row.updateState !== "available"}>
                        Update firmware
                      </Dropdown.Item>
                      {row.frontendUrl ? (
                        <Dropdown.Item id="frontend" textValue="Open in Zigbee2MQTT">
                          Open in Zigbee2MQTT
                        </Dropdown.Item>
                      ) : null}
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
