// Entity detail dialog: full controls, recent history and entity settings (name, area, icon, hidden).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { DescriptionList } from "@rivetjs/ui/description-list";
import { Modal } from "@rivetjs/ui/modal";
import { Pick } from "./Pick.tsx";
import { SmartMowing } from "./SmartMowing.tsx";
import { Segment } from "@rivetjs/ui/segment";
import { Switch } from "@rivetjs/ui/switch";
import { Tabs } from "@rivetjs/ui/tabs";
import { TextField } from "@rivetjs/ui/textfield";
import { Cpu, Save } from "lucide";
import { api } from "../api/client.ts";
import { areas, devices, attempt, callService, domainOf, entityAreaId, entityName, isUnavailable, registryById, upsertRegistry, areaById } from "../api/store.ts";
import { entity } from "../api/ws.ts";
import { dateTime, formatState, isActive, isNumeric, relativeTime } from "../lib/format.ts";
import { entityIcon } from "../lib/icons.ts";
import {
  CoverButtons,
  CoverPositionSlider,
  EntitySlider,
  EntityToggle,
  LockButton,
  NumberControl,
  RunButton,
  SelectControl,
  TOGGLE_DOMAINS,
  TriggerAutomationButton,
} from "./controls.tsx";
import { coverHasPosition, coverHasTilt, num } from "../widgets/caps.ts";
import { LightPanel, ThermostatPanel } from "../widgets/components.tsx";
import { FanControls } from "../widgets/fan/Fan.tsx";
import { MediaControls } from "../widgets/media/Media.tsx";
import { RemotePanel } from "../widgets/remote/Remote.tsx";
import { AlarmPanel } from "../widgets/helpers/Alarm.tsx";
import { UpdatePanel, ValveControls } from "../widgets/helpers/Misc.tsx";
import { TimerPanel } from "../widgets/helpers/Timer.tsx";
import { TodoList } from "../widgets/helpers/Todo.tsx";
import { Agenda } from "../widgets/helpers/Calendar.tsx";
import { VacuumControls } from "../widgets/helpers/Vacuum.tsx";
import { EventSummary, HumidifierControls, ImageView, LawnMowerControls, WaterHeaterControls } from "../widgets/helpers/Appliances.tsx";
import { WidgetSettings } from "../widgets/WidgetSettings.tsx";
import { CameraPanel } from "../widgets/camera/index.tsx";
import { detailDevice, detailEntity, detailOpen, openDevice } from "./entityDialog.ts";
import { DeviceDetailBody } from "./DeviceDetail.tsx";
import { HistoryChart } from "./HistoryChart.tsx";
import { FIELD } from "./common.tsx";

export function EntityDetailHost() {
  return (
    <Modal.Content isOpen={detailOpen} size="lg" scroll="inside" placement="center">
      {() => {
        const dev = detailDevice();
        if (dev) return untrack(() => <DeviceDetailBody deviceId={dev} />);
        const id = detailEntity();
        return id ? untrack(() => <EntityDetailBody entityId={id} />) : null;
      }}
    </Modal.Content>
  );
}

function EntityDetailBody(props: { entityId: string }) {
  const st = entity(props.entityId);
  const domain = domainOf(props.entityId);
  const name = computed(() => entityName(props.entityId, st()));
  const icon = computed(() => entityIcon(props.entityId, st(), registryById().get(props.entityId)?.icon));
  const area = computed(() => {
    const a = entityAreaId(props.entityId);
    return a ? areaById().get(a)?.name : undefined;
  });
  const device = computed(() => {
    const d = registryById().get(props.entityId)?.device_id;
    return d ? devices().find((x) => x.id === d) : undefined;
  });

  return (
    <>
      <Modal.Header>
        <div class="flex items-center gap-3">
          <div
            class={[
              "flex size-11 shrink-0 items-center justify-center rounded-xl",
              isActive(st()) ? "bg-accent-soft text-accent-soft-foreground" : "bg-default text-muted",
            ]}
          >
            <Icon icon={icon()} size={22} />
          </div>
          <div class="min-w-0">
            <Modal.Heading class="truncate">{name()}</Modal.Heading>
            <p class="truncate text-xs text-muted">
              {props.entityId}
              {area() ? ` · ${area()}` : ""}
            </p>
            {device() && (
              <button type="button" class="mt-0.5 inline-flex max-w-full items-center gap-1 truncate text-xs font-medium text-accent hover:underline" onClick={() => openDevice(device()!.id)}>
                <Icon icon={Cpu} size={12} />
                {device()!.name}
              </button>
            )}
          </div>
        </div>
      </Modal.Header>
      <Modal.Body class="pb-2">
        <div class="mb-4 flex items-end justify-between gap-3">
          <div>
            <p class="text-3xl font-semibold tracking-tight text-foreground">{formatState(st())}</p>
            <p class="text-xs text-muted">Changed {relativeTime(st()?.last_changed)}</p>
          </div>
          {TOGGLE_DOMAINS.has(domain) && <EntityToggle state={st} label={name()} size="lg" />}
        </div>
        <Tabs class="w-full">
          <Tabs.List aria-label="Entity sections">
            <Tabs.Tab id="controls">Controls</Tabs.Tab>
            <Tabs.Tab id="history">History</Tabs.Tab>
            <Tabs.Tab id="widget">Widget</Tabs.Tab>
            <Tabs.Tab id="attributes">Attributes</Tabs.Tab>
            <Tabs.Tab id="settings">Settings</Tabs.Tab>
          </Tabs.List>
          <Tabs.Panel id="controls" class="pt-4">
            {() => <DetailControls entityId={props.entityId} />}
          </Tabs.Panel>
          <Tabs.Panel id="history" class="pt-4">
            {() => <DetailHistory entityId={props.entityId} />}
          </Tabs.Panel>
          <Tabs.Panel id="widget" class="pt-4">
            {() => <WidgetSettings entityId={props.entityId} />}
          </Tabs.Panel>
          <Tabs.Panel id="attributes" class="pt-4">
            {() => <DetailAttributes entityId={props.entityId} />}
          </Tabs.Panel>
          <Tabs.Panel id="settings" class="pt-4">
            {() => <DetailSettings entityId={props.entityId} />}
          </Tabs.Panel>
        </Tabs>
      </Modal.Body>
      <Modal.Footer>
        <Button slot="close" variant="secondary">
          Close
        </Button>
      </Modal.Footer>
    </>
  );
}

function DetailControls(props: { entityId: string }) {
  const st = entity(props.entityId);
  const domain = domainOf(props.entityId);
  const body = () => {
    switch (domain) {
      case "light":
        return <LightPanel entityId={props.entityId} />;
      case "fan":
        return <FanControls entityId={props.entityId} />;
      case "cover":
        return (
          <div class="flex flex-col gap-5">
            <CoverButtons state={st} size="md" />
            {coverHasPosition(st()) && <CoverPositionSlider state={st} />}
            {coverHasTilt(st()) && (
              <EntitySlider
                label="Tilt"
                value={() => num(st()?.attributes.current_tilt_position) ?? 0}
                showOutput
                format={(n) => `${n}%`}
                onCommit={(v) =>
                  void callService("cover", "set_cover_tilt_position", {
                    entity_id: props.entityId,
                    tilt_position: v,
                  })
                }
              />
            )}
          </div>
        );
      case "climate":
        return <ThermostatPanel entityId={props.entityId} />;
      case "remote":
        return <RemotePanel entityId={props.entityId} />;
      case "lock":
        return <LockButton state={st} size="md" />;
      case "timer":
        return <TimerPanel entityId={props.entityId} />;
      case "alarm_control_panel":
        return <AlarmPanel entityId={props.entityId} />;
      case "todo":
        return <TodoList entityId={props.entityId} maxHeight="max-h-80" />;
      case "calendar":
        return <Agenda entityId={props.entityId} maxHeight="max-h-80" />;
      case "vacuum":
        return <VacuumControls entityId={props.entityId} size="md" />;
      case "humidifier":
        return <HumidifierControls entityId={props.entityId} />;
      case "water_heater":
        return <WaterHeaterControls entityId={props.entityId} size="md" />;
      case "lawn_mower":
        return (
          <div class="flex flex-col gap-4">
            <LawnMowerControls entityId={props.entityId} size="md" />
            <SmartMowing entityId={props.entityId} />
          </div>
        );
      case "event":
        return <EventSummary entityId={props.entityId} />;
      case "image":
        return <ImageView entityId={props.entityId} />;
      case "valve":
        return <ValveControls entityId={props.entityId} size="md" />;
      case "update":
        return <UpdatePanel entityId={props.entityId} />;
      case "media_player":
        return (
          <div class="flex flex-col gap-5">
            {st()?.attributes.media_title && (
              <div class="flex items-center gap-3">
                {st()?.attributes.entity_picture && <img src={String(st()!.attributes.entity_picture)} alt="" class="size-16 rounded-xl object-cover" />}
                <div class="min-w-0">
                  <p class="truncate font-medium">{st()!.attributes.media_title}</p>
                  <p class="truncate text-sm text-muted">{st()!.attributes.media_artist ?? ""}</p>
                </div>
              </div>
            )}
            <MediaControls entityId={props.entityId} large />
          </div>
        );
      case "select":
      case "input_select":
        return <SelectControl state={st} label="Option" />;
      case "number":
      case "input_number":
        return <NumberControl state={st} showOutput />;
      case "button":
      case "input_button":
      case "scene":
      case "script":
        return <RunButton state={st} size="md" />;
      case "automation":
        return (
          <div class="flex flex-wrap items-center gap-3">
            <TriggerAutomationButton state={st} />
            <a
              class="text-sm text-accent hover:underline"
              href={`#/automations/edit/${encodeURIComponent(String(st()?.attributes.id ?? props.entityId.split(".")[1]))}`}
              onClick={() => detailOpen.set(false)}
            >
              Open in editor
            </a>
          </div>
        );
      case "camera":
        return <CameraPanel entityId={props.entityId} />;
      default:
        return TOGGLE_DOMAINS.has(domain) ? (
          <p class="text-sm text-muted">Use the switch above to turn it on or off.</p>
        ) : (
          <p class="text-sm text-muted">This entity is read-only. See History and Attributes for details.</p>
        );
    }
  };
  return <div class={isUnavailable(st()) ? "pointer-events-none opacity-60" : ""}>{body()}</div>;
}

function DetailHistory(props: { entityId: string }) {
  const st = entity(props.entityId);
  const hours = signal<string | number | null>("24");
  return (
    <div class="flex flex-col gap-3">
      <Segment aria-label="History range" size="sm" selectedKey={hours}>
        <Segment.Item id="1">1 h</Segment.Item>
        <Segment.Item id="6">6 h</Segment.Item>
        <Segment.Item id="24">24 h</Segment.Item>
        <Segment.Item id="168">7 d</Segment.Item>
      </Segment>
      <HistoryChart
        entityId={props.entityId}
        hours={Number(hours() ?? 24)}
        attribute={domainOf(props.entityId) === "climate" ? "current_temperature" : undefined}
        unit={domainOf(props.entityId) === "climate" ? "°" : st() && isNumeric(st()!.state) ? st()!.attributes.unit_of_measurement : undefined}
        height={180}
      />
    </div>
  );
}

function DetailAttributes(props: { entityId: string }) {
  const st = entity(props.entityId);
  const rows = computed(() => {
    const s = st();
    if (!s) return [];
    return [
      ["State", s.state],
      ["Last changed", dateTime(s.last_changed)],
      ["Last updated", dateTime(s.last_updated)],
      ...Object.entries(s.attributes).map(([k, v]) => [k, typeof v === "object" ? JSON.stringify(v) : String(v)]),
    ];
  });
  return (
    <DescriptionList class="text-sm">
      {() =>
        rows().map(([k, v]) => (
          <DescriptionList.Item>
            <DescriptionList.Term>{k}</DescriptionList.Term>
            <DescriptionList.Details class="break-all font-mono text-xs">{v}</DescriptionList.Details>
          </DescriptionList.Item>
        ))
      }
    </DescriptionList>
  );
}

function DetailSettings(props: { entityId: string }) {
  const reg = untrack(() => registryById().get(props.entityId));
  const name = signal(reg?.name ?? "");
  const icon = signal(reg?.icon ?? "");
  const areaId = signal(reg?.area_id ?? "");
  const hidden = signal(!!reg?.hidden);
  const saving = signal(false);
  const areaItems = computed(() => [{ value: "", label: "No area" }, ...areas().map((a) => ({ value: a.id, label: a.name }))]);

  const save = async () => {
    saving.set(true);
    const updated = await attempt(
      () =>
        api.updateEntity(props.entityId, {
          name: name().trim() || null,
          icon: icon().trim() || null,
          area_id: areaId() || null,
          hidden: hidden(),
        }),
      "Could not save entity settings",
      "Entity settings saved",
    );
    if (updated) upsertRegistry(updated);
    saving.set(false);
  };

  return (
    <div class="flex flex-col gap-4">
      {!reg && (
        <Chip color="warning" variant="soft" class="self-start">
          Not in the entity registry: settings may not be saved
        </Chip>
      )}
      <TextField variant={FIELD} label="Name" value={name} placeholder={entityName(props.entityId)} description="Leave empty to use the integration's name." />
      <Pick variant={FIELD} label="Area" items={areaItems()} value={areaId} />
      <TextField variant={FIELD} label="Icon" value={icon} placeholder="e.g. lightbulb, sofa, thermometer" description="A lucide icon name." />
      <Switch isSelected={hidden} label="Hide from the overview" />
      <div>
        <Button variant="primary" isPending={saving()} onPress={save}>
          <Icon icon={Save} size={16} />
          Save
        </Button>
      </div>
    </div>
  );
}
