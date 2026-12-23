// i18n: strict
// Hand editor of the house plan: the "Place" menu, the drawing of radiators / heated floors / boiler / devices …, and
// the side panel of the selected one. What they do to the plan is in things.ts, dragging in PlanEditor.tsx.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack, type Signal } from "@rivetjs/reactivity";
import { clientEffect, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { Label } from "@rivetjs/ui/label";
import { Segment } from "@rivetjs/ui/segment";
import { TextField } from "@rivetjs/ui/textfield";
import { AirVent, BatteryMedium, BrickWall, Cylinder, Fan, Flame, Grid3x3, Heater, MapPinPlus, SolarPanel, Thermometer, ToggleLeft, Trash2, Waves } from "lucide";
import type { Emitter, Equipment, Placement } from "../../../api/house.ts";
import { entityName, registryById } from "../../../api/store.ts";
import { entity, entityIds } from "../../../api/ws.ts";
import { cap } from "../../../lib/format.ts";
import { t } from "../../../lib/i18n.ts";
import { entityIcon } from "../../../lib/icons.ts";
import { FIELD, FormDialog } from "../../common.tsx";
import { NumInput } from "../../DateTimeInputs.tsx";
import { EntityField } from "../../EntityField.tsx";
import { emitterEntities, hasValves } from "../live.ts";
import { area, type Pt } from "./geometry.ts";
import { badgeAt, isZone, type HeatSource, type NewThing, type Thing, type ThingKind } from "./things.ts";

type AnyRecord = Emitter | Equipment | HeatSource | Placement;

/** Kind → its word (lower case; `cap` for a heading). */
const KIND_LABEL: Record<Exclude<ThingKind, "device">, string> = {
  radiator: "home.thing.kind.radiator",
  underfloor: "home.thing.kind.underfloor",
  mat: "home.thing.kind.mat",
  wall_heating: "home.thing.kind.wall_heating",
  ac: "home.thing.kind.ac",
  source: "home.planedit.kind.source",
  hot_water_tank: "home.thing.kind.hot_water_tank",
  water_pump: "home.thing.kind.water_pump",
  battery: "home.thing.kind.battery",
  solar_panels: "home.thing.kind.solar_panels",
};
const KIND_ICON = {
  radiator: Heater,
  underfloor: Waves,
  mat: Grid3x3,
  wall_heating: BrickWall,
  ac: AirVent,
  source: Flame,
  hot_water_tank: Cylinder,
  water_pump: Fan,
  battery: BatteryMedium,
  solar_panels: SolarPanel,
};
const kindName = (k: Exclude<ThingKind, "device">) => cap(t(KIND_LABEL[k]!));
export const thingName = (x: Thing) => x.name || (x.kind === "device" ? entityName(x.ref.id) : kindName(x.kind));
export const newThingName = (n: NewThing) => (n.type === "device" ? entityName(n.entity_id) : kindName(n.type === "source" ? "source" : n.kind));

// ---------------------------------------------------------------- placing

const HEATING = ["radiator", "underfloor", "mat", "wall_heating", "ac", "source"] as const;
const EQUIPMENT = ["hot_water_tank", "water_pump", "battery", "solar_panels"] as const;

/** "Place" in the editor's bar. Kinds start placing at once; devices ask which one first. */
export function PlaceMenu(props: { placed: () => Set<string>; onPlace: (n: NewThing) => void }) {
  const open = signal(false);
  const thermostat = signal(false);
  const picked = signal<string | undefined>(undefined);
  const known = computed(() => !!picked() && entityIds().includes(picked()!));
  const pick = (climate: boolean) => {
    thermostat.set(climate);
    picked.set(undefined);
    open.set(true);
  };
  const onAction = (k: string | number) => {
    if (k === "thermostat") pick(true);
    else if (k === "device") pick(false);
    else if (k === "source") props.onPlace({ type: "source" });
    else if ((EQUIPMENT as readonly string[]).includes(String(k))) props.onPlace({ type: "equipment", kind: k as (typeof EQUIPMENT)[number] });
    else props.onPlace({ type: "emitter", kind: k as Emitter["kind"] });
  };
  const choose = () => {
    if (!known()) return;
    open.set(false);
    props.onPlace({ type: "device", entity_id: picked()! });
  };
  const item = (k: Exclude<ThingKind, "device">) => (
    <Dropdown.Item id={k} textValue={kindName(k)}>
      <Icon icon={KIND_ICON[k]} size={16} />
      <Label>{kindName(k)}</Label>
    </Dropdown.Item>
  );
  return (
    <>
      <Dropdown>
        <Button size="sm" variant="secondary" aria-label={t("home.planedit.place")}>
          <Icon icon={MapPinPlus} size={16} />
          <span class="max-sm:sr-only">{t("home.planedit.place")}</span>
        </Button>
        <Dropdown.Popover placement="bottom end">
          <Dropdown.Menu aria-label={t("home.planedit.place")} onAction={onAction}>
            <Dropdown.Section aria-label={t("home.planedit.place_devices")}>
              <Dropdown.Item id="thermostat" textValue={t("home.planedit.thermostat")}>
                <Icon icon={Thermometer} size={16} />
                <Label>{t("home.planedit.thermostat")}</Label>
              </Dropdown.Item>
              <Dropdown.Item id="device" textValue={t("home.planedit.other_device")}>
                <Icon icon={ToggleLeft} size={16} />
                <Label>{t("home.planedit.other_device")}</Label>
              </Dropdown.Item>
            </Dropdown.Section>
            <Dropdown.Section aria-label={t("home.planedit.place_heating")}>{HEATING.map(item)}</Dropdown.Section>
            <Dropdown.Section aria-label={t("home.planedit.place_equipment")}>{EQUIPMENT.map(item)}</Dropdown.Section>
          </Dropdown.Menu>
        </Dropdown.Popover>
      </Dropdown>
      <FormDialog open={open} title={thermostat() ? t("home.planedit.thermostat") : t("home.house.place")} size="sm" placement="center" saveLabel={t("home.house.choose_spot")} isDisabled={!known()} onSave={choose}>
        <p class="mb-3 text-sm text-muted">{t("home.planedit.device_hint")}</p>
        {() => {
          const climate = thermostat();
          return untrack(() => (
            <EntityField domains={climate ? ["climate"] : undefined} filter={(id) => !props.placed().has(id)} value={() => picked()} onChange={(v) => picked.set(typeof v === "string" ? v : undefined)} />
          ));
        }}
      </FormDialog>
    </>
  );
}

// ---------------------------------------------------------------- drawing

type Tone = "heat" | "cool" | "plant" | "device";
const toneOf = (k: ThingKind): Tone => (k === "device" ? "device" : k === "ac" ? "cool" : k === "radiator" || k === "underfloor" || k === "mat" || k === "wall_heating" || k === "source" ? "heat" : "plant");
const BODY: Record<Tone, string> = { heat: "fill-orange-500/80 stroke-orange-700", cool: "fill-sky-500/80 stroke-sky-700", plant: "fill-teal-500/80 stroke-teal-700", device: "" };
const ZONE: Record<Tone, string> = { heat: "fill-orange-500/12 stroke-orange-500/70", cool: "", plant: "fill-sky-700/20 stroke-sky-700/70", device: "" };
const BADGE: Record<Tone, string> = {
  heat: "stroke-orange-500 text-orange-600 dark:text-orange-400",
  cool: "stroke-sky-500 text-sky-600 dark:text-sky-400",
  plant: "stroke-teal-500 text-teal-600 dark:text-teal-400",
  device: "stroke-muted text-foreground",
};
/** Badge radius in px: smaller while zoomed out (a whole floor on a phone), so rooms stay visible. */
const badgePx = (mpp: number) => Math.min(10, Math.max(6.5, 0.28 / mpp));

/** The thing at its real size (the badge on top takes the pointer, so rooms under a heated floor can still be picked). */
export function ThingBody(props: { thing: Thing; selected: boolean; invalid: boolean; mpp: number }) {
  const tone = () => toneOf(props.thing.kind);
  return (
    <Show
      when={!!props.thing.polygon}
      fallback={
        <Show when={props.thing.width > 0}>
          <rect
            x={-props.thing.width / 2}
            y={-props.thing.depth / 2}
            width={props.thing.width}
            height={props.thing.depth}
            rx={props.thing.kind === "hot_water_tank" ? props.thing.width / 2 : 0.03}
            transform={`translate(${props.thing.at[0]} ${props.thing.at[1]}) rotate(${props.thing.angle})`}
            class={["pointer-events-none", BODY[tone()]]}
            stroke-width={(props.selected ? 2 : 1) * props.mpp}
          />
        </Show>
      }
    >
      <polygon
        points={(props.thing.polygon ?? []).map((p) => p.join(",")).join(" ")}
        class={["pointer-events-none", props.invalid ? "fill-danger/20 stroke-danger" : ZONE[tone()]]}
        stroke-width={(props.selected ? 2 : 1) * props.mpp}
        stroke-dasharray={props.selected ? undefined : `${3 * props.mpp} ${3 * props.mpp}`}
      />
    </Show>
  );
}

export function ThingBadge(props: { thing: Thing; selected: boolean; mpp: number; onDown: (e: PointerEvent) => void; onKey: (e: KeyboardEvent) => void }) {
  const at = computed(() => badgeAt(props.thing, props.mpp));
  const icon = computed(() => (props.thing.kind === "device" ? entityIcon(props.thing.ref.id, entity(props.thing.ref.id)(), registryById().get(props.thing.ref.id)?.icon) : KIND_ICON[props.thing.kind]));
  return (
    <g
      class={["cursor-move outline-none", BADGE[toneOf(props.thing.kind)], "focus-visible:[&>circle]:stroke-foreground"]}
      tabIndex={0}
      role="button"
      aria-label={t("home.planedit.thing_label", { name: thingName(props.thing) })}
      aria-pressed={props.selected}
      onPointerDown={props.onDown}
      onKeyDown={props.onKey}
    >
      <circle cx={at()[0]} cy={at()[1]} r={badgePx(props.mpp) * 1.8 * props.mpp} class="hidden fill-transparent stroke-none pointer-coarse:block" />
      <circle cx={at()[0]} cy={at()[1]} r={badgePx(props.mpp) * props.mpp} class={props.selected ? "fill-accent-soft stroke-accent" : "fill-surface"} stroke-width={(props.selected ? 2.5 : 1.5) * props.mpp} />
      <g transform={`translate(${at()[0]} ${at()[1]}) scale(${(props.mpp * badgePx(props.mpp)) / 10}) translate(-6 -6)`} class="pointer-events-none">
        {() => {
          const i = icon();
          return untrack(() => <Icon icon={i} size={12} />);
        }}
      </g>
      <title>{thingName(props.thing)}</title>
    </g>
  );
}

// ---------------------------------------------------------------- side panel

interface NumRow {
  key: string;
  /** Label: `home.planedit.field.…` */
  field: string;
  min: number;
  max: number;
  step: number;
  /** What the hub uses while the field is empty (nothing = worked out from the size). */
  auto?: number;
}
const POWER: NumRow = { key: "power_w", field: "power", min: 10, max: 50000, step: 50 };
const LENGTH: NumRow = { key: "length_m", field: "length", min: 0.2, max: 20, step: 0.1 };
const HEIGHT_ABOVE: NumRow = { key: "height_m", field: "mount", min: 0, max: 8, step: 0.1 };
const perM2 = (auto: number): NumRow => ({ key: "w_per_m2", field: "per_m2", min: 10, max: 500, step: 5, auto });
const ROWS: Record<ThingKind, NumRow[]> = {
  radiator: [LENGTH, POWER],
  underfloor: [perM2(70), POWER],
  mat: [perM2(150), POWER],
  wall_heating: [
    LENGTH,
    { key: "height_m", field: "panel_height", min: 0.2, max: 4, step: 0.1, auto: 1.6 },
    { key: "bottom_m", field: "bottom", min: 0, max: 3, step: 0.1, auto: 0.3 },
    perM2(100),
    POWER,
  ],
  ac: [POWER],
  source: [],
  hot_water_tank: [{ key: "capacity_l", field: "litres", min: 30, max: 2000, step: 10, auto: 200 }],
  water_pump: [],
  battery: [{ key: "capacity_kwh", field: "kwh", min: 0.5, max: 100, step: 0.5, auto: 10 }],
  solar_panels: [
    { key: "peak_kw", field: "peak", min: 0.1, max: 100, step: 0.1 },
    { key: "tilt_deg", field: "tilt", min: 0, max: 90, step: 1 },
  ],
  device: [HEIGHT_ABOVE],
};
const EMITTER_DOMAINS = ["climate", "switch", "valve", "number"];
const STATE_DOMAINS = ["switch", "sensor", "binary_sensor", "water_heater", "climate", "valve", "number"];
const SOURCE_KINDS = ["boiler", "heat_pump", "electric"] as const;
const isPower = (id: string) => {
  const a = entity(id)()?.attributes;
  return a?.device_class === "power" || /^(k|m)?w$/i.test(String(a?.unit_of_measurement ?? ""));
};

/** Settings of the selected thing. `patch` changes its record in the plan; changes with the same key soon after each
 * other are one undo step. */
export function ThingPanel(props: { thing: () => Thing | null; record: () => AnyRecord | null; patch: (fields: Record<string, unknown>, key: string) => void; onDelete: () => void }) {
  const kind = untrack(props.thing)?.kind ?? "device";
  const value = (key: string) => (props.record() as Record<string, unknown> | null)?.[key];
  const name = signal("");
  const current = computed(() => String(value("name") ?? ""));
  clientEffect(() => {
    name.set(current());
  });
  const commitName = () => {
    const v = name().trim();
    if (v !== current()) props.patch({ name: v || null }, "");
  };
  const source: Signal<string | number | null> = signal<string | number | null>(null);
  clientEffect(() => {
    const k = String(value("kind") ?? "");
    source.set(/electric/.test(k) ? "electric" : k === "heat_pump" ? "heat_pump" : "boiler");
  });
  /** Half-typed ids are not saved: only an entity that exists, or none. */
  const link = (key: string, v: unknown) => {
    const id = typeof v === "string" ? v : null;
    if (id !== (value(key) ?? null) && (id === null || entityIds().includes(id))) props.patch({ [key]: id }, `link:${key}`);
  };
  /** Water-heated floors and walls: one valve per pipe loop, any number. */
  const valves = hasValves(kind as Emitter["kind"]);
  const linkValves = (v: unknown) => {
    const [first, ...more] = Array.isArray(v) ? (v as string[]) : [];
    props.patch({ entity_id: first ?? null, extra_valves: more.length ? more : undefined }, "");
  };
  const plant = kind !== "device" && !["radiator", "underfloor", "mat", "wall_heating", "ac"].includes(kind);
  return (
    <Show when={!!props.thing()}>
      <section class="flex flex-col gap-3 rounded-2xl border border-separator p-3" aria-label={thingName(props.thing()!)}>
        <div>
          <p class="font-medium">{kind === "device" ? thingName(props.thing()!) : kindName(kind)}</p>
          <p class="text-sm text-muted tabular-nums">
            {[props.thing()?.room?.name, isZone(kind) && `\u2066${area(props.thing()?.polygon ?? []).toFixed(1)} m²\u2069`].filter(Boolean).join(" · ")}
          </p>
          {kind === "device" && <p class="truncate font-mono text-[11px] text-muted">{props.thing()?.ref.id}</p>}
        </div>
        {kind !== "device" && (
          <form
            class="flex flex-col gap-1"
            onSubmit={(e: Event) => {
              e.preventDefault();
              commitName();
            }}
            onFocusOut={commitName}
          >
            <span class="text-xs font-medium text-muted">{t("home.planedit.field.name")}</span>
            <TextField variant={FIELD} aria-label={t("home.planedit.field.name")} value={name} autoComplete="off" placeholder={kindName(kind)} />
          </form>
        )}
        {kind === "source" && (
          <Segment
            aria-label={t("home.planedit.field.source_kind")}
            size="sm"
            selectedKey={source}
            onSelectionChange={(k: string | number) => {
              if (k !== value("kind")) props.patch({ kind: k }, "");
            }}
          >
            {SOURCE_KINDS.map((k) => (
              <Segment.Item id={k}>{t(`home.planedit.source.${k}`)}</Segment.Item>
            ))}
          </Segment>
        )}
        {ROWS[kind].map((r) => (
          <label class="flex flex-col gap-1">
            <span class="text-xs font-medium text-muted">{t(`home.planedit.field.${r.field}`)}</span>
            <NumInput
              aria-label={t(`home.planedit.field.${r.field}`)}
              value={() => (value(r.key) as number | null | undefined) ?? undefined}
              placeholder={r.auto !== undefined ? String(r.auto) : t("home.planedit.field.auto")}
              min={r.min}
              max={r.max}
              step={r.step}
              onChange={(v) => {
                // a device always has a height
                if (v !== null || kind !== "device") props.patch({ [r.key]: v }, r.key);
              }}
            />
          </label>
        ))}
        {valves && (
          <div class="flex flex-col gap-1">
            <span class="text-xs font-medium text-muted">{t("home.planedit.field.valves")}</span>
            <EntityField multiple strict variant="chips" domains={["switch", "valve", "climate", "number"]} value={() => emitterEntities((props.record() ?? {}) as Partial<Emitter>)} onChange={linkValves} />
            <span class="text-xs text-muted">{t("home.planedit.valves_hint")}</span>
          </div>
        )}
        {kind !== "device" && !valves && (
          <div class="flex flex-col gap-1">
            <span class="text-xs font-medium text-muted">{plant ? t("home.thing.link_state") : t("home.thing.link_valve")}</span>
            <EntityField domains={plant ? STATE_DOMAINS : EMITTER_DOMAINS} value={() => value("entity_id")} onChange={(v) => link("entity_id", v)} />
          </div>
        )}
        {plant && (
          <div class="flex flex-col gap-1">
            <span class="text-xs font-medium text-muted">{t("home.thing.power_sensor")}</span>
            <EntityField domains={["sensor"]} filter={isPower} value={() => value("power_entity")} onChange={(v) => link("power_entity", v)} />
          </div>
        )}
        <Button size="sm" variant="danger-soft" class="self-start" onPress={props.onDelete}>
          <Icon icon={Trash2} size={16} />
          {t("home.planedit.remove_thing")}
        </Button>
        <p class="text-xs text-muted">{isZone(kind) ? t("home.planedit.zone_tips") : t("home.planedit.thing_tips")}</p>
      </section>
    </Show>
  );
}

/** Space the badges take, for the wall lengths to keep clear of. */
export const badgeBox = (x: Thing, mpp: number): [number, number, number, number] => {
  const [cx, cy]: Pt = badgeAt(x, mpp);
  const r = (badgePx(mpp) + 1) * mpp;
  return [cx - r, cy - r, cx + r, cy + r];
};
