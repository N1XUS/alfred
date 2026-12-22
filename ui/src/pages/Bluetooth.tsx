// Bluetooth LE: scanners (local adapters + ESPHome Bluetooth proxies) and the devices they hear, with advertisement
// detail and "Set up" through the shared discovery flow. Polls GET /api/bluetooth every 3 s while the tab is visible.
// i18n: strict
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
import { AdminOnlyPage } from "../components/AdminOnlyPage.tsx";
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
import { Empty, FIELD_CLASS, LoadError, Loading, PageHeader, SectionTitle, StatusChip, type Tone } from "../components/common.tsx";
import { Snippet } from "../components/Snippet.tsx";
import { createDiscoveryFlow, DiscoveryFlowDialog } from "../components/DiscoveryFlow.tsx";
import { count, dateTime, formatNumber, now, relativeTime, timeOnly } from "../lib/format.ts";
import { dirOf, hasKey, locale, t } from "../lib/i18n.ts";
import { navigate } from "../router.ts";
import type { IconData } from "../lib/icons.ts";
import type { Content } from "@rivetjs/runtime/jsx-runtime";

const POLL_MS = 3000;

/** Scanner state chip; the label is a getter (`devices.bt.state.<state>`), read while rendering. */
const scannerState = (key: BtScannerState, tone: Tone) => ({
  get label() {
    return t(`devices.bt.state.${key}`);
  },
  tone,
});
const STATE: Record<BtScannerState, { readonly label: string; tone: Tone }> = {
  scanning: scannerState("scanning", "success"),
  starting: scannerState("starting", "default"),
  idle: scannerState("idle", "default"),
  failed: scannerState("failed", "danger"),
  disconnected: scannerState("disconnected", "danger"),
  unsupported: scannerState("unsupported", "warning"),
};

/** Scanner feature → its name (`devices.bt.feature.<feature>`), else the raw id. */
const featureLabel = (f: string): string => (hasKey(`devices.bt.feature.${f}`) ? t(`devices.bt.feature.${f}`) : f);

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

/** Signal strength bucket: icon, colour and `level` for `devices.bt.signal`. */
function signalInfo(rssi: number): { icon: IconData; class: string; level: "strong" | "good" | "weak" | "very_weak" } {
  if (rssi >= -60) return { icon: SignalHigh, class: "text-success", level: "strong" };
  if (rssi >= -75) return { icon: SignalMedium, class: "text-success", level: "good" };
  if (rssi >= -90) return { icon: SignalLow, class: "text-warning", level: "weak" };
  return { icon: SignalZero, class: "text-danger", level: "very_weak" };
}

function Rssi(props: { rssi: number }) {
  const info = () => signalInfo(props.rssi);
  return (
    <span class={["inline-flex items-center gap-1 font-mono tabular-nums", info().class]} title={t("devices.bt.signal", { level: info().level })} dir="ltr">
      <Icon icon={info().icon} size={16} />
      <span class="text-foreground">{props.rssi}</span>
      <span class="text-xs text-muted">{"dBm" /* i18n-ignore */}</span>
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

/** The Bluetooth API is admin-only (Admin extractor): others see a notice instead of the page. */
export function Bluetooth(_props: Record<string, never> = {}) {
  return (
    <AdminOnlyPage title="Bluetooth" subtitle={t("devices.bt.subtitle")}>
      {() => <BluetoothPage />}
    </AdminOnlyPage>
  );
}

function BluetoothPage() {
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
      <PageHeader title="Bluetooth" subtitle={t("devices.bt.subtitle")} />
      <Switch>
        <Match when={loadState() === "error"}>
          <LoadError message={error() ?? ""} onRetry={() => void refresh()} />
        </Match>
        <Match when={loadState() === "loading"}>
          <Loading label={t("devices.bt.loading")} />
        </Match>
      </Switch>
      <Show when={loadState() === "ok"}>
        <div class="flex flex-col gap-8">
          {error() && (
            <Alert status="warning">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>{t("devices.bt.refresh_failed")}</Alert.Title>
                <Alert.Description>{error()}</Alert.Description>
              </Alert.Content>
            </Alert>
          )}
          <section aria-label={t("devices.bt.scanners")}>
            <SectionTitle title={t("devices.bt.scanners")} icon={BluetoothSearching} count={scanners().length} />
            {() =>
              scanners().length === 0
                ? untrack(() => (
                    <Empty
                      icon={BluetoothIcon}
                      title={t("devices.bt.no_scanners")}
                      description={t("devices.bt.no_scanners_body")}
                      action={
                        <div class="flex flex-wrap justify-center gap-2">
                          <Button variant="primary" onPress={() => navigate("/integrations?add=esphome")}>
                            <Icon icon={Router} size={16} />
                            {t("devices.bt.add_proxy")}
                          </Button>
                          <Button variant="secondary" onPress={() => navigate("/integrations?add=bluetooth")}>
                            <Icon icon={Usb} size={16} />
                            {t("devices.bt.add_adapter")}
                          </Button>
                        </div>
                      }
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

          {/* No scanner: nothing can be heard, so no device list (old sightings would only confuse); the scanner
              empty state above says how to add one. */}
          <section aria-label={t("devices.bt.visible")} class={scanners().length === 0 ? "hidden" : undefined}>
            <SectionTitle title={t("devices.bt.visible")} icon={BluetoothIcon} count={rows().length} />
            <div class="mb-4 flex flex-wrap items-center gap-3">
              <SearchField class={`w-full sm:max-w-sm ${FIELD_CLASS.searchField}`} value={query} aria-label={t("devices.bt.search")}>
                <SearchField.Group>
                  <SearchField.SearchIcon />
                  <SearchField.Input placeholder={t("devices.bt.search_placeholder")} />
                  <SearchField.ClearButton />
                </SearchField.Group>
              </SearchField>
              <Toggle isSelected={matchedOnly} size="sm" label={t("devices.bt.matched_only")} />
              <span class="ms-auto text-sm text-muted">{t("devices.bt.count", { shown: filtered().length, n: rows().length })}</span>
            </div>
            <Switch>
              <Match when={listView() === "empty"}>
                <Empty
                  icon={BluetoothSearching}
                  title={t("devices.bt.none")}
                  description={anyScanning() ? t("devices.bt.none_hint") : t("devices.bt.none_idle")}
                />
              </Match>
              <Match when={listView() === "nomatch"}>
                <Empty icon={SearchX} title={t("devices.bt.no_match")} description={t("devices.bt.no_match_hint")} />
              </Match>
              <Match when={listView() === "table"}>
                <DeviceTable rows={filtered} onOpen={openDevice} />
              </Match>
            </Switch>
          </section>
        </div>
      </Show>

      <Drawer.Content isOpen={drawerOpen} placement={dirOf(locale()) === "rtl" ? "left" : "right"} class="w-full sm:max-w-xl">
        <Drawer.Header>
          <Drawer.Heading>{detail()?.name ?? selected() ?? t("devices.device.title")}</Drawer.Heading>
          {detail()?.name && <p class="font-mono text-xs text-muted">{detail()?.address}</p>}
        </Drawer.Header>
        <Drawer.Body>
          {() => {
            const d = detail();
            if (!d) {
              const err = detailError();
              return err ? untrack(() => <LoadError message={err} onRetry={() => void refreshDetail()} />) : untrack(() => <Loading label={t("devices.bt.loading_detail")} />);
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
            {s().kind === "local" ? t("devices.bt.local_adapter") : t("devices.bt.esphome_proxy")}
            {s().address ? " · " : ""}
            {s().address && <span class="font-mono">{s().address}</span>}
          </p>
        </div>
        <StatusChip map={STATE} value={s().state}>
          {s().state === "scanning" ? <Spinner size="sm" class="me-1 size-3" /> : null}
        </StatusChip>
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
          <dt class="text-xs text-muted">{t("devices.bt.mode")}</dt>
          <dd class="capitalize text-foreground">{s().mode ? (hasKey(`devices.bt.mode_${s().mode}`) ? t(`devices.bt.mode_${s().mode}`) : s().mode) : "–"}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.bt.visible")}</dt>
          <dd class="tabular-nums text-foreground">{formatNumber(s().devices)}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.bt.advertisements")}</dt>
          <dd class="tabular-nums text-foreground">{count(s().advertisements)}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.bt.last_seen")}</dt>
          <dd class="text-foreground" title={s().last_seen ?? ""}>
            {(now(), relativeTime(s().last_seen))}
          </dd>
        </div>
        {s().slots && (
          <div>
            <dt class="text-xs text-muted">{t("devices.bt.slots")}</dt>
            <dd class="tabular-nums text-foreground">{t("devices.bt.slots_free", { free: s().slots?.free ?? 0, limit: s().slots?.limit ?? 0 })}</dd>
          </div>
        )}
        <div>
          <dt class="text-xs text-muted">{t("devices.bt.connectable")}</dt>
          <dd class="text-foreground">{s().connectable ? t("devices.bt.yes") : t("devices.bt.no")}</dd>
        </div>
      </dl>
      {s().features.length > 0 && (
        <div class="flex flex-wrap gap-1">
          {s().features.map((f) => (
            <Chip size="sm" variant="soft">
              {featureLabel(f)}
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
        <Table.Content aria-label={t("devices.bt.devices_aria")} class="min-w-[880px]" onRowAction={(key) => props.onOpen(String(key))}>
          <Table.Header>
            <Table.Column isRowHeader id="device">
              {t("devices.device.title")}
            </Table.Column>
            <Table.Column id="rssi">{"RSSI" /* i18n-ignore */}</Table.Column>
            <Table.Column id="source">{t("devices.bt.best_source")}</Table.Column>
            <Table.Column id="seen">{t("devices.bt.last_seen")}</Table.Column>
            <Table.Column id="matched">{t("devices.device.integration")}</Table.Column>
          </Table.Header>
          <Table.Body items={items}>
            {(row: Row) => (
              <Table.Row id={row.id} class="cursor-pointer">
                <Table.Cell>
                  <div class="min-w-0">
                    <p class={["truncate", row.name ? "font-medium text-foreground" : "italic text-muted"]}>{row.name || t("devices.bt.unnamed")}</p>
                    <p class="truncate font-mono text-xs text-muted">{row.id}</p>
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <Rssi rssi={row.rssi} />
                </Table.Cell>
                <Table.Cell>
                  <div class="min-w-0">
                    <p class="truncate text-foreground">{row.sourceName}</p>
                    <p class="text-xs text-muted">{t("devices.bt.sources_count", { n: row.sourceCount })}</p>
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

function HexBlock(props: { hex: string | null | undefined; label: string }) {
  return groupHex(props.hex) ? (
    <Snippet code={() => groupHex(props.hex)} label={props.label} wrap />
  ) : (
    <p class="text-xs text-muted">{t("devices.bt.empty_hex")}</p>
  );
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
        <p class="text-sm text-muted">{t("devices.bt.none_data")}</p>
      ) : (
        <ul class="flex flex-col gap-2">
          {props.entries.map(([k, hex]) => (
            <li class="flex flex-col gap-1">
              <span class="flex items-baseline justify-between gap-2 text-sm">
                <span class="font-mono text-foreground">{props.label(k)}</span>
                <span class="text-xs text-muted">{t("devices.bt.bytes", { n: byteCount(hex) })}</span>
              </span>
              <HexBlock hex={hex} label={props.label(k)} />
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
          {d().connectable ? t("devices.bt.connectable") : t("devices.bt.not_connectable")}
        </Chip>
        {canSetUp() && (
          <Button size="sm" variant="primary" class="ms-auto" onPress={() => props.onSetUp(d().discovery_id!, d().name ?? d().address)}>
            <Icon icon={Settings2} size={14} />
            {t("devices.bt.set_up")}
          </Button>
        )}
      </div>

      <dl class="grid grid-cols-2 gap-x-4 gap-y-3 text-sm">
        <div>
          <dt class="text-xs text-muted">{"RSSI" /* i18n-ignore */}</dt>
          <dd>
            <Rssi rssi={d().rssi} />
          </dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.bt.tx_power")}</dt>
          <dd class="tabular-nums text-foreground" dir="ltr">{d().tx_power === null ? "–" : `${formatNumber(d().tx_power!)} dBm`}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.bt.first_seen")}</dt>
          <dd class="text-foreground">{dateTime(d().first_seen)}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.bt.last_seen")}</dt>
          <dd class="text-foreground" title={d().last_seen}>
            {(now(), relativeTime(d().last_seen))}
          </dd>
        </div>
      </dl>

      <DetailSection title={t("devices.bt.sources")}>
        <ul class="flex flex-col divide-y divide-separator rounded-xl border border-separator">
          <For each={[...d().sources].sort((a, b) => b.rssi - a.rssi)} by={(s) => s.source}>
            {(s) => (
              <li class="flex items-center justify-between gap-3 px-3 py-2 text-sm">
                <span class="min-w-0">
                  <span class="block truncate text-foreground">
                    {s().name}
                    {s().source === d().source ? <span class="ms-1.5 text-xs text-accent">{t("devices.bt.best")}</span> : null}
                  </span>
                  <span class="block truncate text-xs text-muted">{(now(), relativeTime(s().last_seen))}</span>
                </span>
                <Rssi rssi={s().rssi} />
              </li>
            )}
          </For>
        </ul>
      </DetailSection>

      <DetailSection title={t("devices.bt.manufacturer_data")}>
        <DataList entries={Object.entries(d().manufacturer_data)} label={companyLabel} />
      </DetailSection>

      <DetailSection title={t("devices.bt.service_data")}>
        <DataList entries={Object.entries(d().service_data)} label={uuidLabel} />
      </DetailSection>

      <DetailSection title={t("devices.bt.service_uuids")}>
        {d().service_uuids.length === 0 ? (
          <p class="text-sm text-muted">{t("devices.bt.none_data")}</p>
        ) : (
          <ul class="flex flex-col gap-1 font-mono text-xs text-foreground">
            {d().service_uuids.map((u) => (
              <li title={u}>{uuidLabel(u)}</li>
            ))}
          </ul>
        )}
      </DetailSection>

      {d().raw && (
        <DetailSection title={t("devices.bt.raw")}>
          <HexBlock hex={d().raw} label={t("devices.bt.raw")} />
        </DetailSection>
      )}

      <DetailSection title={t("devices.bt.recent")}>
        {d().history.length === 0 ? (
          <p class="text-sm text-muted">{t("devices.bt.no_history")}</p>
        ) : (
          <ol class="flex flex-col gap-2">
            <For each={d().history} by={(h) => `${h.time}|${h.source}`}>
              {(h) => (
                <li class="flex flex-col gap-1 rounded-xl border border-separator px-3 py-2">
                  <span class="flex items-center justify-between gap-2 text-xs">
                    <span class="text-muted">
                      <span class="font-mono tabular-nums text-foreground">{timeOnly(h().time, true)}</span> · {sourceName(h().source)}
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
                  {h().raw ? <span class="break-all font-mono text-xs text-muted">{t("devices.bt.raw_hex", { hex: groupHex(h().raw) })}</span> : null}
                </li>
              )}
            </For>
          </ol>
        )}
      </DetailSection>
    </div>
  );
}
