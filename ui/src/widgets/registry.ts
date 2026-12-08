// Widget registry: every way an entity can be shown, with the capabilities it needs.
// The domain default (`isDefault`) is the classic tile, so dashboards look as before until a widget is picked.
import { domainOf } from "../api/store.ts";
import type { Dict, JSONSchema, State } from "../api/types.ts";
import { schemaDefaults } from "../components/SchemaForm.tsx";
import {
  climateCurrent,
  climateHasRange,
  climateHasTarget,
  coverHasPosition,
  coverHasTilt,
  deviceClass,
  fanHasDirection,
  fanHasOscillate,
  fanHasSpeed,
  fanPresets,
  isNumericState,
  lightHasBrightness,
  lightHasColor,
  lightHasColorTemp,
  list,
} from "./caps.ts";
import {
  BinaryIconCard,
  ClimateDial,
  ClimateGauge,
  CoverPosition,
  CoverTilt,
  FanFull,
  HeatingOverview,
  LightColor,
  LockButtonWidget,
  MediaFull,
  NumberInputWidget,
  NumberStepper,
  RemoteButtons,
  SelectButtons,
  SensorBigIcon,
  SensorGauge,
  SensorGraph,
  SensorSparkline,
  TileWidget,
  WeatherForecast,
  AlarmWidget,
  TimerWidget,
  TodoWidget,
  CalendarWidget,
  VacuumWidget,
  HumidifierWidget,
  WaterHeaterWidget,
  LawnMowerWidget,
  EventWidget,
  ImageWidget,
  UpdateWidget,
  ValveWidget,
} from "./components.tsx";
import { gaugeDefaults } from "./sensor/Gauge.tsx";
import { hasPriceProfile, PricesWidget } from "./sensor/Prices.tsx";
import { CameraLiveWidget, CameraSnapshotWidget } from "./camera/index.tsx";
import { presetFor } from "./sensor/thresholds.ts";
import type { WidgetDef, WidgetSize } from "./types.ts";

const SMALL_WIDE: WidgetSize[] = ["small", "medium"];
const ALL: WidgetSize[] = ["small", "medium", "large"];

/** Classic tile as the default of one or more domains. */
function tile(id: string, domains: string[], description = "Icon, name, state and a quick control."): WidgetDef {
  return {
    id,
    label: "Tile",
    description,
    domains,
    sizes: SMALL_WIDE,
    defaultSize: "small",
    isDefault: true,
    component: TileWidget,
  };
}

const obj = (properties: Record<string, JSONSchema>): JSONSchema => ({
  type: "object",
  properties,
});

export const WIDGETS: WidgetDef[] = [
  // ---------- climate ----------
  tile("climate.compact", ["climate"], "Current temperature and a target stepper."),
  {
    id: "climate.gauge",
    label: "Gauge",
    description: "Arc gauge of the current temperature against the target.",
    domains: ["climate"],
    supports: (st) => climateHasTarget(st) || climateHasRange(st) || climateCurrent(st) !== undefined,
    sizes: ALL,
    defaultSize: "small",
    component: ClimateGauge,
  },
  {
    id: "climate.dial",
    label: "Dial",
    description: "Round thermostat dial: drag to set the target (two handles for heat/cool ranges), modes and presets.",
    domains: ["climate"],
    supports: (st) => climateHasTarget(st) || climateHasRange(st),
    sizes: ["medium", "large"],
    defaultSize: "large",
    lazy: true,
    options: obj({
      show_modes: { type: "boolean", title: "Show modes", default: true },
      show_presets: { type: "boolean", title: "Show presets", default: true },
    }),
    component: ClimateDial,
  },

  // ---------- sensor ----------
  tile("sensor.value", ["sensor"], "The value with its unit."),
  {
    id: "sensor.prices",
    label: "Price bars",
    description: "Electricity prices per hour today (large: and tomorrow), the current hour outlined, cheap hours green.",
    domains: ["sensor"],
    supports: hasPriceProfile,
    sizes: ["medium", "large"],
    defaultSize: "medium",
    component: PricesWidget,
  },
  {
    id: "sensor.big_icon",
    label: "Big icon",
    description: "Large icon whose color and symbol follow thresholds (e.g. cold = blue snowflake, hot = orange flame).",
    domains: ["sensor"],
    supports: isNumericState,
    sizes: ALL,
    defaultSize: "small",
    customOptions: ["thresholds"],
    customDefaults: (st) => ({ rules: presetFor(deviceClass(st)) }),
    component: SensorBigIcon,
  },
  {
    id: "sensor.gauge",
    label: "Gauge",
    description: "Arc gauge between a minimum and maximum, with warning and critical bands.",
    domains: ["sensor"],
    supports: isNumericState,
    sizes: ALL,
    defaultSize: "small",
    options: obj({
      min: { type: "number", title: "Minimum" },
      max: { type: "number", title: "Maximum" },
      warn: { type: "number", title: "Warning from" },
      crit: { type: "number", title: "Critical from" },
      invert: {
        type: "boolean",
        title: "Lower values are worse (e.g. battery)",
      },
    }),
    customDefaults: gaugeDefaults,
    component: SensorGauge,
  },
  {
    id: "sensor.sparkline",
    label: "Sparkline",
    description: "The value with a mini chart of recent history.",
    domains: ["sensor"],
    supports: isNumericState,
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    lazy: true,
    options: obj({
      hours: {
        type: "integer",
        title: "Hours of history",
        enum: [6, 12, 24, 48],
        default: 24,
      },
    }),
    component: SensorSparkline,
  },
  {
    id: "sensor.graph",
    label: "Graph",
    description: "History chart with a range switch and min / mean / max.",
    domains: ["sensor"],
    supports: isNumericState,
    sizes: ["medium", "large"],
    defaultSize: "medium",
    lazy: true,
    options: obj({
      hours: {
        type: "integer",
        title: "Default range (hours)",
        enum: [6, 24, 168],
        default: 24,
      },
      show_stats: {
        type: "boolean",
        title: "Show min / mean / max",
        default: true,
      },
    }),
    component: SensorGraph,
  },

  // ---------- binary_sensor ----------
  tile("binary_sensor.tile", ["binary_sensor"]),
  {
    id: "binary_sensor.icon",
    label: "Icon card",
    description: "Large icon and wording for the device class (open / closed, detected / clear, wet / dry …).",
    domains: ["binary_sensor"],
    sizes: ALL,
    defaultSize: "small",
    component: BinaryIconCard,
  },

  // ---------- light ----------
  tile("light.tile", ["light"], "Toggle and brightness."),
  {
    id: "light.color",
    label: "Color",
    description: "Hue-style: color wheel, white temperature, brightness, favorite colors and effects (only what the light supports).",
    domains: ["light"],
    supports: (st) => lightHasColor(st) || lightHasColorTemp(st),
    sizes: ALL,
    defaultSize: "medium",
    lazy: true,
    options: obj({
      favorites: {
        type: "string",
        title: "Favorite colors",
        description: "Hex colors separated by commas, e.g. #ff9500, #007aff.",
      },
      show_effects: {
        type: "boolean",
        title: "Show effects (large size)",
        default: true,
      },
    }),
    component: LightColor,
  },

  // ---------- cover ----------
  tile("cover.buttons", ["cover"], "Open, stop and close buttons."),
  {
    id: "cover.position",
    label: "Position",
    description: "Position slider with a shade preview.",
    domains: ["cover"],
    supports: coverHasPosition,
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    component: CoverPosition,
  },
  {
    id: "cover.tilt",
    label: "Tilt",
    description: "Slat tilt slider and buttons.",
    domains: ["cover"],
    supports: coverHasTilt,
    sizes: SMALL_WIDE,
    defaultSize: "small",
    component: CoverTilt,
  },

  // ---------- fan ----------
  tile("fan.tile", ["fan"], "Toggle and speed."),
  {
    id: "fan.full",
    label: "Full",
    description: "Speed, preset modes, oscillation and direction.",
    domains: ["fan"],
    supports: (st) => fanHasSpeed(st) || fanHasOscillate(st) || fanHasDirection(st) || fanPresets(st).length > 0,
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    component: FanFull,
  },

  // ---------- media_player ----------
  tile("media_player.compact", ["media_player"], "Title and play / pause."),
  {
    id: "media_player.full",
    label: "Full",
    description: "Artwork, transport, volume, mute and source.",
    domains: ["media_player"],
    sizes: ["medium", "large"],
    defaultSize: "medium",
    options: obj({
      show_artwork: { type: "boolean", title: "Show artwork", default: true },
    }),
    component: MediaFull,
  },

  // ---------- lock ----------
  tile("lock.tile", ["lock"]),
  {
    id: "lock.button",
    label: "Big button",
    description: "One large lock / unlock button.",
    domains: ["lock"],
    sizes: ["small"],
    defaultSize: "small",
    component: LockButtonWidget,
  },

  // ---------- select / number ----------
  {
    id: "heating.overview",
    label: "Heating",
    description: "House heating at a glance: power, today's cost, tariff, mode and every room.",
    domains: ["select"],
    supports: (st) => st?.entity_id === "select.heating_mode",
    sizes: ALL,
    defaultSize: "large",
    isDefault: (st) => st?.entity_id === "select.heating_mode",
    lazy: true,
    component: HeatingOverview,
  },
  tile("select.dropdown", ["select", "input_select"], "A dropdown of the options."),
  {
    id: "select.buttons",
    label: "Buttons",
    description: "One button per option.",
    domains: ["select", "input_select"],
    supports: (st) => list(st?.attributes.options).length > 0 && list(st?.attributes.options).length <= 12,
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    component: SelectButtons,
  },
  tile("number.slider", ["number", "input_number"], "A slider between min and max."),
  {
    id: "number.stepper",
    label: "Stepper",
    description: "Minus / plus buttons in steps.",
    domains: ["number", "input_number"],
    sizes: ["small"],
    defaultSize: "small",
    component: NumberStepper,
  },
  {
    id: "number.input",
    label: "Input",
    description: "Type an exact value.",
    domains: ["number", "input_number"],
    sizes: ["small"],
    defaultSize: "small",
    component: NumberInputWidget,
  },

  // ---------- remote (IR) ----------
  {
    id: "remote.buttons",
    label: "Buttons",
    description: "A grid of learned commands, plus learning new ones.",
    domains: ["remote"],
    sizes: ALL,
    defaultSize: "medium",
    isDefault: true,
    options: obj({
      device: {
        type: "string",
        title: "Device",
        description: "Only this device's commands (empty = all).",
      },
      columns: { type: "integer", title: "Columns", minimum: 2, maximum: 6 },
    }),
    component: RemoteButtons,
  },

  // ---------- weather ----------
  // Forecast (with the condition illustration) is the weather default; listed first so it wins over the tile.
  {
    id: "weather.forecast",
    label: "Forecast",
    description: "Current conditions and a daily forecast.",
    domains: ["weather"],
    sizes: ["medium", "large"],
    defaultSize: "medium",
    isDefault: true,
    options: obj({
      days: {
        type: "integer",
        title: "Days",
        minimum: 3,
        maximum: 7,
        default: 5,
      },
    }),
    component: WeatherForecast,
  },
  tile("weather.compact", ["weather"], "Temperature and humidity."),

  // ---------- helpers & newer domains ----------
  {
    id: "timer.countdown",
    label: "Countdown",
    description: "Remaining time with start, pause and cancel.",
    domains: ["timer"],
    sizes: ALL,
    defaultSize: "small",
    isDefault: true,
    component: TimerWidget,
  },
  tile("alarm.tile", ["alarm_control_panel"], "State of the alarm panel."),
  {
    id: "alarm.keypad",
    label: "Keypad",
    description: "Code keypad, arm modes and disarm.",
    domains: ["alarm_control_panel"],
    sizes: ["medium", "large"],
    defaultSize: "large",
    component: AlarmWidget,
  },
  {
    id: "todo.list",
    label: "List",
    description: "Items with add, complete, reorder and remove.",
    domains: ["todo"],
    sizes: ["medium", "large"],
    defaultSize: "medium",
    isDefault: true,
    component: TodoWidget,
  },
  {
    id: "calendar.agenda",
    label: "Agenda",
    description: "The next 7 days, grouped by day; the event in progress is marked.",
    domains: ["calendar"],
    sizes: ["medium", "large"],
    defaultSize: "medium",
    isDefault: true,
    component: CalendarWidget,
  },
  {
    id: "vacuum.controls",
    label: "Controls",
    description: "Activity and battery, clean or pause, send home, locate and suction level.",
    domains: ["vacuum"],
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    isDefault: true,
    component: VacuumWidget,
  },
  {
    id: "humidifier.controls",
    label: "Controls",
    description: "On/off, target humidity, mode and the current reading.",
    domains: ["humidifier"],
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    isDefault: true,
    component: HumidifierWidget,
  },
  {
    id: "water_heater.controls",
    label: "Controls",
    description: "Water temperature, target stepper, operation mode and power.",
    domains: ["water_heater"],
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    isDefault: true,
    component: WaterHeaterWidget,
  },
  {
    id: "lawn_mower.controls",
    label: "Controls",
    description: "Activity, mow or pause, send to dock.",
    domains: ["lawn_mower"],
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    isDefault: true,
    component: LawnMowerWidget,
  },
  {
    id: "event.last",
    label: "Last event",
    description: "What happened last (e.g. a doorbell ring) and when.",
    domains: ["event"],
    sizes: SMALL_WIDE,
    defaultSize: "small",
    isDefault: true,
    component: EventWidget,
  },
  {
    id: "image.picture",
    label: "Picture",
    description: "The current image, refreshed when it changes.",
    domains: ["image"],
    sizes: ["medium", "large"],
    defaultSize: "medium",
    isDefault: true,
    component: ImageWidget,
  },
  tile("valve.tile", ["valve"], "State of the valve."),
  {
    id: "valve.controls",
    label: "Controls",
    description: "Open, stop and close buttons, plus a position slider when supported.",
    domains: ["valve"],
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    component: ValveWidget,
  },
  {
    id: "update.card",
    label: "Versions",
    description: "Installed and latest version, skip a version.",
    domains: ["update"],
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    isDefault: true,
    component: UpdateWidget,
  },

  // ---------- camera ----------
  {
    id: "camera.snapshot",
    label: "Snapshot",
    description: "Still image refreshed every few seconds (paused while the page is hidden), with name and state.",
    domains: ["camera"],
    sizes: ALL,
    defaultSize: "medium",
    isDefault: true,
    options: obj({
      interval: { type: "integer", title: "Refresh every (seconds)", minimum: 1, maximum: 3600, default: 10 },
    }),
    component: CameraSnapshotWidget,
  },
  {
    id: "camera.live",
    label: "Live",
    description: "Live stream (WebRTC, MSE or MJPEG, with snapshot fallback), mute and PTZ controls.",
    domains: ["camera"],
    sizes: ALL,
    defaultSize: "medium",
    lazy: true,
    options: obj({
      show_ptz: { type: "boolean", title: "Show PTZ controls (PTZ cameras)", default: true },
    }),
    component: CameraLiveWidget,
  },

  // ---------- anything else ----------
  {
    id: "tile",
    label: "Tile",
    description: "Icon, name, state and a quick control.",
    domains: ["*"],
    sizes: SMALL_WIDE,
    defaultSize: "small",
    isDefault: true,
    component: TileWidget,
  },
];

const BY_ID = new Map(WIDGETS.map((w) => [w.id, w]));
const DOMAINS_WITH_WIDGETS = new Set(WIDGETS.flatMap((w) => w.domains).filter((d) => d !== "*"));

export const getWidget = (id: string | undefined): WidgetDef | undefined => (id ? BY_ID.get(id) : undefined);

function matchesDomain(def: WidgetDef, domain: string): boolean {
  return def.domains.includes(domain) || (def.domains.includes("*") && !DOMAINS_WITH_WIDGETS.has(domain));
}

/** Widgets that can show this entity, default first. Unknown state = only domain matches without capability checks. */
export function widgetsFor(entityId: string, st: State | undefined): WidgetDef[] {
  const domain = domainOf(entityId);
  const dc = deviceClass(st);
  const out = WIDGETS.filter((w) => matchesDomain(w, domain) && (!w.deviceClasses || w.deviceClasses.includes(dc)) && (!st || !w.supports || w.supports(st)));
  return out.sort((a, b) => Number(isDefault(b, st)) - Number(isDefault(a, st)));
}

function isDefault(w: WidgetDef, st: State | undefined): boolean {
  return typeof w.isDefault === "function" ? w.isDefault(st) : !!w.isDefault;
}

export function defaultWidget(entityId: string, st: State | undefined): WidgetDef {
  return widgetsFor(entityId, st).find((w) => isDefault(w, st)) ?? BY_ID.get("tile")!;
}

/** The requested widget when it fits the entity, else the domain default. */
export function resolveWidget(entityId: string, st: State | undefined, requested?: string): WidgetDef {
  const req = getWidget(requested);
  if (req && widgetsFor(entityId, st).includes(req)) return req;
  return defaultWidget(entityId, st);
}

export function resolveSize(def: WidgetDef, size: string | undefined): WidgetSize {
  return def.sizes.includes(size as WidgetSize) ? (size as WidgetSize) : def.defaultSize;
}

/** Default option values: schema defaults, then per-entity defaults (presets). */
export function widgetDefaults(def: WidgetDef, st: State | undefined): Dict {
  return {
    ...schemaDefaults(def.options ?? null, {}),
    ...(def.customDefaults?.(st) ?? {}),
  };
}

/** Options merged in order: defaults, entity default choice, dashboard card override. Empty values do not override. */
export function resolveOptions(def: WidgetDef, st: State | undefined, ...layers: (Dict | undefined)[]): Dict {
  const out = widgetDefaults(def, st);
  for (const l of layers) for (const [k, v] of Object.entries(l ?? {})) if (v !== undefined && v !== null && v !== "") out[k] = v;
  return out;
}
