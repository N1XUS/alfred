// i18n: strict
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
import { t } from "../lib/i18n.ts";

const SMALL_WIDE: WidgetSize[] = ["small", "medium"];
const ALL: WidgetSize[] = ["small", "medium", "large"];

/** Classic tile as the default of one or more domains. */
function tile(id: string, domains: string[], description: () => string = () => t("dashboards.widget.registry.desc.tile")): WidgetDef {
  return {
    id,
    get label() {
      return t("dashboards.widget.registry.label.tile");
    },
    get description() {
      return description();
    },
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

const WIDGETS: WidgetDef[] = [
  // ---------- climate ----------
  tile("climate.compact", ["climate"], () => t("dashboards.widget.registry.desc.climate_compact")),
  {
    id: "climate.gauge",
    get label() {
      return t("dashboards.widget.registry.label.gauge");
    },
    get description() {
      return t("dashboards.widget.registry.desc.climate_gauge");
    },
    domains: ["climate"],
    supports: (st) => climateHasTarget(st) || climateHasRange(st) || climateCurrent(st) !== undefined,
    sizes: ALL,
    defaultSize: "small",
    component: ClimateGauge,
  },
  {
    id: "climate.dial",
    get label() {
      return t("dashboards.widget.registry.label.dial");
    },
    get description() {
      return t("dashboards.widget.registry.desc.climate_dial");
    },
    domains: ["climate"],
    supports: (st) => climateHasTarget(st) || climateHasRange(st),
    sizes: ["medium", "large"],
    defaultSize: "large",
    lazy: true,
    options: obj({
      show_modes: { type: "boolean", get title() {
          return t("dashboards.widget.registry.opt.show_modes");
        }, default: true },
      show_presets: { type: "boolean", get title() {
          return t("dashboards.widget.registry.opt.show_presets");
        }, default: true },
    }),
    component: ClimateDial,
  },

  // ---------- sensor ----------
  tile("sensor.value", ["sensor"], () => t("dashboards.widget.registry.desc.sensor_value")),
  {
    id: "sensor.prices",
    get label() {
      return t("dashboards.widget.registry.label.price_bars");
    },
    get description() {
      return t("dashboards.widget.registry.desc.sensor_prices");
    },
    domains: ["sensor"],
    supports: hasPriceProfile,
    sizes: ["medium", "large"],
    defaultSize: "medium",
    component: PricesWidget,
  },
  {
    id: "sensor.big_icon",
    get label() {
      return t("dashboards.widget.registry.label.big_icon");
    },
    get description() {
      return t("dashboards.widget.registry.desc.sensor_big_icon");
    },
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
    get label() {
      return t("dashboards.widget.registry.label.gauge");
    },
    get description() {
      return t("dashboards.widget.registry.desc.sensor_gauge");
    },
    domains: ["sensor"],
    supports: isNumericState,
    sizes: ALL,
    defaultSize: "small",
    options: obj({
      min: { type: "number", get title() {
          return t("dashboards.widget.registry.opt.minimum");
        } },
      max: { type: "number", get title() {
          return t("dashboards.widget.registry.opt.maximum");
        } },
      warn: { type: "number", get title() {
          return t("dashboards.widget.registry.opt.warning_from");
        } },
      crit: { type: "number", get title() {
          return t("dashboards.widget.registry.opt.critical_from");
        } },
      invert: {
        type: "boolean",
        get title() {
          return t("dashboards.widget.registry.opt.lower_values_are_worse");
        },
      },
    }),
    customDefaults: gaugeDefaults,
    component: SensorGauge,
  },
  {
    id: "sensor.sparkline",
    get label() {
      return t("dashboards.widget.registry.label.sparkline");
    },
    get description() {
      return t("dashboards.widget.registry.desc.sensor_sparkline");
    },
    domains: ["sensor"],
    supports: isNumericState,
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    lazy: true,
    options: obj({
      hours: {
        type: "integer",
        get title() {
          return t("dashboards.widget.registry.opt.hours_of_history");
        },
        enum: [6, 12, 24, 48],
        default: 24,
      },
    }),
    component: SensorSparkline,
  },
  {
    id: "sensor.graph",
    get label() {
      return t("dashboards.widget.registry.label.graph");
    },
    get description() {
      return t("dashboards.widget.registry.desc.sensor_graph");
    },
    domains: ["sensor"],
    supports: isNumericState,
    sizes: ["medium", "large"],
    defaultSize: "medium",
    lazy: true,
    options: obj({
      hours: {
        type: "integer",
        get title() {
          return t("dashboards.widget.registry.opt.default_range_hours");
        },
        enum: [6, 24, 168],
        default: 24,
      },
      show_stats: {
        type: "boolean",
        get title() {
          return t("dashboards.widget.registry.opt.show_min_mean_max");
        },
        default: true,
      },
    }),
    component: SensorGraph,
  },

  // ---------- binary_sensor ----------
  tile("binary_sensor.tile", ["binary_sensor"]),
  {
    id: "binary_sensor.icon",
    get label() {
      return t("dashboards.widget.registry.label.icon_card");
    },
    get description() {
      return t("dashboards.widget.registry.desc.binary_sensor_icon");
    },
    domains: ["binary_sensor"],
    sizes: ALL,
    defaultSize: "small",
    component: BinaryIconCard,
  },

  // ---------- light ----------
  tile("light.tile", ["light"], () => t("dashboards.widget.registry.desc.light_tile")),
  {
    id: "light.color",
    get label() {
      return t("dashboards.widget.registry.label.color");
    },
    get description() {
      return t("dashboards.widget.registry.desc.light_color");
    },
    domains: ["light"],
    supports: (st) => lightHasColor(st) || lightHasColorTemp(st),
    sizes: ALL,
    defaultSize: "medium",
    lazy: true,
    options: obj({
      favorites: {
        type: "string",
        get title() {
          return t("dashboards.widget.registry.opt.favorite_colors");
        },
        get description() {
          return t("dashboards.widget.registry.opt_hint.hex_colors_separated");
        },
      },
      show_effects: {
        type: "boolean",
        get title() {
          return t("dashboards.widget.registry.opt.show_effects_large_size");
        },
        default: true,
      },
    }),
    component: LightColor,
  },

  // ---------- cover ----------
  tile("cover.buttons", ["cover"], () => t("dashboards.widget.registry.desc.cover_buttons")),
  {
    id: "cover.position",
    get label() {
      return t("dashboards.widget.registry.label.position");
    },
    get description() {
      return t("dashboards.widget.registry.desc.cover_position");
    },
    domains: ["cover"],
    supports: coverHasPosition,
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    component: CoverPosition,
  },
  {
    id: "cover.tilt",
    get label() {
      return t("dashboards.widget.registry.label.tilt");
    },
    get description() {
      return t("dashboards.widget.registry.desc.cover_tilt");
    },
    domains: ["cover"],
    supports: coverHasTilt,
    sizes: SMALL_WIDE,
    defaultSize: "small",
    component: CoverTilt,
  },

  // ---------- fan ----------
  tile("fan.tile", ["fan"], () => t("dashboards.widget.registry.desc.fan_tile")),
  {
    id: "fan.full",
    get label() {
      return t("dashboards.widget.registry.label.full");
    },
    get description() {
      return t("dashboards.widget.registry.desc.fan_full");
    },
    domains: ["fan"],
    supports: (st) => fanHasSpeed(st) || fanHasOscillate(st) || fanHasDirection(st) || fanPresets(st).length > 0,
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    component: FanFull,
  },

  // ---------- media_player ----------
  tile("media_player.compact", ["media_player"], () => t("dashboards.widget.registry.desc.media_player_compact")),
  {
    id: "media_player.full",
    get label() {
      return t("dashboards.widget.registry.label.full");
    },
    get description() {
      return t("dashboards.widget.registry.desc.media_player_full");
    },
    domains: ["media_player"],
    sizes: ["medium", "large"],
    defaultSize: "medium",
    options: obj({
      show_artwork: { type: "boolean", get title() {
          return t("dashboards.widget.registry.opt.show_artwork");
        }, default: true },
    }),
    component: MediaFull,
  },

  // ---------- lock ----------
  tile("lock.tile", ["lock"]),
  {
    id: "lock.button",
    get label() {
      return t("dashboards.widget.registry.label.big_button");
    },
    get description() {
      return t("dashboards.widget.registry.desc.lock_button");
    },
    domains: ["lock"],
    sizes: ["small"],
    defaultSize: "small",
    component: LockButtonWidget,
  },

  // ---------- select / number ----------
  {
    id: "heating.overview",
    get label() {
      return t("dashboards.widget.registry.label.heating");
    },
    get description() {
      return t("dashboards.widget.registry.desc.heating_overview");
    },
    domains: ["select"],
    supports: (st) => st?.entity_id === "select.heating_mode",
    sizes: ALL,
    defaultSize: "large",
    isDefault: (st) => st?.entity_id === "select.heating_mode",
    lazy: true,
    component: HeatingOverview,
  },
  tile("select.dropdown", ["select", "input_select"], () => t("dashboards.widget.registry.desc.select_dropdown")),
  {
    id: "select.buttons",
    get label() {
      return t("dashboards.widget.registry.label.buttons");
    },
    get description() {
      return t("dashboards.widget.registry.desc.select_buttons");
    },
    domains: ["select", "input_select"],
    supports: (st) => list(st?.attributes.options).length > 0 && list(st?.attributes.options).length <= 12,
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    component: SelectButtons,
  },
  tile("number.slider", ["number", "input_number"], () => t("dashboards.widget.registry.desc.number_slider")),
  {
    id: "number.stepper",
    get label() {
      return t("dashboards.widget.registry.label.stepper");
    },
    get description() {
      return t("dashboards.widget.registry.desc.number_stepper");
    },
    domains: ["number", "input_number"],
    sizes: ["small"],
    defaultSize: "small",
    component: NumberStepper,
  },
  {
    id: "number.input",
    get label() {
      return t("dashboards.widget.registry.label.input");
    },
    get description() {
      return t("dashboards.widget.registry.desc.number_input");
    },
    domains: ["number", "input_number"],
    sizes: ["small"],
    defaultSize: "small",
    component: NumberInputWidget,
  },

  // ---------- remote (IR) ----------
  {
    id: "remote.buttons",
    get label() {
      return t("dashboards.widget.registry.label.buttons");
    },
    get description() {
      return t("dashboards.widget.registry.desc.remote_buttons");
    },
    domains: ["remote"],
    sizes: ALL,
    defaultSize: "medium",
    isDefault: true,
    options: obj({
      device: {
        type: "string",
        get title() {
          return t("dashboards.widget.registry.opt.device");
        },
        get description() {
          return t("dashboards.widget.registry.opt_hint.only_this_device");
        },
      },
      columns: { type: "integer", get title() {
          return t("dashboards.widget.registry.opt.columns");
        }, minimum: 2, maximum: 6 },
    }),
    component: RemoteButtons,
  },

  // ---------- weather ----------
  // Forecast (with the condition illustration) is the weather default; listed first so it wins over the tile.
  {
    id: "weather.forecast",
    get label() {
      return t("dashboards.widget.registry.label.forecast");
    },
    get description() {
      return t("dashboards.widget.registry.desc.weather_forecast");
    },
    domains: ["weather"],
    sizes: ["medium", "large"],
    defaultSize: "medium",
    isDefault: true,
    options: obj({
      days: {
        type: "integer",
        get title() {
          return t("dashboards.widget.registry.opt.days");
        },
        minimum: 3,
        maximum: 7,
        default: 5,
      },
    }),
    component: WeatherForecast,
  },
  tile("weather.compact", ["weather"], () => t("dashboards.widget.registry.desc.weather_compact")),

  // ---------- helpers & newer domains ----------
  {
    id: "timer.countdown",
    get label() {
      return t("dashboards.widget.registry.label.countdown");
    },
    get description() {
      return t("dashboards.widget.registry.desc.timer_countdown");
    },
    domains: ["timer"],
    sizes: ALL,
    defaultSize: "small",
    isDefault: true,
    component: TimerWidget,
  },
  tile("alarm.tile", ["alarm_control_panel"], () => t("dashboards.widget.registry.desc.alarm_tile")),
  {
    id: "alarm.keypad",
    get label() {
      return t("dashboards.widget.registry.label.keypad");
    },
    get description() {
      return t("dashboards.widget.registry.desc.alarm_keypad");
    },
    domains: ["alarm_control_panel"],
    sizes: ["medium", "large"],
    defaultSize: "large",
    component: AlarmWidget,
  },
  {
    id: "todo.list",
    get label() {
      return t("dashboards.widget.registry.label.list");
    },
    get description() {
      return t("dashboards.widget.registry.desc.todo_list");
    },
    domains: ["todo"],
    sizes: ["medium", "large"],
    defaultSize: "medium",
    isDefault: true,
    component: TodoWidget,
  },
  {
    id: "calendar.agenda",
    get label() {
      return t("dashboards.widget.registry.label.agenda");
    },
    get description() {
      return t("dashboards.widget.registry.desc.calendar_agenda");
    },
    domains: ["calendar"],
    sizes: ["medium", "large"],
    defaultSize: "medium",
    isDefault: true,
    component: CalendarWidget,
  },
  {
    id: "vacuum.controls",
    get label() {
      return t("dashboards.widget.registry.label.controls");
    },
    get description() {
      return t("dashboards.widget.registry.desc.vacuum_controls");
    },
    domains: ["vacuum"],
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    isDefault: true,
    component: VacuumWidget,
  },
  {
    id: "humidifier.controls",
    get label() {
      return t("dashboards.widget.registry.label.controls");
    },
    get description() {
      return t("dashboards.widget.registry.desc.humidifier_controls");
    },
    domains: ["humidifier"],
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    isDefault: true,
    component: HumidifierWidget,
  },
  {
    id: "water_heater.controls",
    get label() {
      return t("dashboards.widget.registry.label.controls");
    },
    get description() {
      return t("dashboards.widget.registry.desc.water_heater_controls");
    },
    domains: ["water_heater"],
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    isDefault: true,
    component: WaterHeaterWidget,
  },
  {
    id: "lawn_mower.controls",
    get label() {
      return t("dashboards.widget.registry.label.controls");
    },
    get description() {
      return t("dashboards.widget.registry.desc.lawn_mower_controls");
    },
    domains: ["lawn_mower"],
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    isDefault: true,
    component: LawnMowerWidget,
  },
  {
    id: "event.last",
    get label() {
      return t("dashboards.widget.registry.label.last_event");
    },
    get description() {
      return t("dashboards.widget.registry.desc.event_last");
    },
    domains: ["event"],
    sizes: SMALL_WIDE,
    defaultSize: "small",
    isDefault: true,
    component: EventWidget,
  },
  {
    id: "image.picture",
    get label() {
      return t("dashboards.widget.registry.label.picture");
    },
    get description() {
      return t("dashboards.widget.registry.desc.image_picture");
    },
    domains: ["image"],
    sizes: ["medium", "large"],
    defaultSize: "medium",
    isDefault: true,
    component: ImageWidget,
  },
  tile("valve.tile", ["valve"], () => t("dashboards.widget.registry.desc.valve_tile")),
  {
    id: "valve.controls",
    get label() {
      return t("dashboards.widget.registry.label.controls");
    },
    get description() {
      return t("dashboards.widget.registry.desc.valve_controls");
    },
    domains: ["valve"],
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    component: ValveWidget,
  },
  {
    id: "update.card",
    get label() {
      return t("dashboards.widget.registry.label.versions");
    },
    get description() {
      return t("dashboards.widget.registry.desc.update_card");
    },
    domains: ["update"],
    sizes: SMALL_WIDE,
    defaultSize: "medium",
    isDefault: true,
    component: UpdateWidget,
  },

  // ---------- camera ----------
  {
    id: "camera.snapshot",
    get label() {
      return t("dashboards.widget.registry.label.snapshot");
    },
    get description() {
      return t("dashboards.widget.registry.desc.camera_snapshot");
    },
    domains: ["camera"],
    sizes: ALL,
    defaultSize: "medium",
    isDefault: true,
    options: obj({
      interval: { type: "integer", get title() {
          return t("dashboards.widget.registry.opt.refresh_every_seconds");
        }, minimum: 1, maximum: 3600, default: 10 },
    }),
    component: CameraSnapshotWidget,
  },
  {
    id: "camera.live",
    get label() {
      return t("dashboards.widget.registry.label.live");
    },
    get description() {
      return t("dashboards.widget.registry.desc.camera_live");
    },
    domains: ["camera"],
    sizes: ALL,
    defaultSize: "medium",
    lazy: true,
    options: obj({
      show_ptz: { type: "boolean", get title() {
          return t("dashboards.widget.registry.opt.show_ptz_controls_ptz");
        }, default: true },
    }),
    component: CameraLiveWidget,
  },

  // ---------- anything else ----------
  {
    id: "tile",
    get label() {
      return t("dashboards.widget.registry.label.tile");
    },
    get description() {
      return t("dashboards.widget.registry.desc.tile");
    },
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

function defaultWidget(entityId: string, st: State | undefined): WidgetDef {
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
