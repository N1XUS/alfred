// Bluetooth LE: scanners (local adapters + ESPHome Bluetooth proxies) and the devices they hear, with advertisement
// detail and "Set up" through the shared discovery flow. Polls GET /api/bluetooth every 3 s while the tab is visible.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, Match, Show, Switch } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Drawer } from "@rivetjs/ui/drawer";
import { SearchField } from "@rivetjs/ui/search-field";
import { Spinner } from "@rivetjs/ui/spinner";
import { Switch as Toggle } from "@rivetjs/ui/switch";
import { Table } from "@rivetjs/ui/table";
import { Bluetooth as BluetoothIcon, BluetoothSearching, Check, Router, SearchX, Settings2, SignalHigh, SignalLow, SignalMedium, SignalZero, Usb } from "lucide";
import { errorMessage } from "../api/client.ts";
import {
  bluetoothApi,
  byteCount,
  companyLabel,
  groupHex,
  uuidLabel,
  type BluetoothStatus,
  type BtDevice,
  type BtDeviceDetail,
  type BtScanner,
  type BtScannerState,
} from "../api/bluetooth.ts";
import { Empty, FIELD_CLASS, LoadError, Loading, PageHeader, SectionTitle } from "../components/common.tsx";
import { createDiscoveryFlow, DiscoveryFlowDialog } from "../components/DiscoveryFlow.tsx";
import { dateTime, now, relativeTime } from "../lib/format.ts";
import type { IconData } from "../lib/icons.ts";
import type { Content } from "@rivetjs/runtime/jsx-runtime";

const POLL_MS = 3000;

function clock(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

const STATE: Record<BtScannerState, { label: string; color: "success" | "default" | "danger" | "warning" }> = {
  scanning: { label: "Scanning", color: "success" },
  starting: { label: "Starting", color: "default" },
  idle: { label: "Idle", color: "default" },
  failed: { label: "Failed", color: "danger" },
  disconnected: { label: "Disconnected", color: "danger" },
  unsupported: { label: "Unsupported", color: "warning" },
};

const FEATURE_LABEL: Record<string, string> = {
  passive_scan: "Passive scan",
  active_connections: "Active connections",
  raw_advertisements: "Raw advertisements",
  state_and_mode: "State & mode",
};

const DOMAIN_LABEL: Record<string, string> = {
  bthome: "BTHome",
  xiaomi_ble: "Xiaomi BLE",
  govee_ble: "Govee BLE",
  switchbot: "SwitchBot",
  ibeacon: "iBeacon",
  ruuvitag_ble: "RuuviTag",
  bluetooth: "Bluetooth",
};
const domainLabel = (d: string) => DOMAIN_LABEL[d] ?? d;

function signalInfo(rssi: number): { icon: IconData; class: string; label: string } {
  if (rssi >= -60) return { icon: SignalHigh, class: "text-success", label: "Strong" };
  if (rssi >= -75) return { icon: SignalMedium, class: "text-success", label: "Good" };
  if (rssi >= -90) return { icon: SignalLow, class: "text-warning", label: "Weak" };
  return { icon: SignalZero, class: "text-danger", label: "Very weak" };
}

function Rssi(props: { rssi: number }) {
  const info = () => signalInfo(props.rssi);
  return (
    <span class={["inline-flex items-center gap-1 font-mono tabular-nums", info().class]} title={`${info().label} signal`}>
      <Icon icon={info().icon} size={16} />
      <span class="text-foreground">{props.rssi}</span>
      <span class="text-xs text-muted">dBm</span>
    </span>
  );
}

interface Row {
  id: string;
  name: string;
  rssi: number;
  sourceName: string;
  sourceCount: number;
  lastSeen: string;
  lastSeenLabel: string;
  matched: string[];
  configured: string | null;
}

function toRow(d: BtDevice): Row {
  return {
    id: d.address,
    name: d.name ?? "",
    rssi: d.rssi,
    sourceName: d.source_name,
    sourceCount: d.sources.length,
    lastSeen: d.last_seen,
    lastSeenLabel: relativeTime(d.last_seen),
    matched: d.matched,
    configured: d.configured,
  };
}

export function Bluetooth(_props: Record<string, never> = {}) {
  const status = signal<BluetoothStatus | null>(null);
  const error = signal<string | null>(null);

  // Drawer
  const drawerOpen = signal(false);
  const selected = signal<string | null>(null);
  const detail = signal<BtDeviceDetail | null>(null);
  const detailError = signal<string | null>(null);

  const refresh = async () => {
    try {
      status.set(await bluetoothApi.status());
      error.set(null);
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  const refreshDetail = async () => {
    const addr = untrack(selected);
    if (!addr) return;
    try {
      const d = await bluetoothApi.device(addr);
      if (untrack(selected) === addr) {
        detail.set(d);
        detailError.set(null);
      }
    } catch (err) {
      if (untrack(selected) === addr) detailError.set(errorMessage(err));
    }
  };

  // Poll while the page is mounted and the browser tab is visible.
  clientEffect(() => {
    const tick = () => {
      if (document.hidden) return;
      void refresh();
      if (untrack(drawerOpen)) void refreshDetail();
    };
    tick();
    const id = setInterval(tick, POLL_MS);
    const onVisible = () => {
      if (!document.hidden) tick();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      clearInterval(id);
      document.removeEventListener("visibilitychange", onVisible);
    };
  });

  const openDevice = (address: string) => {
    selected.set(address);
    detail.set(null);
    detailError.set(null);
    drawerOpen.set(true);
    void refreshDetail();
  };

  // ---------- filters ----------
  const query = signal("");
  const matchedOnly = signal(false);
  const rows = computed<Row[]>(() => {
    now();
    return (status()?.devices ?? []).map(toRow);
  });
  const filtered = computed(() => {
    const q = query().trim().toLowerCase();
    const mo = matchedOnly();
    return rows()
      .filter((r) => (!mo || r.matched.length > 0) && (!q || [r.id, r.name, r.sourceName, ...r.matched].some((v) => v.toLowerCase().includes(q))))
      // Stable order (not by RSSI): rows would jump under the pointer on every poll.
      .sort((a, b) => Number(!a.name) - Number(!b.name) || a.name.localeCompare(b.name, undefined, { numeric: true }) || a.id.localeCompare(b.id));
  });

  const loadState = computed(() => (status() ? "ok" : error() ? "error" : "loading"));
  const scanners = computed(() => status()?.scanners ?? []);
  const listView = computed(() => (!rows().length ? "empty" : !filtered().length ? "nomatch" : "table"));
  const anyScanning = computed(() => scanners().some((s) => s.state === "scanning"));

  const flow = createDiscoveryFlow();

  return (
    <div>
      <PageHeader title="Bluetooth" subtitle="Bluetooth LE adapters, ESPHome Bluetooth proxies and the devices they hear." />
      <Switch>
        <Match when={loadState() === "error"}>
          <LoadError message={error() ?? ""} onRetry={() => void refresh()} />
        </Match>
        <Match when={loadState() === "loading"}>
          <Loading label="Loading Bluetooth…" />
        </Match>
      </Switch>
      <Show when={loadState() === "ok"}>
        <div class="flex flex-col gap-8">
          {error() && (
            <Alert status="warning">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>Could not refresh</Alert.Title>
                <Alert.Description>{error()}</Alert.Description>
              </Alert.Content>
            </Alert>
          )}
          <section aria-label="Scanners">
            <SectionTitle title="Scanners" icon={BluetoothSearching} count={scanners().length} />
            {() =>
              scanners().length === 0
                ? untrack(() => (
                    <Empty
                      icon={BluetoothIcon}
                      title="No Bluetooth scanners"
                      description="Add the Bluetooth integration for a local adapter, or an ESPHome device with bluetooth_proxy enabled."
                    />
                  ))
                : null
            }
            <div class="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
              <For each={scanners()} by={(s) => s.id}>
                {(s) => <ScannerCard scanner={s} />}
              </For>
            </div>
          </section>

          <section aria-label="Visible devices">
            <SectionTitle title="Visible devices" icon={BluetoothIcon} count={rows().length} />
            <div class="mb-4 flex flex-wrap items-center gap-3">
              <SearchField class={`w-full sm:max-w-sm ${FIELD_CLASS.searchField}`} value={query} aria-label="Search devices">
                <SearchField.Group>
                  <SearchField.SearchIcon />
                  <SearchField.Input placeholder="Search address, name, scanner or integration…" />
                  <SearchField.ClearButton />
                </SearchField.Group>
              </SearchField>
              <Toggle isSelected={matchedOnly} size="sm" label="Matched only" />
              <span class="ml-auto text-sm text-muted">
                {filtered().length} of {rows().length} devices
              </span>
            </div>
            <Switch>
              <Match when={listView() === "empty"}>
                <Empty
                  icon={BluetoothSearching}
                  title="No devices heard yet"
                  description={anyScanning() ? "Bluetooth LE devices show up here as soon as a scanner receives their advertisements." : "No scanner is scanning right now."}
                />
              </Match>
              <Match when={listView() === "nomatch"}>
                <Empty icon={SearchX} title="No devices match" description="Try a different search or turn off Matched only." />
              </Match>
              <Match when={listView() === "table"}>
                <DeviceTable rows={filtered} onOpen={openDevice} />
              </Match>
            </Switch>
          </section>
        </div>
      </Show>

      <Drawer.Content isOpen={drawerOpen} placement="right" class="w-full sm:max-w-xl">
        <Drawer.Header>
          <Drawer.Heading>{detail()?.name ?? selected() ?? "Device"}</Drawer.Heading>
          {detail()?.name && <p class="font-mono text-xs text-muted">{detail()?.address}</p>}
        </Drawer.Header>
        <Drawer.Body>
          {() => {
            const d = detail();
            if (!d) {
              const err = detailError();
              return err ? untrack(() => <LoadError message={err} onRetry={() => void refreshDetail()} />) : untrack(() => <Loading label="Loading advertisement…" />);
            }
            return null;
          }}
          <Show when={!!detail()}>
            <DeviceDetail detail={() => detail()!} onSetUp={(id, label) => {
                // The flow dialog would stack under the drawer: close it first.
                drawerOpen.set(false);
                void flow.start(id, label);
              }} />
          </Show>
        </Drawer.Body>
      </Drawer.Content>

      <DiscoveryFlowDialog
        flow={flow}
        onSaved={() => {
          void refresh();
          void refreshDetail();
        }}
      />
    </div>
  );
}

function ScannerCard(props: { scanner: () => BtScanner }) {
  const s = () => props.scanner();
  const st = () => STATE[s().state] ?? { label: s().state, color: "default" as const };
  return (
    <div class="flex flex-col gap-3 rounded-2xl border border-separator bg-surface p-4 shadow-xs">
      <div class="flex items-start gap-3">
        <div class="flex size-10 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-soft-foreground">
          <Icon icon={s().kind === "local" ? Usb : Router} size={20} />
        </div>
        <div class="min-w-0 flex-1">
          <p class="truncate font-medium text-foreground" title={s().name}>
            {s().name}
          </p>
          <p class="truncate text-xs text-muted">
            {s().kind === "local" ? "Local adapter" : "ESPHome proxy"}
            {s().address ? " · " : ""}
            {s().address && <span class="font-mono">{s().address}</span>}
          </p>
        </div>
        <Chip size="sm" variant="soft" color={st().color}>
          {s().state === "scanning" ? <Spinner size="sm" class="mr-1 size-3" /> : null}
          {st().label}
        </Chip>
      </div>
      {s().error && (
        <Alert status={s().state === "unsupported" ? "warning" : "danger"}>
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Description>{s().error}</Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      <dl class="grid grid-cols-2 gap-x-4 gap-y-2 text-sm">
        <div>
          <dt class="text-xs text-muted">Mode</dt>
          <dd class="capitalize text-foreground">{s().mode ?? "–"}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">Visible devices</dt>
          <dd class="tabular-nums text-foreground">{s().devices}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">Advertisements</dt>
          <dd class="tabular-nums text-foreground">{s().advertisements.toLocaleString()}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">Last seen</dt>
          <dd class="text-foreground" title={s().last_seen ?? ""}>
            {(now(), relativeTime(s().last_seen))}
          </dd>
        </div>
        {s().slots && (
          <div>
            <dt class="text-xs text-muted">Connection slots</dt>
            <dd class="tabular-nums text-foreground">
              {s().slots?.free}/{s().slots?.limit} free
            </dd>
          </div>
        )}
        <div>
          <dt class="text-xs text-muted">Connectable</dt>
          <dd class="text-foreground">{s().connectable ? "Yes" : "No"}</dd>
        </div>
      </dl>
      {s().features.length > 0 && (
        <div class="flex flex-wrap gap-1">
          {s().features.map((f) => (
            <Chip size="sm" variant="soft">
              {FEATURE_LABEL[f] ?? f}
            </Chip>
          ))}
        </div>
      )}
    </div>
  );
}

function MatchChips(props: { matched: string[]; configured: string | null; hideEmpty?: boolean }) {
  return (
    <div class="flex flex-wrap gap-1">
      {props.matched.length === 0 && !props.configured && !props.hideEmpty ? <span class="text-muted">–</span> : null}
      {[...new Set([...(props.configured ? [props.configured] : []), ...props.matched])].map((d) =>
        d === props.configured ? (
          <Chip size="sm" variant="soft" color="success">
            <Icon icon={Check} size={12} />
            {domainLabel(d)}
          </Chip>
        ) : (
          <Chip size="sm" variant="soft" color="accent">
            {domainLabel(d)}
          </Chip>
        ),
      )}
    </div>
  );
}

function DeviceTable(props: { rows: () => Row[]; onOpen: (address: string) => void }) {
  const items = computed(() => props.rows());
  // Built untracked so a poll updates rows in place instead of re-creating the table.
  return untrack(() => (
    <Table>
      <Table.ScrollContainer>
        <Table.Content aria-label="Bluetooth devices" class="min-w-[880px]" onRowAction={(key) => props.onOpen(String(key))}>
          <Table.Header>
            <Table.Column isRowHeader id="device">
              Device
            </Table.Column>
            <Table.Column id="rssi">RSSI</Table.Column>
            <Table.Column id="source">Best source</Table.Column>
            <Table.Column id="seen">Last seen</Table.Column>
            <Table.Column id="matched">Integration</Table.Column>
          </Table.Header>
          <Table.Body items={items}>
            {(row: Row) => (
              <Table.Row id={row.id} class="cursor-pointer">
                <Table.Cell>
                  <div class="min-w-0">
                    <p class={["truncate", row.name ? "font-medium text-foreground" : "italic text-muted"]}>{row.name || "Unnamed"}</p>
                    <p class="truncate font-mono text-xs text-muted">{row.id}</p>
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <Rssi rssi={row.rssi} />
                </Table.Cell>
                <Table.Cell>
                  <div class="min-w-0">
                    <p class="truncate text-foreground">{row.sourceName}</p>
                    <p class="text-xs text-muted">
                      {row.sourceCount} {row.sourceCount === 1 ? "source" : "sources"}
                    </p>
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <span class="text-muted" title={row.lastSeen}>
                    {row.lastSeenLabel}
                  </span>
                </Table.Cell>
                <Table.Cell>
                  <MatchChips matched={row.matched} configured={row.configured} />
                </Table.Cell>
              </Table.Row>
            )}
          </Table.Body>
        </Table.Content>
      </Table.ScrollContainer>
    </Table>
  ));
}

function HexBlock(props: { hex: string | null | undefined }) {
  return <code class="block whitespace-pre-wrap break-all rounded-lg bg-surface-secondary px-2.5 py-1.5 font-mono text-xs leading-relaxed text-foreground">{groupHex(props.hex) || "(empty)"}</code>;
}

function DetailSection(props: { title: string; children?: Content }) {
  return (
    <section class="flex flex-col gap-2">
      <h3 class="text-xs font-semibold uppercase tracking-wide text-muted">{props.title}</h3>
      {props.children}
    </section>
  );
}

function DataList(props: { entries: [string, string][]; label: (key: string) => string }) {
  return (
    <>
      {props.entries.length === 0 ? (
        <p class="text-sm text-muted">None</p>
      ) : (
        <ul class="flex flex-col gap-2">
          {props.entries.map(([k, hex]) => (
            <li class="flex flex-col gap-1">
              <span class="flex items-baseline justify-between gap-2 text-sm">
                <span class="font-mono text-foreground">{props.label(k)}</span>
                <span class="text-xs text-muted">{byteCount(hex)} bytes</span>
              </span>
              <HexBlock hex={hex} />
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

function DeviceDetail(props: { detail: () => BtDeviceDetail; onSetUp: (discoveryId: string, label: string) => void }) {
  const d = () => props.detail();
  const canSetUp = () => !!d().discovery_id && !d().configured;
  const sourceName = (id: string) => d().sources.find((s) => s.source === id)?.name ?? id;
  return (
    <div class="flex flex-col gap-6 pb-4">
      <div class="flex flex-wrap items-center gap-2">
        <MatchChips matched={d().matched} configured={d().configured} hideEmpty />
        <Chip size="sm" variant="soft">
          {d().connectable ? "Connectable" : "Not connectable"}
        </Chip>
        {canSetUp() && (
          <Button size="sm" variant="primary" class="ml-auto" onPress={() => props.onSetUp(d().discovery_id!, d().name ?? d().address)}>
            <Icon icon={Settings2} size={14} />
            Set up
          </Button>
        )}
      </div>

      <dl class="grid grid-cols-2 gap-x-4 gap-y-3 text-sm">
        <div>
          <dt class="text-xs text-muted">RSSI</dt>
          <dd>
            <Rssi rssi={d().rssi} />
          </dd>
        </div>
        <div>
          <dt class="text-xs text-muted">TX power</dt>
          <dd class="tabular-nums text-foreground">{d().tx_power === null ? "–" : `${d().tx_power} dBm`}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">First seen</dt>
          <dd class="text-foreground">{dateTime(d().first_seen)}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">Last seen</dt>
          <dd class="text-foreground" title={d().last_seen}>
            {(now(), relativeTime(d().last_seen))}
          </dd>
        </div>
      </dl>

      <DetailSection title="Sources">
        <ul class="flex flex-col divide-y divide-separator rounded-xl border border-separator">
          <For each={[...d().sources].sort((a, b) => b.rssi - a.rssi)} by={(s) => s.source}>
            {(s) => (
              <li class="flex items-center justify-between gap-3 px-3 py-2 text-sm">
                <span class="min-w-0">
                  <span class="block truncate text-foreground">
                    {s().name}
                    {s().source === d().source ? <span class="ml-1.5 text-xs text-accent">best</span> : null}
                  </span>
                  <span class="block truncate text-xs text-muted">{(now(), relativeTime(s().last_seen))}</span>
                </span>
                <Rssi rssi={s().rssi} />
              </li>
            )}
          </For>
        </ul>
      </DetailSection>

      <DetailSection title="Manufacturer data">
        <DataList entries={Object.entries(d().manufacturer_data)} label={companyLabel} />
      </DetailSection>

      <DetailSection title="Service data">
        <DataList entries={Object.entries(d().service_data)} label={uuidLabel} />
      </DetailSection>

      <DetailSection title="Service UUIDs">
        {d().service_uuids.length === 0 ? (
          <p class="text-sm text-muted">None</p>
        ) : (
          <ul class="flex flex-col gap-1 font-mono text-xs text-foreground">
            {d().service_uuids.map((u) => (
              <li title={u}>{uuidLabel(u)}</li>
            ))}
          </ul>
        )}
      </DetailSection>

      {d().raw && (
        <DetailSection title="Raw advertisement">
          <HexBlock hex={d().raw} />
        </DetailSection>
      )}

      <DetailSection title="Recent advertisements">
        {d().history.length === 0 ? (
          <p class="text-sm text-muted">No history yet.</p>
        ) : (
          <ol class="flex flex-col gap-2">
            <For each={d().history} by={(h) => `${h.time}|${h.source}`}>
              {(h) => (
                <li class="flex flex-col gap-1 rounded-xl border border-separator px-3 py-2">
                  <span class="flex items-center justify-between gap-2 text-xs">
                    <span class="text-muted">
                      <span class="font-mono tabular-nums text-foreground">{clock(h().time)}</span> · {sourceName(h().source)}
                    </span>
                    <Rssi rssi={h().rssi} />
                  </span>
                  {Object.entries(h().manufacturer_data).map(([k, hex]) => (
                    <span class="font-mono text-xs text-muted">
                      <span class="text-foreground">{companyLabel(k)}</span> {groupHex(hex)}
                    </span>
                  ))}
                  {Object.entries(h().service_data).map(([k, hex]) => (
                    <span class="font-mono text-xs text-muted">
                      <span class="text-foreground">{uuidLabel(k)}</span> {groupHex(hex)}
                    </span>
                  ))}
                  {h().raw ? <span class="break-all font-mono text-xs text-muted">raw {groupHex(h().raw)}</span> : null}
                </li>
              )}
            </For>
          </ol>
        )}
      </DetailSection>
    </div>
  );
}
