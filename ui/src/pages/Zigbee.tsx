// Zigbee2MQTT: bridge status + pairing, device table with per-device actions (rename, reconfigure, interview, OTA,
// remove) and an on-demand network map. Live: re-fetches on every `zigbee2mqtt_updated` WebSocket event.
// i18n: strict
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
import { PERMIT_JOIN_MAX, refreshZigbee, zigbeeApi, zigbeeError, zigbeeStatus, type Z2mBridge, type Z2mDevice } from "../api/zigbee.ts";
import { Empty, FIELD, FIELD_CLASS, LoadError, Loading, PageHeader, Panel } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { ZigbeeNetworkMap } from "../components/ZigbeeNetworkMap.tsx";
import { startPairing, ZigbeePairingDialog } from "../components/ZigbeePairing.tsx";
import { formatNumber, mmss, now, relativeTime } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { zigbeeTypeLabel } from "../components/ZigbeeNetworkMap.tsx";
import { navigate, route } from "../router.ts";
import { Tip } from "../components/Tip.tsx";
import { AdminOnlyPage } from "../components/AdminOnlyPage.tsx";
import { onHubEvent, ticker } from "../components/live.tsx";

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

function hex16(n: number | null | undefined): string {
  return n === null || n === undefined ? "–" : `0x${n.toString(16).padStart(4, "0")}`;
}

/** The Zigbee2MQTT API is admin-only (Admin extractor): others see a notice instead of the page. */
export function Zigbee(_props: Record<string, never> = {}) {
  return (
    <AdminOnlyPage title="Zigbee" subtitle={t("devices.zigbee.subtitle")}>
      {() => <ZigbeePage />}
    </AdminOnlyPage>
  );
}

function ZigbeePage() {
  // ---------- data + live refresh ----------
  clientEffect(() => {
    void refreshZigbee();
  });
  onHubEvent("zigbee2mqtt_updated", () => void refreshZigbee(), { refresh: true });

  const bridge = computed(() => zigbeeStatus()?.bridge ?? null);
  const bridgeOnline = computed(() => bridge()?.state === "online");

  // ---------- permit-join countdown (ticks only while pairing is open) ----------
  const permitEnd = computed(() => (bridge()?.permit_join ? (bridge()?.permit_join_end ?? null) : null));
  const tick = ticker(1000, () => !!permitEnd());
  const remaining = computed(() => {
    const end = permitEnd();
    const at = tick();
    return end && at ? Math.max(0, Math.ceil((end - at) / 1000)) : 0;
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
  // `?pair` (the Add device sheet): start pairing once the bridge is online; the query is dropped.
  clientEffect(() => {
    if (!route().query.has("pair") || !bridgeOnline()) return;
    navigate("/zigbee", { replace: true });
    void untrack(openPairing);
  });
  const permitBusy = signal(false);
  async function permit(duration: number): Promise<void> {
    permitBusy.set(true);
    await attempt(
      () => zigbeeApi.permitJoin(duration),
      duration ? t("devices.zigbee.pair.start_failed") : t("devices.zigbee.pair.stop_failed"),
      duration ? undefined : t("devices.zigbee.pair.stopped"),
    );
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
    const target = renameTarget();
    const name = renameName().trim();
    if (!target || !name) return;
    const ok = await attempt(
      () => zigbeeApi.rename(target.name, name, renameEntities()),
      t("devices.zigbee.rename_failed", { name: target.name }),
      t("devices.zigbee.renamed", { name }),
      renameBusy,
    );
    if (ok !== undefined) {
      renameOpen.set(false);
      void refreshZigbee();
    }
  }

  async function remove(): Promise<void> {
    const target = removeTarget();
    if (!target) return;
    const ok = await attempt(
      () => zigbeeApi.remove(target.name, removeForce()),
      t("devices.zigbee.remove_failed", { name: target.name }),
      t("devices.zigbee.removed", { name: target.name }),
      removeBusy,
    );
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
        await attempt(() => zigbeeApi.reconfigure(row.name), t("devices.zigbee.reconfigure_failed", { name: row.name }), t("devices.zigbee.reconfigured", { name: row.name }));
        return;
      case "interview":
        await attempt(() => zigbeeApi.interview(row.name), t("devices.zigbee.interview_failed", { name: row.name }), t("devices.zigbee.interviewed", { name: row.name }));
        void refreshZigbee();
        return;
      case "ota_check": {
        const r = await attempt(() => zigbeeApi.otaCheck(row.name), t("devices.zigbee.ota_check_failed", { name: row.name }));
        if (r) {
          if (r.updateAvailable) toast.success(t("devices.zigbee.ota_available", { name: row.name }));
          else toast(t("devices.zigbee.ota_current", { name: row.name }));
          void refreshZigbee();
        }
        return;
      }
      case "ota_update": {
        const ok = await confirm({
          title: t("devices.zigbee.ota_q", { name: row.name }),
          body: t("devices.zigbee.ota_body"),
          confirmLabel: t("devices.zigbee.ota_update"),
          danger: false,
        });
        if (!ok) return;
        await attempt(() => zigbeeApi.otaUpdate(row.name), t("devices.zigbee.ota_failed", { name: row.name }), t("devices.zigbee.ota_updating", { name: row.name }));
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
        subtitle={t("devices.zigbee.subtitle")}
        actions={
          configured() ? (
            <Button variant="primary" onPress={() => void openPairing()} isDisabled={!bridgeOnline()}>
              <Icon icon={Plus} size={16} />
              {t("devices.zigbee.add_device")}
            </Button>
          ) : null
        }
      />
      <Switch>
        <Match when={loadState() === "error"}>
          <LoadError message={zigbeeError() ?? ""} onRetry={() => void refreshZigbee()} />
        </Match>
        <Match when={loadState() === "loading"}>
          <Loading label={t("devices.zigbee.loading")} />
        </Match>
        <Match when={loadState() === "unconfigured"}>
            <Empty
              icon={RadioTower}
              title={t("devices.zigbee.not_set_up")}
              description={t("devices.zigbee.not_set_up_hint")}
              action={
                <Button variant="primary" onPress={() => navigate("/integrations?add=zigbee2mqtt")}>
                  {t("devices.zigbee.go_integrations")}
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
                  <Alert.Title>{t("devices.zigbee.mqtt_down")}</Alert.Title>
                  <Alert.Description>{t("devices.zigbee.mqtt_down_hint")}</Alert.Description>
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
              <Tabs.List aria-label={t("devices.zigbee.sections")}>
                <Tabs.Tab id="devices">{t("devices.zigbee.tab_devices")}</Tabs.Tab>
                <Tabs.Tab id="map">{t("devices.zigbee.tab_map")}</Tabs.Tab>
              </Tabs.List>
              <Tabs.Panel id="devices" class="pt-4">
                <div class="mb-4 flex flex-wrap items-center justify-between gap-3">
                  <SearchField class={`w-full sm:max-w-sm ${FIELD_CLASS.searchField}`} value={query} aria-label={t("devices.bt.search")}>
                    <SearchField.Group>
                      <SearchField.SearchIcon />
                      <SearchField.Input placeholder={t("devices.zigbee.search_placeholder")} />
                      <SearchField.ClearButton />
                    </SearchField.Group>
                  </SearchField>
                  <span class="text-sm text-muted">{t("devices.bt.count", { shown: filtered().length, n: rows().length })}</span>
                </div>
                <Switch>
                  <Match when={listView() === "empty"}>
                    <Empty
                      icon={Radio}
                      title={t("devices.zigbee.none")}
                      description={t("devices.zigbee.none_hint")}
                      action={
                        <Button variant="primary" onPress={() => void openPairing()}>
                          <Icon icon={Plus} size={16} />
                          {t("devices.zigbee.add_device")}
                        </Button>
                      }
                    />
                  </Match>
                  <Match when={listView() === "nomatch"}>
                    <Empty icon={SearchX} title={t("devices.bt.no_match")} description={t("devices.zigbee.no_match_hint")} />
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
          <Modal.Heading>{t("devices.zigbee.rename_title")}</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col gap-4">
          <TextField variant={FIELD} label={t("devices.zigbee.friendly_name")} value={renameName} isRequired autoFocus />
          <Checkbox
            variant={FIELD}
            isSelected={renameEntities}
            label={t("devices.zigbee.rename_entities")}
            description={t("devices.zigbee.rename_entities_hint")}
          />
        </Modal.Body>
        <Modal.Footer>
          <Button variant="tertiary" slot="close">
            {t("common.action.cancel")}
          </Button>
          <Button variant="primary" isPending={renameBusy()} isDisabled={!renameName().trim() || renameName().trim() === renameTarget()?.name} onPress={() => void rename()}>
            {t("devices.zigbee.rename")}
          </Button>
        </Modal.Footer>
      </Modal.Content>

      <AlertDialog.Backdrop isOpen={removeOpen}>
        <AlertDialog.Container>
          <AlertDialog.Dialog class="sm:max-w-[440px]">
            <AlertDialog.Header>
              <AlertDialog.Icon status="danger" />
              <AlertDialog.Heading>{t("devices.zigbee.remove_q", { name: removeTarget()?.name ?? "" })}</AlertDialog.Heading>
            </AlertDialog.Header>
            <AlertDialog.Body class="flex flex-col gap-4">
              <p class="text-sm text-muted">{t("devices.zigbee.remove_body")}</p>
              <Checkbox
                variant={FIELD}
                isSelected={removeForce}
                label={t("devices.zigbee.force_remove")}
                description={t("devices.zigbee.force_remove_hint")}
              />
            </AlertDialog.Body>
            <AlertDialog.Footer>
              <Button variant="tertiary" slot="close">
                {t("common.action.cancel")}
              </Button>
              <Button variant="danger" isPending={removeBusy()} onPress={() => void remove()}>
                {t("common.action.remove")}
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
              <h2 class="text-lg font-semibold text-foreground">{t("devices.zigbee.bridge")}</h2>
              {() => {
                const s = b()?.state ?? "unknown";
                return (
                  <Chip size="sm" variant="soft" color={s === "online" ? "success" : s === "offline" ? "danger" : "default"}>
                    {s === "online" ? t("devices.zigbee.online") : s === "offline" ? t("devices.wifi.status.offline") : t("common.state.unknown")}
                  </Chip>
                );
              }}
              {b()?.restart_required && (
                <Chip size="sm" variant="soft" color="warning">
                  {t("devices.zigbee.restart_required")}
                </Chip>
              )}
            </div>
            <p class="text-sm text-muted">
              {t("devices.zigbee.base_topic")} <span class="font-mono">{b()?.base_topic ?? "–"}</span>
              {b()?.version ? ` · ${t("devices.store.version", { version: b()?.version ?? "" })}` : ""}
              {b()?.commit ? ` (${b()?.commit})` : ""}
            </p>
          </div>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          {b()?.frontend_url && (
            <Button variant="secondary" size="sm" onPress={() => window.open(b()?.frontend_url ?? "", "_blank", "noopener")}>
              <Icon icon={ExternalLink} size={14} />
              {t("devices.zigbee.frontend")}
            </Button>
          )}
          {() =>
            props.remaining > 0 ? (
              <>
                <span class="flex items-center gap-2 rounded-full bg-accent-soft px-3 py-1 text-sm font-medium text-accent-soft-foreground">
                  <Icon icon={Radio} size={14} />
                  {t("devices.zigbee.pairing")} · <span class="font-mono tabular-nums" dir="ltr">{mmss(props.remaining)}</span>
                </span>
                <Button variant="secondary" size="sm" isPending={props.busy} onPress={() => props.onStop()}>
                  <Icon icon={Square} size={14} />
                  {t("devices.plugin.stop")}
                </Button>
              </>
            ) : (
              <Button variant="secondary" size="sm" isPending={props.busy} isDisabled={b()?.state !== "online"} onPress={() => props.onPermit()}>
                <Icon icon={Radio} size={14} />
                {t("devices.zigbee.permit_join")}
              </Button>
            )
          }
        </div>
      </div>
      <dl class="mt-4 grid grid-cols-2 gap-x-6 gap-y-3 text-sm sm:grid-cols-4">
        <div>
          <dt class="text-xs text-muted">{t("devices.zigbee.type.coordinator")}</dt>
          <dd class="font-medium text-foreground">{b()?.coordinator?.type ?? "–"}</dd>
        </div>
        <div class="min-w-0">
          <dt class="text-xs text-muted">{t("devices.zigbee.ieee")}</dt>
          <dd class="truncate font-mono text-foreground">{b()?.coordinator?.ieee_address ?? "–"}</dd>
        </div>
        <div class="min-w-0">
          <dt class="text-xs text-muted">{t("devices.device.firmware")}</dt>
          <dd class="truncate text-foreground">{b()?.coordinator?.revision ?? "–"}</dd>
        </div>
        <div>
          <dt class="text-xs text-muted">{t("devices.zigbee.channel_pan")}</dt>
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
        <Table.Content aria-label={t("devices.zigbee.devices_aria")} class="min-w-[960px]">
          <Table.Header>
            <Table.Column isRowHeader id="name">
              {t("devices.device.title")}
            </Table.Column>
            <Table.Column id="type">{t("devices.zigbee.col_type")}</Table.Column>
            <Table.Column id="lqi">{"LQI" /* i18n-ignore */}</Table.Column>
            <Table.Column id="battery">{t("devices.zigbee.col_battery")}</Table.Column>
            <Table.Column id="seen">{t("devices.bt.last_seen")}</Table.Column>
            <Table.Column id="status">{t("devices.zigbee.col_status")}</Table.Column>
            <Table.Column id="ota">{t("devices.device.firmware")}</Table.Column>
            <Table.Column id="actions" class="w-12">
              <span class="sr-only">{t("devices.zigbee.col_actions")}</span>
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
                  <span class="text-muted">{zigbeeTypeLabel(row.type)}</span>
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
                      {formatNumber(row.battery)}%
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
                        {t("devices.wifi.status.offline")}
                      </Chip>
                    ) : row.availability === "online" ? (
                      <Chip size="sm" variant="soft" color="success">
                        {t("devices.zigbee.online")}
                      </Chip>
                    ) : null}
                    {row.interview !== "SUCCESSFUL" && (
                      <Chip size="sm" variant="soft" color={row.interview === "FAILED" ? "danger" : "accent"}>
                        {row.interview === "FAILED"
                          ? t("devices.zigbee.pair.interview_failed")
                          : row.interview === "IN_PROGRESS"
                            ? t("devices.zigbee.pair.interviewing")
                            : t("devices.zigbee.interview_pending")}
                      </Chip>
                    )}
                    {!row.supported && row.interview === "SUCCESSFUL" && (
                      <Chip size="sm" variant="soft" color="warning">
                        {t("devices.zigbee.pair.unsupported")}
                      </Chip>
                    )}
                    {row.disabled && (
                      <Chip size="sm" variant="soft">
                        {t("devices.wifi.status.disabled")}
                      </Chip>
                    )}
                  </div>
                </Table.Cell>
                <Table.Cell>
                  {row.updateState === "updating" ? (
                    <ProgressBar aria-label={t("devices.zigbee.ota_updating", { name: row.name })} class="w-28" size="sm" value={row.updateProgress ?? 0}>
                      <ProgressBar.Output class="text-xs" />
                      <ProgressBar.Track>
                        <ProgressBar.Fill />
                      </ProgressBar.Track>
                    </ProgressBar>
                  ) : row.updateState === "available" ? (
                    <Chip size="sm" variant="soft" color="accent">
                      {t("devices.zigbee.update_available")}
                    </Chip>
                  ) : (
                    <span class="text-muted">–</span>
                  )}
                </Table.Cell>
                <Table.Cell>
                  <Dropdown>
                    <Tip label={t("devices.zigbee.device_actions")}>
                      <Button size="sm" variant="ghost" isIconOnly aria-label={t("devices.integration.actions_for", { name: row.name })}>
                        <Icon icon={EllipsisVertical} size={16} />
                      </Button>
                    </Tip>
                    <Dropdown.Menu aria-label={t("devices.zigbee.device_actions")} onAction={(key: string | number) => props.onAction(row, String(key))}>
                      <Dropdown.Item id="rename" textValue={t("devices.zigbee.rename")}>
                        {t("devices.zigbee.rename")}
                      </Dropdown.Item>
                      <Dropdown.Item id="reconfigure" textValue={t("devices.integration.reconfigure")}>
                        {t("devices.integration.reconfigure")}
                      </Dropdown.Item>
                      <Dropdown.Item id="interview" textValue={t("devices.zigbee.interview")}>
                        {t("devices.zigbee.interview")}
                      </Dropdown.Item>
                      <Dropdown.Item id="ota_check" textValue={t("devices.zigbee.ota_check")}>
                        {t("devices.zigbee.ota_check")}
                      </Dropdown.Item>
                      <Dropdown.Item id="ota_update" textValue={t("devices.zigbee.ota_update")} isDisabled={row.updateState !== "available"}>
                        {t("devices.zigbee.ota_update")}
                      </Dropdown.Item>
                      {row.frontendUrl ? (
                        <Dropdown.Item id="frontend" textValue={t("devices.zigbee.open_frontend")}>
                          {t("devices.zigbee.open_frontend")}
                        </Dropdown.Item>
                      ) : null}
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
