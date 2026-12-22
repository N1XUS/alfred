// "Add device" dialog for Zigbee2MQTT: opens pairing (permit_join), shows the countdown and a live list of devices
// joining / being interviewed, fed by `zigbee2mqtt_event` WebSocket events while the dialog is open.
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { signal, type Signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Modal } from "@rivetjs/ui/modal";
import { Spinner } from "@rivetjs/ui/spinner";
import { CircleCheck, CircleX, Radio, TimerOff } from "lucide";
import { attempt } from "../api/store.ts";
import { connection } from "../api/ws.ts";
import { PERMIT_JOIN_MAX, refreshZigbee, zigbeeApi, type Z2mLiveEvent } from "../api/zigbee.ts";
import { mmss } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { onHubEvent } from "./live.tsx";

type JoinStatus = "joined" | "interviewing" | "successful" | "failed";

interface JoinedDevice {
  ieee: string;
  name: string;
  status: JoinStatus;
  model: string | null;
  vendor: string | null;
  description: string | null;
  supported: boolean | null;
}

/** Fold one `zigbee2mqtt_event` into the joined list (pure). */
function applyJoinEvent(list: JoinedDevice[], ev: Z2mLiveEvent): JoinedDevice[] {
  const d = ev.data ?? {};
  const ieee = d.ieee_address ?? d.friendly_name;
  if (!ieee) return list;
  let status: JoinStatus | null = null;
  if (ev.type === "device_joined") status = "joined";
  else if (ev.type === "device_interview") {
    if (d.status === "started") status = "interviewing";
    else if (d.status === "successful") status = "successful";
    else if (d.status === "failed") status = "failed";
  }
  if (!status) return list;
  const prev = list.find((x) => x.ieee === ieee);
  const def = d.definition ?? null;
  const next: JoinedDevice = {
    ieee,
    name: d.friendly_name ?? prev?.name ?? ieee,
    // A late "joined" (rejoin) must not undo interview progress.
    status: status === "joined" && prev ? prev.status : status,
    model: def?.model ?? prev?.model ?? null,
    vendor: def?.vendor ?? prev?.vendor ?? null,
    description: def?.description ?? prev?.description ?? null,
    supported: typeof d.supported === "boolean" ? d.supported : (prev?.supported ?? null),
  };
  return prev ? list.map((x) => (x.ieee === ieee ? next : x)) : [next, ...list];
}

export function ZigbeePairingDialog(props: { open: Signal<boolean>; remaining: () => number }) {
  const joined = signal<JoinedDevice[]>([]);

  // Fresh list each time the dialog opens.
  clientEffect(() => {
    if (props.open()) joined.set([]);
  });

  onHubEvent(
    "zigbee2mqtt_event",
    (raw) => {
      const ev = ((raw as { data?: unknown })?.data ?? raw) as Z2mLiveEvent;
      joined.update((l) => applyJoinEvent(l, ev));
      if (ev.type === "device_interview" && ev.data?.status !== "started") void refreshZigbee();
    },
    { when: () => props.open() },
  );

  async function stopAndClose(): Promise<void> {
    await attempt(() => zigbeeApi.permitJoin(0), t("devices.zigbee.pair.stop_failed"), t("devices.zigbee.pair.stopped"));
    void refreshZigbee();
    props.open.set(false);
  }

  async function restart(): Promise<void> {
    await attempt(() => zigbeeApi.permitJoin(PERMIT_JOIN_MAX), t("devices.zigbee.pair.start_failed"));
    void refreshZigbee();
  }

  return (
    <Modal.Content isOpen={props.open} size="md" scroll="inside" placement="center">
      <Modal.Header>
        <Modal.Icon class="bg-accent-soft text-accent-soft-foreground">
          <Icon icon={Radio} size={20} />
        </Modal.Icon>
        <Modal.Heading>{t("devices.zigbee.pair.title")}</Modal.Heading>
      </Modal.Header>
      <Modal.Body class="flex flex-col gap-4">
        {() =>
          props.remaining() > 0 ? (
            <Alert status="accent" class="items-center">
              <Alert.Indicator>
                <Spinner size="md" />
              </Alert.Indicator>
              <Alert.Content class="flex-1">
                <Alert.Title>{t("devices.zigbee.pair.open")}</Alert.Title>
                <Alert.Description>{t("devices.zigbee.pair.open_hint")}</Alert.Description>
              </Alert.Content>
              <span class="font-mono text-2xl font-semibold tabular-nums" dir="ltr">{mmss(props.remaining())}</span>
            </Alert>
          ) : (
            <Alert status="default" class="items-center">
              <Alert.Indicator>
                <Icon icon={TimerOff} size={16} />
              </Alert.Indicator>
              <Alert.Content class="flex-1">
                <Alert.Title>{t("devices.zigbee.pair.closed")}</Alert.Title>
                <Alert.Description>{t("devices.zigbee.pair.closed_hint")}</Alert.Description>
              </Alert.Content>
              <Button size="sm" variant="secondary" onPress={() => void restart()}>
                {t("devices.zigbee.pair.open_again")}
              </Button>
            </Alert>
          )
        }
        <div>
          <p class="mb-2 text-sm font-semibold text-foreground">{t("devices.zigbee.pair.new_devices")}</p>
          {() =>
            joined().length === 0 ? (
              <p class="rounded-xl border border-dashed border-separator px-4 py-6 text-center text-sm text-muted">
                {t("devices.zigbee.pair.waiting")}
              </p>
            ) : null
          }
          <ul class="flex flex-col gap-2">
            <For each={joined} by={(d) => d.ieee}>
              {(d) => (
                <li class="flex items-center gap-3 rounded-xl border border-separator px-3 py-2">
                  <div class="flex size-8 shrink-0 items-center justify-center">
                    {() =>
                      d().status === "successful" ? (
                        <Icon icon={CircleCheck} size={20} class="text-success" />
                      ) : d().status === "failed" ? (
                        <Icon icon={CircleX} size={20} class="text-danger" />
                      ) : (
                        <Spinner size="sm" />
                      )
                    }
                  </div>
                  <div class="min-w-0 flex-1">
                    <p class="truncate font-medium text-foreground">{d().name}</p>
                    <p class="truncate text-xs text-muted">
                      {d().vendor || d().model ? `${d().vendor ?? ""} ${d().model ?? ""}`.trim() : d().ieee}
                      {d().description ? ` · ${d().description}` : ""}
                    </p>
                  </div>
                  {() => {
                    const s = d().status;
                    if (s === "successful")
                      return d().supported === false ? (
                        <Chip size="sm" variant="soft" color="warning">
                          {t("devices.zigbee.pair.unsupported")}
                        </Chip>
                      ) : (
                        <Chip size="sm" variant="soft" color="success">
                          {t("devices.zigbee.pair.ready")}
                        </Chip>
                      );
                    if (s === "failed")
                      return (
                        <Chip size="sm" variant="soft" color="danger">
                          {t("devices.zigbee.pair.interview_failed")}
                        </Chip>
                      );
                    return (
                      <Chip size="sm" variant="soft" color="accent">
                        {s === "joined" ? t("devices.zigbee.pair.joined") : t("devices.zigbee.pair.interviewing")}
                      </Chip>
                    );
                  }}
                </li>
              )}
            </For>
          </ul>
        </div>
        {() =>
          connection() !== "connected" ? (
            <Alert status="warning">
              <Alert.Indicator />
              <Alert.Content>
                <Alert.Title>{t("devices.zigbee.pair.paused")}</Alert.Title>
                <Alert.Description>{t("devices.zigbee.pair.paused_hint")}</Alert.Description>
              </Alert.Content>
            </Alert>
          ) : null
        }
      </Modal.Body>
      <Modal.Footer>
        {() =>
          props.remaining() > 0 ? (
            <Button variant="tertiary" onPress={() => void stopAndClose()}>
              {t("devices.zigbee.pair.stop")}
            </Button>
          ) : null
        }
        <Button slot="close">{props.remaining() > 0 ? t("devices.zigbee.pair.close_keep") : t("common.action.done")}</Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

/** Open pairing for the maximum duration (toasts on failure). */
export function startPairing(): Promise<unknown> {
  return attempt(() => zigbeeApi.permitJoin(PERMIT_JOIN_MAX), t("devices.zigbee.pair.start_failed")).then((r) => {
    void refreshZigbee();
    return r;
  });
}
