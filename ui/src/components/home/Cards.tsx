// i18n: strict
// Small glass cards over the house: a room, a device, or a metric chip's detail. One metric, at most 1–2 actions;
// anything else goes through the composer ("Ask Alfred") or the full entity dialog.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { ArrowDown, ArrowUp, ChevronRight, Droplet, Flame, Lightbulb, Lock, LockOpen, Minus, Plus, SlidersHorizontal, User, UserX, X } from "lucide";
import { Disclosure } from "@rivetjs/ui/disclosure";
import { Switch } from "@rivetjs/ui/switch";
import { fmtTemp, heating, heatingCall } from "../../api/heating.ts";
import { house, type DRoom } from "../../api/house.ts";
import { areaById, callService, domainOf, entityAreaId, entityName, isUnavailable } from "../../api/store.ts";
import type { State } from "../../api/types.ts";
import { entity, entityIds } from "../../api/ws.ts";
import { groupDevices, roomStatus, stripRoom } from "./roomStatus.ts";
import { formatNumber, formatState, now } from "../../lib/format.ts";
import { openEntity } from "../entityDialog.ts";
import type { RoomLive } from "../house/live.ts";
import { Tip } from "../Tip.tsx";
import { t } from "../../lib/i18n.ts";

export function GlassCard(props: { title: Content; subtitle?: Content; onClose: () => void; children?: Content; label: string; aside?: Content }) {
  return (
    <section class="home-card glass flex max-h-full min-h-0 w-full flex-col overflow-hidden rounded-3xl" aria-label={props.label}>
      <span class="home-card__handle" aria-hidden="true" />
      <header class="flex items-start gap-2 pb-1 ps-4 pe-2 pt-3">
        <div class="min-w-0 flex-1">
          <h2 class="truncate text-[15px] font-semibold tracking-tight text-foreground">{props.title}</h2>
          {props.subtitle && <p class="truncate text-xs text-muted">{props.subtitle}</p>}
        </div>
        {props.aside}
        <Tip label={t("common.action.close")}>
          <Button size="sm" variant="ghost" isIconOnly aria-label={t("common.action.close")} onPress={() => props.onClose()}>
            <Icon icon={X} size={16} />
          </Button>
        </Tip>
      </header>
      <div class="min-h-0 overflow-y-auto overscroll-contain px-4 pb-4">{props.children}</div>
    </section>
  );
}

/** Big number + unit, the one metric of a card. */
function BigValue(props: { value: Content; unit?: Content; aside?: Content }) {
  return (
    <div class="flex items-end justify-between gap-3 py-2">
      <p class="font-display text-4xl font-light leading-none tracking-tight tabular-nums text-foreground">
        {props.value}
        {props.unit && <span class="ms-0.5 align-top text-lg text-muted">{props.unit}</span>}
      </p>
      {props.aside}
    </div>
  );
}

// Same domains as controls.tsx TOGGLE_DOMAINS (kept local so the home chunk does not pull sliders / selects).
const TOGGLE = new Set(["light", "switch", "fan", "input_boolean", "automation", "siren", "humidifier"]);

/** The single primary control of a device, if it has one. */
export function DeviceAction(props: { entityId: string }) {
  const st = () => entity(props.entityId)();
  const d = domainOf(props.entityId);
  const name = entityName(props.entityId);
  const off = () => isUnavailable(st());
  const call = (service: string) => void callService(d, service, { entity_id: props.entityId });
  if (TOGGLE.has(d))
    return (
      <Switch aria-label={t("home.device.toggle", { name })} size="sm" isSelected={() => st()?.state === "on"} isDisabled={() => off()} onChange={() => call(st()?.state === "on" ? "turn_off" : "turn_on")}>
        <Switch.Content>
          <Switch.Control>
            <Switch.Thumb />
          </Switch.Control>
        </Switch.Content>
      </Switch>
    );
  if (d === "cover")
    return (
      <span class="flex gap-1">
        <Tip label={t("common.action.open")}>
          <Button isIconOnly size="sm" variant="secondary" aria-label={t("home.device.open_named", { name })} isDisabled={off()} onPress={() => call("open_cover")}>
            <Icon icon={ArrowUp} size={16} />
          </Button>
        </Tip>
        <Tip label={t("common.action.close")}>
          <Button isIconOnly size="sm" variant="secondary" aria-label={t("home.device.close_named", { name })} isDisabled={off()} onPress={() => call("close_cover")}>
            <Icon icon={ArrowDown} size={16} />
          </Button>
        </Tip>
      </span>
    );
  if (d === "lock")
    return (
      <Button size="sm" variant="secondary" class="rounded-full" isDisabled={off()} onPress={() => call(st()?.state === "locked" ? "unlock" : "lock")}>
        <Icon icon={st()?.state === "locked" ? LockOpen : Lock} size={14} />
        {st()?.state === "locked" ? t("home.device.unlock") : t("home.device.lock")}
      </Button>
    );
  return null;
}

export function DeviceRow(props: { entityId: string; onOpen?: (id: string) => void; label?: string }) {
  const st = () => entity(props.entityId)();
  return (
    <li class="flex min-h-11 items-center gap-2 py-1">
      <Button
        variant="ghost"
        size="sm"
        class="-ms-2 h-auto min-w-0 flex-1 justify-start gap-1 py-1.5 text-start font-normal"
        onPress={() => (props.onOpen ? props.onOpen(props.entityId) : openEntity(props.entityId))}
      >
        <span class="min-w-0 flex-1">
          <span class="block truncate text-sm text-foreground">{props.label ?? entityName(props.entityId)}</span>
          <span class={["block truncate text-xs tabular-nums", isUnavailable(st()) ? "text-warning" : "text-muted"]}>{formatState(st())}</span>
        </span>
        <Icon icon={ChevronRight} size={14} class="shrink-0 text-muted rtl:-scale-x-100" />
      </Button>
      <DeviceAction entityId={props.entityId} />
    </li>
  );
}

export function DeviceCard(props: { entityId: string; onClose: () => void }) {
  const st = () => entity(props.entityId)();
  const unit = computed(() => String(st()?.attributes.unit_of_measurement ?? ""));
  return (
    <GlassCard label={t("home.device.label", { name: entityName(props.entityId) })} title={entityName(props.entityId)} subtitle={prettyDomain(props.entityId)} onClose={props.onClose}>
      <BigValue value={formatState(st()).replace(` ${unit()}`, "")} unit={unit() || undefined} aside={<DeviceAction entityId={props.entityId} />} />
      <Button size="sm" variant="ghost" class="-ms-2 mt-1" onPress={() => openEntity(props.entityId)}>
        <Icon icon={SlidersHorizontal} size={14} />
        {t("home.device.more_controls")}
      </Button>
    </GlassCard>
  );
}

function prettyDomain(id: string): string {
  const d = domainOf(id).replace(/_/g, " ");
  return d.charAt(0).toUpperCase() + d.slice(1);
}

/** Room card: felt temperature, one plain-language status line, occupancy / humidity, the 1–3 controls that matter
 * (lights, target ±, boost) and the room's devices folded into a disclosure, grouped by kind. */
export function RoomCard(props: { room: DRoom; live: () => RoomLive | undefined; onDevice: (id: string) => void; onClose: () => void }) {
  const r = props.room;
  const areaName = computed(() => (r.area_id ? areaById().get(r.area_id)?.name : null) ?? null);
  const devices = computed(() => (house()?.derived?.placements ?? []).filter((p) => p.room_id === r.id).map((p) => p.entity_id));
  // lights: placed in the room or assigned to its area
  const lights = computed(() => {
    const out = new Set(devices().filter((id) => domainOf(id) === "light"));
    if (r.area_id) for (const id of entityIds()) if (domainOf(id) === "light" && entityAreaId(id) === r.area_id) out.add(id);
    return [...out];
  });
  const anyLightOn = computed(() => lights().some((id) => entity(id)()?.state === "on"));
  const zone = () => props.live()?.zone ?? null;
  const zoneState = computed(() => {
    const z = zone();
    return z ? entity(z.entity_id)() : undefined;
  });
  const status = computed(() => roomStatus(props.live(), heating(), now()));
  const groups = computed(() => groupDevices(devices(), (id) => entity(id)()));
  const devicesOpen = signal(false);
  const felt = () => props.live()?.felt ?? null;
  const occupied = () => props.live()?.occupied ?? null;
  return (
    <GlassCard
      label={t("home.room.label", { name: r.name })}
      title={r.name}
      onClose={props.onClose}
      aside={
        occupied() !== null ? (
          <span class={["room-occ mt-0.5", occupied() ? "is-on" : ""]}>
            <Icon icon={occupied() ? User : UserX} size={12} />
            {occupied() ? t("home.room.occupied") : t("home.room.empty")}
          </span>
        ) : undefined
      }
    >
      <div class="flex items-end justify-between gap-3 pb-1 pt-1">
        <p class="room-temp text-foreground" aria-label={felt() == null ? t("home.room.no_temp") : t("home.room.degrees", { temp: formatNumber(felt()!, 1) })}>
          {felt() == null ? "–" : formatNumber(felt()!, 1)}
          {felt() != null && <span class="room-temp__unit">°</span>}
        </p>
        {props.live()?.humidity != null && (
          <span class="flex items-center gap-1 pb-1.5 text-sm tabular-nums text-muted" title={t("home.room.humidity")}>
            <Icon icon={Droplet} size={14} />
            {Math.round(props.live()!.humidity!)}%
          </span>
        )}
      </div>
      <Show when={!!status()}>
        <p class="room-status" data-tone={status()!.tone}>
          <span class="room-status__dot" aria-hidden="true" />
          {status()!.text}
        </p>
      </Show>
      <Show when={!!zone() || lights().length > 0}>
        <div class="mt-3 flex flex-wrap items-center gap-2">
          <Show when={!!zone()}>
            <TargetStepper entityId={zone()!.entity_id} state={() => zoneState()} />
            <BoostButton entityId={zone()!.entity_id} boosting={() => zoneState()?.attributes.preset_mode === "boost"} />
          </Show>
          <Show when={lights().length > 0}>
            <Switch
              aria-label={t("home.room.lights_in", { name: r.name })}
              size="sm"
              class="room-lights"
              isSelected={() => anyLightOn()}
              onChange={() => void callService("light", anyLightOn() ? "turn_off" : "turn_on", { entity_id: lights() })}
            >
              <Switch.Content>
                <Switch.Control>
                  <Switch.Thumb />
                </Switch.Control>
                <span class="flex items-center gap-1.5 text-sm">
                  <Icon icon={Lightbulb} size={14} class={anyLightOn() ? "text-[var(--home-warn)]" : "text-muted"} />
                  {t("home.room.lights", { n: lights().length })}
                </span>
              </Switch.Content>
            </Switch>
          </Show>
        </div>
      </Show>
      <Show when={devices().length > 0}>
        <Disclosure isExpanded={devicesOpen} class="mt-3 border-t border-separator/60 pt-1">
          <Disclosure.Heading>
            <Button slot="trigger" variant="ghost" size="sm" class="-mx-2 w-[calc(100%+1rem)] justify-between font-normal text-muted">
              <span>
                {t("home.room.devices")} <span class="tabular-nums">· {devices().length}</span>
              </span>
              <Disclosure.Indicator />
            </Button>
          </Disclosure.Heading>
          <Disclosure.Content>
            <Disclosure.Body class="flex flex-col gap-2 pb-1">
              <For each={groups()} by={(g) => g.group}>
                {(g) => (
                  <section aria-label={t(`home.group.${g().group}`)}>
                    <h3 class="pt-1 text-[11px] font-medium uppercase tracking-wide text-muted">{t(`home.group.${g().group}`)}</h3>
                    <ul class="flex flex-col divide-y divide-separator/50">
                      <For each={g().ids} by={(id) => id}>
                        {(id) => <DeviceRow entityId={id()} label={stripRoom(entityName(id()), r.name, areaName())} onOpen={props.onDevice} />}
                      </For>
                    </ul>
                  </section>
                )}
              </For>
            </Disclosure.Body>
          </Disclosure.Content>
        </Disclosure>
      </Show>
    </GlassCard>
  );
}

/** Target temperature − / + on a heating zone (climate.set_temperature); quick taps coalesce into one call. */
function TargetStepper(props: { entityId: string; state: () => State | undefined }) {
  const pending = signal<number | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const a = () => props.state()?.attributes ?? {};
  const step = () => (typeof a().target_temp_step === "number" ? (a().target_temp_step as number) : 0.5);
  const value = () => pending() ?? (typeof a().temperature === "number" ? (a().temperature as number) : null);
  const bump = (dir: 1 | -1) => {
    const v = value();
    if (v === null) return;
    const min = typeof a().min_temp === "number" ? (a().min_temp as number) : 5;
    const max = typeof a().max_temp === "number" ? (a().max_temp as number) : 30;
    const next = Math.min(max, Math.max(min, Math.round((v + dir * step()) / step()) * step()));
    pending.set(next);
    clearTimeout(timer);
    timer = setTimeout(async () => {
      await callService("climate", "set_temperature", { entity_id: props.entityId, temperature: next });
      pending.set(null);
    }, 600);
  };
  return (
    <div class="room-stepper" role="group" aria-label={t("home.room.target")}>
      <Tip label={t("home.room.lower")}>
        <Button isIconOnly size="sm" variant="ghost" class="rounded-full" aria-label={t("home.room.lower")} isDisabled={value() === null} onPress={() => bump(-1)}>
          <Icon icon={Minus} size={14} />
        </Button>
      </Tip>
      <span class="min-w-[3.25rem] text-center text-sm font-medium tabular-nums" aria-live="polite">
        {value() === null ? "–" : fmtTemp(value())}
      </span>
      <Tip label={t("home.room.raise")}>
        <Button isIconOnly size="sm" variant="ghost" class="rounded-full" aria-label={t("home.room.raise")} isDisabled={value() === null} onPress={() => bump(1)}>
          <Icon icon={Plus} size={14} />
        </Button>
      </Tip>
    </div>
  );
}

function BoostButton(props: { entityId: string; boosting: () => boolean }) {
  const busy = signal(false);
  const run = async () => {
    busy.set(true);
    try {
      await heatingCall(props.boosting() ? "cancel_boost" : "boost", props.boosting() ? { entity_id: props.entityId } : { entity_id: props.entityId, minutes: 60 });
    } finally {
      busy.set(false);
    }
  };
  return (
    <Button size="sm" variant={props.boosting() ? "primary" : "secondary"} class="rounded-full" isPending={busy()} onPress={() => void run()}>
      <Icon icon={Flame} size={14} />
      {props.boosting() ? t("home.room.boost_stop") : t("home.room.boost")}
    </Button>
  );
}
