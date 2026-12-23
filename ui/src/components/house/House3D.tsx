// i18n: strict
// The three.js house (lazy chunk): canvas + DOM room labels + a device chip with one primary action. Live state is
// resolved here from the stores into a plain snapshot; three/scene.ts never touches signals.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import {
  Activity,
  AirVent,
  BatteryMedium,
  Blinds,
  BrickWall,
  CircleDot,
  Cylinder,
  Fan,
  Link2,
  LocateFixed,
  RobotVacuum,
  SolarPanel,
  ThermometerSun,
  Cctv,
  DoorOpen,
  Droplets,
  Flame,
  Gauge,
  GripVertical,
  Heater,
  Lightbulb,
  Lock,
  LockOpen,
  Plug,
  Siren,
  Snowflake,
  Thermometer,
  Tv,
  User,
  Warehouse,
  Waves,
  Wifi,
  Wind,
  X,
  type IconNode,
} from "lucide";
import { fmtPower, fmtTemp, heatingCall, heating } from "../../api/heating.ts";
import type { HouseEmitterKind, EquipmentKind, HouseResponse } from "../../api/house.ts";
import { callService, domainOf, entityName, isAdmin } from "../../api/store.ts";
import type { State } from "../../api/types.ts";
import { entity, entityIds } from "../../api/ws.ts";
import { resolvedTheme } from "../../lib/theme.ts";
import { confirm } from "../confirm.tsx";
import { tempColor, type ViewMode } from "./geom.ts";
import { Compass, heatSourceKw, type CompassPlace } from "./HouseScene.tsx";
import { devImportant, devLive, emitterEntities, emitterState, equipmentLive, hasValves, isOpen, sourceRunning, zoneForArea, type RoomLive } from "./live.ts";
import { HouseGL, type DevLive, type EquipLive, type LiveSnap } from "./three/scene.ts";
import { Tip } from "../Tip.tsx";
import { EntityField } from "../EntityField.tsx";
import { SuggestInput } from "../SuggestInput.tsx";
import { t } from "../../lib/i18n.ts";
import { cap, stateWord } from "../../lib/format.ts";

interface House3DProps {
  data: HouseResponse;
  floorId: string | null; // null = whole house
  /** Same props as the SVG HouseScene; "plan" is drawn by HouseScene, so House3D ignores it. */
  mode?: ViewMode;
  live: Map<string, RoomLive>;
  placing?: string | null;
  lowEnd?: boolean;
  /** Embedded in a scrolling page: the wheel scrolls the page; pinch / ctrl+wheel zooms. */
  pageScroll?: boolean;
  /** Room the host shows a card for: its devices unfold and the camera eases to it (null = none). */
  selectedRoom?: string | null;
  onRoom?: (id: string) => void;
  onPlace?: (floorId: string, x: number, y: number) => void;
  onMove?: (entityId: string, floorId: string, x: number, y: number) => void | Promise<void>;
  /** Tap (no drag) on a device; when given, the host shows its own UI instead of the built-in chip. */
  onDevice?: (entityId: string) => void;
  compass?: CompassPlace;
  class?: string;
}

const num = (v: unknown): number | null => {
  const n = typeof v === "number" ? v : typeof v === "string" && v.trim() !== "" ? Number(v) : NaN;
  return Number.isFinite(n) ? n : null;
};

function openFraction(id: string | null): number {
  if (!id) return 0;
  const st = entity(id)();
  if (!st) return 0;
  if (domainOf(id) === "cover") {
    const p = num(st.attributes.current_position);
    if (p !== null) return Math.max(0, Math.min(1, p / 100));
    return st.state === "open" || st.state === "opening" ? 1 : 0;
  }
  return isOpen(id) ? 1 : 0;
}

export function House3D(props: House3DProps) {
  const host = signal<HTMLDivElement | null>(null);
  const layer = signal<HTMLDivElement | null>(null);
  const gl = signal<HouseGL | null>(null);
  const chip = signal<string | null>(null);
  /** Emitter / equipment chip (tapped in the scene or on its badge). */
  const thing = signal<Thing | null>(null);
  const dragging = signal<{ x: number; y: number } | null>(null);
  const compassDeg = signal(0);
  // level of detail: by default only what matters now (active / alerting devices); everything shows for the room in
  // focus and when the camera is zoomed in
  const openRoom = signal<string | null>(null);
  const zoomed = signal(false);
  clientEffect(() => {
    if (props.selectedRoom === undefined) return;
    const id = props.selectedRoom;
    openRoom.set(id);
    const g = gl(); // tracked: a room opened from the URL is focused once the scene is ready
    if (!g || !id) return;
    // the host's card covers the right side (wide) or the bottom (phones): land the room in the part left visible
    const el = untrack(host);
    const w = el?.clientWidth ?? 0;
    const h = el?.clientHeight ?? 0;
    const wide = matchMedia("(min-width: 900px)").matches;
    const phone = matchMedia("(max-width: 639.98px)").matches;
    // after this flush: the plan is bound to the scene by a later effect
    queueMicrotask(() => g.focusRoom(id, wide ? -Math.min(190, w * 0.17) : 0, phone ? -h * 0.18 : 0));
  });
  const rooms = computed(() => {
    const d = props.data.derived;
    if (!d) return [];
    // `assumed`: the room was not in the source drawing (guessed) — shown as a subtle hint on the label
    const assumed = new Set((props.data.plan?.floors ?? []).flatMap((f) => f.rooms.filter((r) => (r as { assumed?: boolean }).assumed).map((r) => r.id)));
    return d.rooms.map((r) => ({ id: r.id, name: r.name, floor: r.floor_id, assumed: assumed.has(r.id) }));
  });

  // icon badges over devices, emitters and doors with an entity (garage, locks)
  const badges = computed((): Badge[] => {
    const plan = props.data.plan;
    const d = props.data.derived;
    if (!plan || !d) return [];
    // climate sensors feed the room label (one number per room): no badge of their own
    const climateSensor = (id: string) => {
      if (domainOf(id) !== "sensor") return false;
      const dc = String(untrack(() => entity(id)())?.attributes.device_class ?? "");
      return dc === "temperature" || dc === "humidity" || /temp|humid/.test(id);
    };
    const out: Badge[] = d.placements
      .filter((p) => !climateSensor(p.entity_id))
      .map((p) => ({ key: `dev:${p.entity_id}`, kind: "dev", id: p.entity_id, entity: p.entity_id, room: p.room_id, emitter: null, title: "" }));
    for (const f of plan.floors) {
      for (const e of f.emitters) {
        const room = e.room_id ?? d.emitters.find((x) => x.id === e.id)?.room_id ?? null;
        out.push({
          key: `em:${e.id}`,
          kind: "em",
          id: e.id,
          entity: e.entity_id,
          room,
          emitter: e.kind,
          title: e.name ?? d.rooms.find((r) => r.id === room)?.name ?? "",
        });
      }
      for (const q of f.equipment ?? []) {
        const room = d.equipment?.find((x) => x.id === q.id)?.room_id ?? null;
        out.push({
          key: `eq:${q.id}`,
          kind: "eq",
          id: q.id,
          entity: q.entity_id ?? null,
          room,
          emitter: q.kind,
          title: q.name ?? d.rooms.find((r) => r.id === room)?.name ?? "",
        });
      }
      for (const dr of f.doors)
        if (dr.entity_id && !d.placements.some((p) => p.entity_id === dr.entity_id))
          out.push({ key: `door:${dr.id}`, kind: "dev", id: dr.entity_id, entity: dr.entity_id, room: null, emitter: null, title: "" });
    }
    return out;
  });
  /** Badge keys shown now: important ones always, the rest for the focused room or when zoomed in. */
  const shownBadges = computed(() => {
    const out = new Set<string>();
    const open = openRoom();
    const all = zoomed();
    for (const b of badges()) if (all || (b.room && b.room === open) || badgeImportant(b)) out.add(b.key);
    return out;
  });
  clientEffect(() => {
    shownBadges();
    gl()?.poke(); // re-place labels (badges hide / show)
  });
  /** Focus a room the way a room tap does. */
  const showRoom = (roomId: string) => {
    chip.set(null);
    thing.set(null);
    openRoom.set(roomId);
    if (props.selectedRoom === undefined) gl()?.focusRoom(roomId);
    props.onRoom?.(roomId);
  };
  const openThing = (t: Thing) => {
    chip.set(null);
    thing.set(t);
  };
  const tapBadge = (b: Badge) => {
    if (b.kind === "em" || b.kind === "eq") openThing({ kind: b.kind, id: b.id });
    else if (b.entity) {
      if (props.onDevice) props.onDevice(b.entity);
      else chip.set(b.entity);
    } else if (b.room) props.onRoom?.(b.room);
  };

  // live snapshot for the scene
  const snap = computed((): LiveSnap => {
    const data = props.data;
    const live = props.live;
    const plan = data.plan!;
    const d = data.derived!;
    const theme = resolvedTheme();
    const tiles = new Map<string, string>();
    for (const r of d.rooms) {
      const l = live.get(r.id);
      if (l?.felt != null) tiles.set(r.id, tempColor(l.felt, theme)); // same perceptual scale as the 2D view / legend
    }
    const emitters = new Map<string, "heat" | "cool" | null>();
    for (const f of plan.floors) for (const e of f.emitters) emitters.set(e.id, emitterState(e, live.get(e.room_id ?? "")));
    const windows = new Map<string, boolean>();
    const draught = new Set<string>();
    for (const w of d.windows) {
      const pw = plan.floors.find((f) => f.id === w.floor_id)?.windows.find((x) => x.id === w.id);
      const room = live.get(w.room_id ?? "");
      const open = pw?.entity_id ? isOpen(pw.entity_id) : false;
      windows.set(w.id, open);
      if (open && room && (room.action === "heating" || (room.zone?.emitters ?? []).some((e) => e.on))) draught.add(w.id);
    }
    const doors = new Map<string, number>();
    for (const f of plan.floors) for (const dr of f.doors) if (dr.entity_id) doors.set(dr.id, openFraction(dr.entity_id));
    const devices = new Map<string, DevLive>();
    let meterW = 0;
    const open = openRoom();
    const all = zoomed();
    for (const p of d.placements) {
      const st = entity(p.entity_id)();
      const v = devLive(p.entity_id, st);
      v.shown = all || (!!p.room_id && p.room_id === open) || devImportant(p.entity_id, st, v);
      devices.set(p.entity_id, v);
      if (v.glyph === "meter") meterW += v.power ?? 0;
    }
    const equipment = new Map<string, EquipLive>();
    for (const f of plan.floors) for (const q of f.equipment ?? []) equipment.set(q.id, equipmentLive(q));
    return {
      tiles,
      emitters,
      windows,
      draught,
      doors,
      devices,
      equipment,
      sourceOn: sourceRunning(plan.heat_source?.entity_id ?? null),
      sourceKw: heatSourceKw(data, live) ?? 0,
      meterKw: meterW / 1000,
      detail: all,
    };
  });

  clientEffect(() => {
    const el = host();
    if (!el) return;
    const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
    const g = new HouseGL(el, untrack(resolvedTheme), { reduced, lowEnd: props.lowEnd, pageScroll: props.pageScroll });
    g.onTap = (cx, cy) => {
      const placing = props.placing;
      if (placing) {
        const p = g.floorPoint(cx, cy, props.floorId ?? undefined);
        if (p) props.onPlace?.(p.floorId, p.x, p.y);
        return;
      }
      const hit = g.pick(cx, cy);
      if (!hit) {
        chip.set(null);
        thing.set(null);
        openRoom.set(null);
        return;
      }
      if (hit.kind === "device") {
        thing.set(null);
        if (props.onDevice) props.onDevice(hit.entityId);
        else chip.set(hit.entityId);
      } else if (hit.kind === "emitter") openThing({ kind: "em", id: hit.id });
      else if (hit.kind === "equipment") openThing({ kind: "eq", id: hit.id });
      else if (hit.kind === "room") {
        chip.set(null);
        thing.set(null);
        openRoom.set(hit.roomId);
        if (props.selectedRoom === undefined) g.focusRoom(hit.roomId); // a host with a selection focuses via the prop
        props.onRoom?.(hit.roomId);
      }
    };
    g.onZoom = (z) => zoomed.set(z);
    g.onFrame = () => {
      const d = g.northScreenDeg(props.data.plan?.north_deg ?? 0);
      if (Math.abs(d - untrack(compassDeg)) > 0.5) compassDeg.set(d);
    };
    gl.set(g);
    return () => {
      gl.set(null);
      g.dispose();
    };
  });
  clientEffect(() => {
    const g = gl();
    if (!g) return;
    g.setData(props.data);
    // (re)bind room labels after the plan changes
    queueMicrotask(() => bindLabels(g));
  });
  clientEffect(() => gl()?.setTheme(resolvedTheme()));
  clientEffect(() => {
    const g = gl();
    if (g) g.setLive(snap());
  });
  clientEffect(() => {
    const g = gl();
    if (!g) return;
    g.setFloor(props.floorId);
    openRoom.set(null);
    g.setRoof(resolvedTheme() === "dark");
  });
  clientEffect(() => {
    const g = gl();
    const id = chip();
    if (!g) return;
    queueMicrotask(() => {
      const el = layer()?.querySelector<HTMLElement>("[data-chip]") ?? null;
      const a = id ? g.deviceAnchor(id) : null;
      if (a && el) g.bindLabel("chip", el, a.floorId, a.local);
      else g.bindLabel("chip", null, "", a?.local as never);
    });
  });
  clientEffect(() => {
    const g = gl();
    const t = thing();
    if (!g) return;
    queueMicrotask(() => {
      const el = layer()?.querySelector<HTMLElement>("[data-thing]") ?? null;
      const a = t ? (t.kind === "em" ? g.emitterAnchor(t.id) : g.equipmentAnchor(t.id)) : null;
      if (a && el) g.bindLabel("thing", el, a.floorId, a.local);
      else g.bindLabel("thing", null, "", a?.local as never);
    });
  });

  const bindLabels = (g: HouseGL) => {
    const root = layer();
    if (!root) return;
    for (const el of root.querySelectorAll<HTMLElement>("[data-room]")) {
      const a = g.roomAnchor(el.dataset.room!);
      if (a) g.bindLabel(`room:${el.dataset.room}`, el, a.floorId, a.local);
    }
    for (const el of root.querySelectorAll<HTMLElement>("[data-badge]")) {
      const [kind, id] = [el.dataset.kind!, el.dataset.id!];
      const a = kind === "em" ? g.emitterAnchor(id) : kind === "eq" ? g.equipmentAnchor(id) : g.deviceAnchor(id);
      g.bindLabel(`badge:${el.dataset.badge}`, a ? el : null, a?.floorId ?? "", a?.local as never);
    }
  };

  // long-press the chip grip, drag onto the floor → move_device
  let pressTimer = 0;
  const gripDown = (e: PointerEvent) => {
    const id = chip();
    if (!id) return;
    e.preventDefault();
    e.stopPropagation();
    const x0 = e.clientX;
    const y0 = e.clientY;
    pressTimer = window.setTimeout(() => dragging.set({ x: x0, y: y0 }), 300);
    const move = (ev: PointerEvent) => {
      if (dragging()) dragging.set({ x: ev.clientX, y: ev.clientY });
      else if (Math.hypot(ev.clientX - x0, ev.clientY - y0) > 8) {
        clearTimeout(pressTimer);
        dragging.set({ x: ev.clientX, y: ev.clientY });
      }
    };
    const up = (ev: PointerEvent) => {
      clearTimeout(pressTimer);
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      const was = dragging();
      dragging.set(null);
      const g = gl();
      if (!was || !g) return;
      const fid = g.deviceAnchor(id)?.floorId;
      const p = g.floorPoint(ev.clientX, ev.clientY, props.floorId ?? fid);
      if (p) void props.onMove?.(id, p.floorId, p.x, p.y);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  return (
    <div class={["relative isolate h-[min(58vh,380px)] min-h-[320px] sm:h-[min(68vh,640px)] w-full select-none", props.class]}>
      <div ref={(el: HTMLDivElement) => host.set(el)} class="absolute inset-0 cursor-grab overflow-hidden rounded-2xl active:cursor-grabbing" />
      <div ref={(el: HTMLDivElement) => layer.set(el)} class="pointer-events-none absolute inset-0 z-10 overflow-hidden">
        <For each={rooms()} by={(r) => r.id}>
          {(r) => (
            <div
              data-room={r().id}
              data-prio={roomPrio(props.live.get(r().id))}
              class="absolute left-0 top-0 z-[2] will-change-transform"
              style={{ visibility: "hidden" }}
            >
              <RoomPill name={r().name} assumed={r().assumed} live={() => props.live.get(r().id)} />
            </div>
          )}
        </For>
        <For each={badges()} by={(b) => b.key}>
          {(b) => (
            <div
              data-badge={b().key}
              data-kind={b().kind}
              data-id={b().id}
              data-off={shownBadges().has(b().key) ? undefined : ""}
              class="absolute left-0 top-0"
              style={{ visibility: "hidden" }}
            >
              <BadgeDot badge={b()} onTap={() => tapBadge(b())} />
            </div>
          )}
        </For>
        <div data-chip="" data-always="1" class="absolute left-0 top-0 z-20" style={{ visibility: "hidden" }}>
          <Show when={!!chip()}>
            <DeviceChip id={chip()!} onGrip={props.onMove ? gripDown : undefined} onClose={() => chip.set(null)} />
          </Show>
        </div>
        <div data-thing="" data-always="1" class="absolute left-0 top-0 z-20" style={{ visibility: "hidden" }}>
          {() => {
            const t = thing();
            return t
              ? untrack(() => <ThingChip thing={t} data={props.data} live={() => props.live} onShowRoom={showRoom} onClose={() => thing.set(null)} />)
              : null;
          }}
        </div>
      </div>
      <Compass deg={compassDeg()} place={props.compass} />
      <Show when={!!dragging()}>
        <div
          class="pointer-events-none fixed z-50 size-4 -translate-x-1/2 -translate-y-1/2 rounded-full bg-accent shadow-[0_0_0_6px_color-mix(in_oklab,var(--color-accent)_25%,transparent)]"
          style={{ left: `${dragging()!.x}px`, top: `${dragging()!.y}px` }}
        />
      </Show>
    </div>
  );
}

interface Badge {
  key: string;
  kind: "dev" | "em" | "eq";
  id: string; // entity id (dev), emitter id (em) or equipment id (eq)
  entity: string | null;
  room: string | null;
  emitter: string | null; // emitter / equipment kind
  title: string; // em / eq: its name, else the room's name
}

type Thing = { kind: "em" | "eq"; id: string };

/** Kind words, translated at render time (`kindWord`). */
const EMITTER_KIND_LABEL: Record<HouseEmitterKind, string> = {
  radiator: "home.thing.kind.radiator",
  ac: "home.thing.kind.ac",
  underfloor: "home.thing.kind.underfloor",
  mat: "home.thing.kind.mat",
  wall_heating: "home.thing.kind.wall_heating",
};
const EQUIPMENT_KIND_LABEL: Record<EquipmentKind, string> = {
  hot_water_tank: "home.thing.kind.hot_water_tank",
  water_pump: "home.thing.kind.water_pump",
  solar_panels: "home.thing.kind.solar_panels",
  battery: "home.thing.kind.battery",
};
const kindWord = (labels: Record<string, string>, k: string) => (labels[k] ? t(labels[k]!) : k);
const EQUIPMENT_ICON: Record<EquipmentKind, IconNode> = { hot_water_tank: Cylinder, water_pump: Fan, solar_panels: SolarPanel, battery: BatteryMedium };

function badgeImportant(b: Badge): boolean {
  if (b.kind === "em" || b.kind === "eq") return false; // running emitters / equipment glow in the scene; the room pill says "heating"
  const st = b.entity ? entity(b.entity)() : undefined;
  return b.entity ? devImportant(b.entity, st, devLive(b.entity, st)) : false;
}

/** Icon + tone of a badge from the entity's domain / device_class / state. */
function badgeLook(b: Badge): { icon: IconNode; tone: string; label: string } {
  const st = b.entity ? entity(b.entity)() : undefined;
  const name = b.entity ? entityName(b.entity) : (b.emitter ?? "");
  if (b.kind === "eq") {
    const k = b.emitter as EquipmentKind;
    const label = `${b.title || (b.entity ? entityName(b.entity) : "")} · ${kindWord(EQUIPMENT_KIND_LABEL, k)}`.replace(/^ · /, "");
    return { icon: EQUIPMENT_ICON[k] ?? CircleDot, tone: "", label };
  }
  if (b.kind === "em") {
    const heat = st?.attributes.hvac_action === "heating" || st?.state === "on" || st?.state === "heat";
    const label = `${b.title || name} · ${kindWord(EMITTER_KIND_LABEL, b.emitter ?? "")}`.replace(/^ · /, "");
    if (b.emitter === "ac")
      return {
        icon: st?.attributes.hvac_action === "heating" ? Flame : Snowflake,
        tone: st?.attributes.hvac_action === "cooling" || st?.attributes.hvac_action === "heating" ? "on-cool" : "",
        label,
      };
    if (b.emitter === "radiator") return { icon: Heater, tone: heat ? "on-heat" : "", label };
    if (b.emitter === "wall_heating") return { icon: BrickWall, tone: heat ? "on-heat" : "", label };
    return { icon: Waves, tone: heat ? "on-heat" : "", label };
  }
  const v = devLive(b.id, st);
  const d = domainOf(b.id);
  const dc = String(st?.attributes.device_class ?? "");
  const icon: IconNode =
    v.glyph === "light"
      ? Lightbulb
      : v.glyph === "motion"
        ? Activity
        : v.glyph === "danger"
          ? Siren
          : v.glyph === "contact"
            ? DoorOpen
            : v.glyph === "camera"
              ? Cctv
              : v.glyph === "media"
                ? Tv
                : v.glyph === "router"
                  ? Wifi
                  : v.glyph === "plug"
                    ? Plug
                    : v.glyph === "lock"
                      ? v.on
                        ? LockOpen
                        : Lock
                      : v.glyph === "curtain"
                        ? Blinds
                        : v.glyph === "vacuum"
                          ? RobotVacuum
                          : v.glyph === "thermostat"
                            ? ThermometerSun
                            : v.glyph === "temp_humidity"
                              ? Droplets
                              : v.glyph === "cover"
                                ? Warehouse
                                : v.glyph === "climate"
                                  ? d === "climate" && /ac|air/.test(b.id)
                                    ? AirVent
                                    : Heater
                                  : v.glyph === "meter"
                                    ? Gauge
                                    : d === "sensor" && (dc === "humidity" || /humid/.test(b.id))
                                      ? Droplets
                                      : d === "sensor"
                                        ? Thermometer
                                        : CircleDot;
  const tone =
    v.glyph === "danger" && v.on
      ? "on-danger"
      : v.glyph === "light" && v.on
        ? "on-light"
        : (v.glyph === "climate" || v.glyph === "thermostat") && v.on
          ? "on-heat"
          : v.on
            ? "on"
            : "";
  return { icon, tone, label: name };
}

function BadgeDot(props: { badge: Badge; onTap: () => void }) {
  const look = computed(() => badgeLook(props.badge));
  return (
    <button
      type="button"
      class="hv3d-badge pointer-events-auto flex size-6 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full border shadow-sm"
      data-tone={look().tone}
      aria-label={look().label}
      title={look().label}
      onClick={() => props.onTap()}
    >
      {() => {
        const ic = look().icon;
        return untrack(() => <Icon icon={ic} size={12} />);
      }}
    </button>
  );
}

/** Label priority: 0 = needs a look (heating, window open, occupied), 1 = has a reading, 2 = name only. Crowded
 * canvases drop the lowest first. */
function roomPrio(l: RoomLive | undefined): string {
  if (l && (l.action === "heating" || l.action === "cooling" || l.windowOpen || l.occupied)) return "0";
  return l?.felt != null ? "1" : "2";
}

/** One label system for every room: name (+ presence) over the felt temperature; rooms without a reading get the
 * same pill with the name only. State is a small glyph, never a second chip. */
function RoomPill(props: { name: string; assumed?: boolean; live: () => RoomLive | undefined }) {
  const l = computed(() => props.live());
  return (
    <div
      class="hv3d-pill"
      data-state={l()?.windowOpen ? "window" : l()?.action === "heating" ? "heat" : l()?.action === "cooling" ? "cool" : undefined}
      data-empty={l()?.felt == null ? "" : undefined}
    >
      <span class="hv3d-pill__name">
        <span class="truncate">{props.name}</span>
        {l()?.occupied && <Icon icon={User} size={10} class="hv-occ shrink-0" title={t("home.house.someone_wifi")} />}
        {props.assumed && (
          <span class="hv3d-pill__assumed" title={t("home.house.assumed")}>
            ?
          </span>
        )}
      </span>
      <Show when={l()?.felt != null}>
        <span class="hv3d-pill__temp">
          {fmtTemp(l()?.felt)}
          {l()?.action === "heating" && !l()?.windowOpen && <Icon icon={Flame} size={11} class="hv3d-pill__glyph" data-tone="heat" />}
          {l()?.action === "cooling" && <Icon icon={Snowflake} size={11} class="hv3d-pill__glyph" data-tone="cool" />}
          {l()?.windowOpen && <Icon icon={Wind} size={11} class="hv3d-pill__glyph" data-tone="cool" />}
        </span>
      </Show>
    </div>
  );
}

// Entity-id hint, not translated. i18n-ignore
const POWER_HINT = "sensor.…_power";

type ChipAction = { label: string; run: () => Promise<unknown> };

/** The one quick action of an entity (toggle, open / close, lock), else "Boost 60 min" for its heating zone. */
function entityAction(id: string, st: State | undefined, zone: { entity_id: string } | null): ChipAction | null {
  const d = domainOf(id);
  const s = st?.state;
  const name = entityName(id);
  if (d === "light" || d === "switch" || d === "fan" || d === "input_boolean")
    return { label: s === "on" ? t("home.device.turn_off") : t("home.device.turn_on"), run: () => callService(d, "toggle", { entity_id: id }) };
  if (d === "cover") {
    const open = s === "open" || s === "opening";
    return {
      label: open ? t("common.action.close") : t("common.action.open"),
      run: async () => {
        if (
          await confirm({
            title: open ? t("home.device.confirm_close", { name }) : t("home.device.confirm_open", { name }),
            confirmLabel: open ? t("common.action.close") : t("common.action.open"),
            danger: false,
          })
        )
          await callService("cover", open ? "close_cover" : "open_cover", { entity_id: id });
      },
    };
  }
  if (d === "lock" && s === "unlocked") return { label: t("home.device.lock"), run: () => callService("lock", "lock", { entity_id: id }) };
  if (zone) return { label: t("home.room.boost_60"), run: () => heatingCall("boost", { entity_id: zone.entity_id, minutes: 60 }) };
  return null;
}

/** `onGrip` (drag to move) only when the plan may be edited (admins). */
function DeviceChip(props: { id: string; onGrip?: (e: PointerEvent) => void; onClose: () => void }) {
  const st = computed(() => entity(props.id)());
  const busy = signal(false);
  const d = domainOf(props.id);
  const zone = computed(() => heating()?.zones.find((z) => z.entity_id === props.id || (z.emitters ?? []).some((e) => emitterEntities(e).includes(props.id))) ?? null);
  const stateText = computed(() => {
    const s = st();
    if (!s) return t("common.state.unknown");
    const u = s.attributes.unit_of_measurement;
    if (d === "cover" && num(s.attributes.current_position) !== null) return `${stateWord(s.state)} · ${s.attributes.current_position}%`;
    if (d === "climate") return `${s.attributes.current_temperature ?? "–"}° · ${stateWord(String(s.attributes.hvac_action ?? s.state))}`;
    return u ? `${s.state} ${String(u)}` : stateWord(s.state);
  });
  const action = computed(() => entityAction(props.id, st(), zone()));
  return (
    <div class="hv3d-chip pointer-events-auto flex -translate-y-1/2 items-center gap-1.5 rounded-full border py-1 ps-1 pe-1 text-sm shadow-lg backdrop-blur-xl">
      {props.onGrip && (
        <span
          class="flex h-7 w-5 cursor-grab touch-none items-center justify-center rounded-full text-muted hover:bg-default active:cursor-grabbing"
          title={t("home.house.drag_hint")}
          onPointerDown={(e) => props.onGrip?.(e)}
        >
          <Icon icon={GripVertical} size={14} />
        </span>
      )}
      <span class="flex min-w-0 flex-col leading-tight">
        <span class="max-w-40 truncate text-xs font-medium">{entityName(props.id)}</span>
        <span class="text-[11px] tabular-nums text-muted">{stateText()}</span>
      </span>
      {() => {
        const a = action();
        return a
          ? untrack(() => (
              <Button
                size="sm"
                variant="secondary"
                class="rounded-full"
                isPending={busy()}
                onPress={async () => {
                  busy.set(true);
                  try {
                    await a.run();
                  } finally {
                    busy.set(false);
                  }
                }}
              >
                {a.label}
              </Button>
            ))
          : null;
      }}
      <Tip label={t("common.action.close")}>
        <Button size="sm" variant="tertiary" isIconOnly class="rounded-full" aria-label={t("common.action.close")} onPress={props.onClose}>
          <Icon icon={X} size={14} />
        </Button>
      </Tip>
    </div>
  );
}

/** Entity suggestions for linking: the given domains (sensor: power sensors only when `power`). */
function linkOptions(domains: string[], power = false) {
  return entityIds()
    .filter((id) => domains.includes(domainOf(id)))
    .filter((id) => {
      if (!power) return true;
      const a = entity(id)()?.attributes;
      return a?.device_class === "power" || /^(k|m)?w$/i.test(String(a?.unit_of_measurement ?? ""));
    })
    .sort()
    .map((id) => ({ id, label: entityName(id) }));
}

/** Chip for a heating emitter or a piece of plant equipment: name, kind, room, power, live state, the linked entity's
 * quick action (or Boost for the room's heating zone), "Link a device" and "Show room". */
function ThingChip(props: { thing: Thing; data: HouseResponse; live: () => Map<string, RoomLive>; onShowRoom: (roomId: string) => void; onClose: () => void }) {
  const th = props.thing;
  const busy = signal(false);
  const linking = signal(false);
  const info = computed(() => {
    const plan = props.data.plan;
    const d = props.data.derived;
    if (th.kind === "em") {
      const e = plan?.floors.flatMap((f) => f.emitters).find((x) => x.id === th.id);
      const de = d?.emitters.find((x) => x.id === th.id);
      if (!e) return null;
      const roomId = e.room_id ?? de?.room_id ?? null;
      const room = d?.rooms.find((r) => r.id === roomId) ?? null;
      const kind = kindWord(EMITTER_KIND_LABEL, e.kind);
      const st = emitterState(e, props.live().get(roomId ?? ""));
      return {
        name: e.name ?? (room ? t("home.thing.in_room", { room: room.name, kind }) : cap(kind)),
        kind,
        room,
        power: de?.power_w ? fmtPower(de.power_w) : null,
        state: st === "heat" ? t("home.thing.heating") : st === "cool" ? t("home.thing.cooling") : t("home.thing.idle"),
        tone: st === "heat" ? "heat" : st === "cool" ? "cool" : "",
        entityId: e.entity_id,
        valves: emitterEntities(e),
        multi: hasValves(e.kind),
        on: st !== null,
        powerEntity: null as string | null,
      };
    }
    const q = plan?.floors.flatMap((f) => f.equipment ?? []).find((x) => x.id === th.id);
    const dq = d?.equipment?.find((x) => x.id === th.id);
    if (!q) return null;
    const room = d?.rooms.find((r) => r.id === dq?.room_id) ?? null;
    const kind = kindWord(EQUIPMENT_KIND_LABEL, q.kind);
    const l = equipmentLive(q);
    const w = l.power;
    const size =
      q.kind === "hot_water_tank" && q.capacity_l
        ? `${q.capacity_l} l`
        : q.kind === "battery" && q.capacity_kwh
          ? `${q.capacity_kwh} kWh`
          : q.kind === "solar_panels"
            ? q.peak_kw
              ? `${q.peak_kw} kWp`
              : dq
                ? `${dq.width_m.toFixed(1)} m²`
                : null
            : null;
    const powerText = w !== undefined ? fmtPower(w) : null;
    const state =
      q.kind === "solar_panels"
        ? l.on
          ? t("home.thing.producing")
          : t("home.thing.idle")
        : q.kind === "battery"
          ? `${l.level != null ? `${Math.round(l.level * 100)}% · ` : ""}${(w ?? 0) > 5 ? t("home.thing.charging") : (w ?? 0) < -5 ? t("home.thing.discharging") : t("home.thing.idle")}`
          : q.kind === "hot_water_tank" && (l.temp != null || l.level != null)
            ? `${[l.temp != null ? fmtTemp(l.temp, 0) : "", l.level != null ? `${Math.round(l.level * 100)}%` : ""].filter(Boolean).join(" · ")} · ${l.on ? t("home.thing.charging") : t("home.thing.idle")}`
            : l.on
              ? q.kind === "water_pump"
                ? t("home.thing.running")
                : t("home.thing.heating")
              : t("home.thing.idle");
    return {
      name: q.name ?? (room ? t("home.thing.in_room", { room: room.name, kind }) : cap(kind)),
      kind,
      room,
      power: [size, powerText].filter(Boolean).join(" · ") || null,
      state,
      tone: l.on ? (q.kind === "hot_water_tank" ? "heat" : "on") : "",
      entityId: q.entity_id ?? null,
      valves: [] as string[],
      multi: false,
      on: l.on,
      powerEntity: q.power_entity ?? null,
    };
  });
  const zone = computed(() => {
    const i = info();
    if (!i) return null;
    const byEntity = i.entityId
      ? heating()?.zones.find((z) => z.entity_id === i.entityId || (z.emitters ?? []).some((e) => emitterEntities(e).includes(i.entityId!)))
      : undefined;
    return byEntity ?? (th.kind === "em" ? zoneForArea(i.room?.area_id ?? null) : null);
  });
  const action = computed(() => {
    const i = info();
    if (!i) return null;
    if (i.valves.length > 1) {
      // several valves: all of them at once, never just the first
      if (zone() || !i.valves.every((id) => domainOf(id) === "switch")) return zone() ? entityAction("", undefined, zone()) : null;
      return { label: i.on ? t("home.device.turn_off") : t("home.device.turn_on"), run: () => callService("switch", i.on ? "turn_off" : "turn_on", { entity_id: i.valves }) };
    }
    if (i.entityId) return entityAction(i.entityId, entity(i.entityId)(), zone());
    return zone() ? entityAction("", undefined, zone()) : null;
  });
  const linkEntity = signal(untrack(() => info()?.entityId ?? ""));
  const linkValves = signal<string[]>(untrack(() => info()?.valves ?? []));
  const linkPower = signal(untrack(() => info()?.powerEntity ?? ""));
  const entityOptions = computed(() =>
    linkOptions(
      th.kind === "em" ? ["climate", "switch", "valve", "number"] : ["switch", "sensor", "binary_sensor", "water_heater", "climate", "valve", "number"],
    ),
  );
  const powerOptions = computed(() => linkOptions(["sensor"], true));
  const run = async (f: () => Promise<unknown>) => {
    busy.set(true);
    try {
      await f();
    } finally {
      busy.set(false);
    }
  };
  const saveLink = () =>
    run(async () => {
      const ent = linkEntity().trim() || null;
      const ok =
        th.kind === "em"
          ? info()?.multi
            ? await callService("house", "move_emitter", { id: th.id, entity_id: linkValves()[0] ?? null, extra_valves: linkValves().slice(1) })
            : await callService("house", "move_emitter", { id: th.id, entity_id: ent })
          : await callService("house", "set_equipment", { id: th.id, entity_id: ent, power_entity: linkPower().trim() || null });
      if (ok) linking.set(false);
    });
  return (
    <div
      class="hv3d-chip hv3d-thing pointer-events-auto flex w-72 max-w-[80vw] -translate-y-1/2 flex-col gap-2 rounded-2xl border p-2.5 text-sm shadow-lg"
      data-tone={info()?.tone || undefined}
    >
      <div class="flex items-start gap-2">
        <span class="flex min-w-0 flex-1 flex-col leading-tight">
          <span class="truncate text-xs font-medium">{info()?.name ?? t("home.thing.removed")}</span>
          <span class="truncate text-[11px] text-muted">{[info()?.kind, info()?.room?.name].filter(Boolean).join(" · ")}</span>
          <span class="text-[11px] tabular-nums text-muted">
            {[info()?.state, info()?.power].filter(Boolean).join(" · ")}
            {info()?.entityId ? ` · ${entityName(info()!.entityId!)}${info()!.valves.length > 1 ? ` +${info()!.valves.length - 1}` : ""}` : ""}
          </span>
        </span>
        <Tip label={t("common.action.close")}>
          <Button size="sm" variant="tertiary" isIconOnly class="rounded-full" aria-label={t("common.action.close")} onPress={props.onClose}>
            <Icon icon={X} size={14} />
          </Button>
        </Tip>
      </div>
      <Show when={linking()}>
        <div class="flex flex-col gap-1.5">
          <Show when={!!info()?.multi}>
            <EntityField
              multiple
              strict
              variant="chips"
              domains={["switch", "valve", "climate", "number"]}
              value={() => linkValves()}
              onChange={(v) => linkValves.set(Array.isArray(v) ? v : [])}
            />
          </Show>
          <Show when={!info()?.multi}>
            <SuggestInput
              aria-label={th.kind === "em" ? t("home.thing.link_valve") : t("home.thing.link_state")}
              placeholder={th.kind === "em" ? "climate.… / switch.…" : "switch.… / sensor.…"}
              options={entityOptions()}
              value={linkEntity()}
              onChange={(v) => linkEntity.set(v)}
            />
          </Show>
          {th.kind === "eq" && (
            <SuggestInput
              aria-label={t("home.thing.power_sensor")}
              placeholder={POWER_HINT}
              options={powerOptions()}
              value={linkPower()}
              onChange={(v) => linkPower.set(v)}
            />
          )}
          <div class="flex justify-end gap-1.5">
            <Button size="sm" variant="tertiary" class="rounded-full" onPress={() => linking.set(false)}>
              {t("common.action.cancel")}
            </Button>
            <Button size="sm" variant="primary" class="rounded-full" isPending={busy()} onPress={saveLink}>
              {t("common.action.save")}
            </Button>
          </div>
        </div>
      </Show>
      <Show when={!linking()}>
        <div class="flex flex-wrap gap-1.5">
          {() => {
            const a = action();
            return a
              ? untrack(() => (
                  <Button size="sm" variant="secondary" class="rounded-full" isPending={busy()} onPress={() => run(a.run)}>
                    {a.label}
                  </Button>
                ))
              : null;
          }}
          {/* Linking edits the plan (house.move_emitter / set_equipment): admins only. */}
          {isAdmin() && (
            <Button
              size="sm"
              variant="tertiary"
              class="rounded-full"
              onPress={() => {
                linkEntity.set(info()?.entityId ?? "");
                linkValves.set(info()?.valves ?? []);
                linkPower.set(info()?.powerEntity ?? "");
                linking.set(true);
              }}
            >
              <Icon icon={Link2} size={14} />
              {info()?.entityId ? t("home.thing.change") : t("home.thing.link")}
            </Button>
          )}
          {() => {
            const r = info()?.room;
            return r
              ? untrack(() => (
                  <Button size="sm" variant="tertiary" class="rounded-full" onPress={() => props.onShowRoom(r.id)}>
                    <Icon icon={LocateFixed} size={14} />
                    {t("home.thing.show_room")}
                  </Button>
                ))
              : null;
          }}
        </div>
      </Show>
    </div>
  );
}
