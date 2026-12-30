// i18n: strict
// "Add device" (admins): one sheet for every way a device joins the home, in the order a person tries them:
//   1. Found on your network: discovery results, one tap = that device's pre-filled form (Integrations ?configure=).
//   2. Pair a radio device: Zigbee permit-join (/zigbee?pair), Z-Wave inclusion / Matter commissioning (/zwave|matter/
//      <entry>?add); radios not set up yet link to their integration's setup.
//   3. An ESP32 board plugged into this computer (AddBoard.tsx).
//   4. Add by brand or service: the integration picker (Integrations ?add=<domain>).
// Nothing new on the hub: the existing discovery, Zigbee2MQTT, Z-Wave JS, Matter and integration APIs and pages.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { Skeleton } from "@rivetjs/ui/skeleton";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { ChevronRight, CircuitBoard, Nfc, Plug, Radar, RadioTower, RefreshCw, Store, Waves } from "lucide";
import { api } from "../api/client.ts";
import { discovered, discoveryApi, refreshDiscovered, type Discovered } from "../api/discovery.ts";
import { attempt, isAdmin } from "../api/store.ts";
import type { Integration } from "../api/types.ts";
import { refreshZigbee, zigbeeStatus } from "../api/zigbee.ts";
import { addDeviceOpen, openAddBoard } from "../lib/addDevice.ts";
import type { IconData } from "../lib/icons.ts";
import { t } from "../lib/i18n.ts";
import { navigate } from "../router.ts";
import { IntegrationPicker } from "./IntegrationPicker.tsx";

const ZIGBEE = "zigbee2mqtt";
const ZWAVE = "zwave_js";
const MATTER = "matter";
const FOUND_FIRST = 4;

/** A radio the hub can pair through (ready) or could, once its integration is set up. */
interface Radio {
  id: string;
  name: string;
  detail: string;
  icon: IconData;
  path: string;
  ready: boolean;
}

function go(path: string): void {
  addDeviceOpen.set(false);
  navigate(path);
}

function Heading(props: { icon: IconData; title: string; hint?: string; actions?: Content }) {
  return (
    <div class="mb-2 flex items-start gap-2">
      <Icon icon={props.icon} size={16} class="mt-0.5 shrink-0 text-muted" />
      <div class="min-w-0 flex-1">
        <h3 class="text-sm font-semibold text-foreground">{props.title}</h3>
        {props.hint && <p class="text-xs text-muted">{props.hint}</p>}
      </div>
      {props.actions}
    </div>
  );
}

/** One tappable row (device, radio): icon, name, detail, chevron. */
function Row(props: { icon: IconData; name: string; detail: string; onPress: () => void; muted?: boolean; id?: string }) {
  return (
    <li>
      <button
        type="button"
        id={props.id}
        class="flex w-full min-w-0 items-center gap-3 rounded-xl px-2 py-2.5 text-start transition-colors hover:bg-default focus-visible:bg-default focus-visible:outline-none"
        onClick={() => props.onPress()}
      >
        <span class={["flex size-9 shrink-0 items-center justify-center rounded-xl", props.muted ? "bg-default text-muted" : "bg-accent-soft text-accent-soft-foreground"]}>
          <Icon icon={props.icon} size={18} />
        </span>
        <span class="min-w-0 flex-1">
          <span class="block truncate text-sm font-medium text-foreground" dir="auto">{props.name}</span>
          <span class="block truncate text-xs text-muted" dir="auto">{props.detail}</span>
        </span>
        <Icon icon={ChevronRight} size={16} class="shrink-0 text-muted rtl:-scale-x-100" />
      </button>
    </li>
  );
}

function FoundSection() {
  const scanning = signal(false);
  const found = computed(() => (discovered() ?? []).filter((d) => !d.ignored));
  // a few first, so pairing and brands stay in view; the rest on request
  const showAll = signal(false);
  const shown = computed(() => (showAll() ? found() : found().slice(0, FOUND_FIRST)));
  const scan = async () => {
    scanning.set(true);
    await attempt(() => discoveryApi.scan(), t("devices.discovered.scan_failed"));
    // answers trickle in over a few seconds; the live event refreshes the list too
    setTimeout(() => void refreshDiscovered().finally(() => scanning.set(false)), 4000);
  };
  const detail = (d: Discovered) => [d.integration, d.host ?? d.properties.address].filter(Boolean).join(" · ");
  return (
    <section>
      <Heading
        icon={Radar}
        title={t("shell.add_device.found")}
        hint={t("shell.add_device.found_hint")}
        actions={
          <Button size="sm" variant="ghost" isPending={scanning()} onPress={() => void scan()}>
            <Icon icon={RefreshCw} size={14} />
            {t("devices.discovered.scan")}
          </Button>
        }
      />
      {() =>
        discovered() === null ? (
          <Skeleton class="h-12 w-full rounded-xl" />
        ) : !found().length ? (
          <Alert status="default"><Alert.Indicator /><Alert.Content><Alert.Description>{scanning() ? t("shell.add_device.scanning") : t("shell.add_device.found_none")}</Alert.Description></Alert.Content></Alert>
        ) : (
          <>
          <ul class="-mx-2 flex flex-col">
            <For each={shown()} by={(d) => d.id}>
              {(d) => (
                <Row
                  icon={d().kind === "plugin" ? Plug : Radar}
                  name={d().name}
                  detail={detail(d())}
                  onPress={() => go(`/integrations?configure=${encodeURIComponent(d().id)}`)}
                />
              )}
            </For>
          </ul>
          {found().length > shown().length && (
            <Button size="sm" variant="ghost" class="-ms-2" onPress={() => showAll.set(true)}>
              {t("shell.add_device.show_all", { n: found().length })}
            </Button>
          )}
          </>
        )
      }
    </section>
  );
}

function RadioSection(props: { integrations: () => Integration[] | null }) {
  const radios = computed((): Radio[] | null => {
    const list = props.integrations();
    const z = zigbeeStatus();
    if (!list || !z) return null;
    const out: Radio[] = [];
    const known = (domain: string) => list.some((i) => i.domain === domain);
    if (z.configured)
      out.push({
        id: ZIGBEE,
        name: "Zigbee", // i18n-ignore (product name)
        detail: z.bridge?.state === "online" ? t("shell.add_device.zigbee_ready") : t("shell.add_device.radio_offline"),
        icon: RadioTower,
        path: "/zigbee?pair=1",
        ready: true,
      });
    for (const [domain, name, icon, route] of [
      [ZWAVE, "Z-Wave", Waves, "zwave"], // i18n-ignore (product name)
      [MATTER, "Matter", Nfc, "matter"], // i18n-ignore (product name)
    ] as const) {
      const entries = list.find((i) => i.domain === domain)?.entries.filter((e) => e.state === "loaded") ?? [];
      for (const e of entries)
        out.push({
          id: e.entry_id,
          name: entries.length > 1 ? `${name} · ${e.title}` : name,
          detail: domain === ZWAVE ? t("shell.add_device.zwave_ready") : t("shell.add_device.matter_ready"),
          icon,
          path: `/${route}/${encodeURIComponent(e.entry_id)}?add=1`,
          ready: true,
        });
    }
    // Radios the hub supports but that are not set up: where to set them up.
    const setUp = (domain: string, name: string, icon: IconData) => {
      if (!known(domain)) return;
      if (domain === ZIGBEE ? z.configured : list.find((i) => i.domain === domain)?.entries.length) return;
      out.push({ id: `setup:${domain}`, name, detail: t("shell.add_device.radio_setup"), icon, path: `/integrations?add=${domain}`, ready: false });
    };
    setUp(ZIGBEE, "Zigbee", RadioTower); // i18n-ignore (product name)
    setUp(ZWAVE, "Z-Wave", Waves); // i18n-ignore (product name)
    setUp(MATTER, "Matter", Nfc); // i18n-ignore (product name)
    return out;
  });
  const ready = computed(() => (radios() ?? []).filter((r) => r.ready));
  const notReady = computed(() => (radios() ?? []).filter((r) => !r.ready));
  return (
    <section>
      <Heading icon={RadioTower} title={t("shell.add_device.pair")} hint={t("shell.add_device.pair_hint")} />
      {() =>
        radios() === null ? (
          <Skeleton class="h-12 w-full rounded-xl" />
        ) : (
          <>
            {ready().length > 0 && (
              <ul class="-mx-2 flex flex-col">
                <For each={ready()} by={(r) => r.id}>
                  {(r) => <Row id={`add-device-radio-${r().id}`} icon={r().icon} name={r().name} detail={r().detail} onPress={() => go(r().path)} />}
                </For>
              </ul>
            )}
            {notReady().length > 0 && (
              <>
                <p class="mt-1 text-xs text-muted">{ready().length ? t("shell.add_device.more_radios") : t("shell.add_device.no_radio")}</p>
                <ul class="-mx-2 flex flex-col">
                  <For each={notReady()} by={(r) => r.id}>
                    {(r) => <Row muted icon={r().icon} name={r().name} detail={r().detail} onPress={() => go(r().path)} />}
                  </For>
                </ul>
              </>
            )}
            {!ready().length && !notReady().length && <Alert status="default"><Alert.Indicator /><Alert.Content><Alert.Description>{t("shell.add_device.no_radio")}</Alert.Description></Alert.Content></Alert>}
          </>
        )
      }
    </section>
  );
}

function BrandSection(props: { integrations: () => Integration[] | null }) {
  const query = signal("");
  return (
    <section>
      <Heading icon={Store} title={t("shell.add_device.brand")} hint={t("shell.add_device.brand_hint")} />
      {() =>
        props.integrations() === null ? (
          <Skeleton class="h-10 w-full rounded-xl" />
        ) : (
          untrack(() => <IntegrationPicker integrations={() => props.integrations() ?? []} query={query} limit={8} onPick={(i) => go(`/integrations?add=${encodeURIComponent(i.domain)}`)} />)
        )
      }
    </section>
  );
}

/** Mounted on the first open (Shell) and kept, so closing animates. Fresh data on every open. */
export function AddDeviceSheet() {
  const integrations = signal<Integration[] | null>(null);
  clientEffect(() => {
    if (!addDeviceOpen() || !isAdmin()) return;
    untrack(() => {
      void refreshDiscovered();
      void refreshZigbee();
      api.integrations().then(
        (l) => integrations.set(l),
        () => integrations.set(integrations() ?? []),
      );
    });
  });
  return (
    <Show when={isAdmin()}>
      <Modal.Content isOpen={addDeviceOpen} size="md" scroll="inside">
        <Modal.Header>
          <Modal.Heading>{t("shell.add_device.title")}</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col gap-6 pb-2">
          <FoundSection />
          <RadioSection integrations={integrations} />
          <ul class="-mx-2 flex flex-col">
            <Row id="add-device-board" icon={CircuitBoard} name={t("devices.board.row")} detail={t("devices.board.row_hint")} onPress={openAddBoard} />
          </ul>
          <BrandSection integrations={integrations} />
        </Modal.Body>
      </Modal.Content>
    </Show>
  );
}
