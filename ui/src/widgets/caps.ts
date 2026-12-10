// Capability helpers over entity state attributes, following Home Assistant conventions
// (`supported_features` bitmask, `supported_color_modes`, `effect_list`, `hvac_modes`, …).
// Alfred integrations may also send `supported_features` as a string list ("brightness", "rgb", …): both are accepted.
// Every helper degrades gracefully: a missing attribute means "not supported" unless the value itself is present.
import type { State } from "../api/types.ts";

type Attrs = State["attributes"];

/** Feature check: string list entry, or a bit of the HA bitmask. */
export function feature(st: State | undefined, name: string, bit?: number): boolean {
  const f = st?.attributes.supported_features as unknown;
  if (Array.isArray(f)) return f.includes(name);
  if (typeof f === "number" && bit !== undefined) return (f & bit) !== 0;
  return false;
}

/** Whether `supported_features` is a known bitmask/list (then absence of a bit means "unsupported"). */
export function hasFeatureInfo(st: State | undefined): boolean {
  const f = st?.attributes.supported_features as unknown;
  return typeof f === "number" || Array.isArray(f);
}

export function num(v: unknown): number | undefined {
  if (typeof v === "number" && Number.isFinite(v)) return v;
  if (typeof v === "string" && v.trim() !== "" && Number.isFinite(Number(v))) return Number(v);
  return undefined;
}

export function list(v: unknown): string[] {
  return Array.isArray(v) ? v.map(String) : [];
}

export const attr = (st: State | undefined): Attrs => st?.attributes ?? {};

// ---------- light ----------

const COLOR_MODES = ["hs", "xy", "rgb", "rgbw", "rgbww"];

/** `supported_color_modes`, else derived from Alfred's string features / present attributes. */
export function colorModes(st: State | undefined): string[] {
  const a = attr(st);
  const modes = list(a.supported_color_modes);
  if (modes.length) return modes;
  const out: string[] = [];
  if (feature(st, "rgb") || Array.isArray(a.rgb_color)) out.push("rgb");
  if (Array.isArray(a.hs_color)) out.push("hs");
  if (feature(st, "color_temp") || a.color_temp_kelvin !== undefined || a.min_color_temp_kelvin !== undefined) out.push("color_temp");
  if (!out.length && (feature(st, "brightness") || typeof a.brightness === "number")) out.push("brightness");
  return out.length ? out : ["onoff"];
}

export const lightHasBrightness = (st: State | undefined) => colorModes(st).some((m) => m !== "onoff");
export const lightHasColor = (st: State | undefined) => colorModes(st).some((m) => COLOR_MODES.includes(m));
export const lightHasColorTemp = (st: State | undefined) => colorModes(st).includes("color_temp");
/** Light `effect_list` (LightEntityFeature.EFFECT = 4 alone is not enough: the list names the effects). */
export const lightEffects = (st: State | undefined) => list(attr(st).effect_list);

/** Which color field to send: hs_color when the light takes hs/xy, else rgb_color. */
export function lightColorField(st: State | undefined): "hs_color" | "rgb_color" {
  const m = colorModes(st);
  return m.includes("hs") || m.includes("xy") ? "hs_color" : "rgb_color";
}

export function kelvinRange(st: State | undefined): [number, number] {
  const a = attr(st);
  const min = num(a.min_color_temp_kelvin) ?? (num(a.max_mireds) ? Math.round(1e6 / num(a.max_mireds)!) : 2000);
  const max = num(a.max_color_temp_kelvin) ?? (num(a.min_mireds) ? Math.round(1e6 / num(a.min_mireds)!) : 6500);
  return min < max ? [min, max] : [2000, 6500];
}

// ---------- climate (ClimateEntityFeature) ----------

export const CLIMATE = {
  TARGET_TEMPERATURE: 1,
  TARGET_TEMPERATURE_RANGE: 2,
  TARGET_HUMIDITY: 4,
  FAN_MODE: 8,
  PRESET_MODE: 16,
  SWING_MODE: 32,
};

export function climateHasTarget(st: State | undefined): boolean {
  const a = attr(st);
  return num(a.temperature) !== undefined || num(a.target_temperature) !== undefined || feature(st, "target_temperature", CLIMATE.TARGET_TEMPERATURE);
}
export function climateHasRange(st: State | undefined): boolean {
  const a = attr(st);
  return (
    (num(a.target_temp_low) !== undefined && num(a.target_temp_high) !== undefined) || feature(st, "target_temperature_range", CLIMATE.TARGET_TEMPERATURE_RANGE)
  );
}
export function climateLimits(st: State | undefined): {
  min: number;
  max: number;
  step: number;
} {
  const a = attr(st);
  const min = num(a.min_temp) ?? 7;
  const max = num(a.max_temp) ?? 35;
  const step = num(a.target_temp_step) ?? (a.unit_of_measurement === "°F" ? 1 : 0.5);
  return min < max ? { min, max, step: step > 0 ? step : 0.5 } : { min: 7, max: 35, step: 0.5 };
}
export function climateTarget(st: State | undefined): number | undefined {
  const a = attr(st);
  return num(a.temperature) ?? num(a.target_temperature);
}
export const climateCurrent = (st: State | undefined) => num(attr(st).current_temperature);
export const climatePresets = (st: State | undefined) => list(attr(st).preset_modes);
export const climateFanModes = (st: State | undefined) => list(attr(st).fan_modes);
export const climateSwingModes = (st: State | undefined) => list(attr(st).swing_modes);
export const climateHvacModes = (st: State | undefined) => list(attr(st).hvac_modes);
/** What the device is doing right now: hvac_action, else inferred from the mode. */
export function climateAction(st: State | undefined): "heating" | "cooling" | "drying" | "fan" | "idle" | "off" {
  const a = attr(st);
  const act = String(a.hvac_action ?? "");
  if (act === "heating" || act === "preheating") return "heating";
  if (act === "cooling") return "cooling";
  if (act === "drying") return "drying";
  if (act === "fan") return "fan";
  if (act === "off" || st?.state === "off") return "off";
  if (act) return "idle";
  // No hvac_action: infer from mode vs current/target.
  const cur = climateCurrent(st);
  const t = climateTarget(st);
  if (cur === undefined || t === undefined) return "idle";
  if (st?.state === "heat" && cur < t) return "heating";
  if (st?.state === "cool" && cur > t) return "cooling";
  return "idle";
}
export function climateHasSchedule(st: State | undefined): boolean {
  const s = attr(st).schedule;
  return !!s && typeof s === "object";
}

// ---------- cover (CoverEntityFeature) ----------

export const COVER = {
  OPEN: 1,
  CLOSE: 2,
  SET_POSITION: 4,
  STOP: 8,
  OPEN_TILT: 16,
  CLOSE_TILT: 32,
  STOP_TILT: 64,
  SET_TILT_POSITION: 128,
};
export const coverHasPosition = (st: State | undefined) => num(attr(st).current_position) !== undefined || feature(st, "set_position", COVER.SET_POSITION);
export const coverHasTilt = (st: State | undefined) =>
  num(attr(st).current_tilt_position) !== undefined || feature(st, "set_tilt_position", COVER.SET_TILT_POSITION) || feature(st, "open_tilt", COVER.OPEN_TILT);
export const coverCanStop = (st: State | undefined) => !hasFeatureInfo(st) || feature(st, "stop", COVER.STOP);

// ---------- fan (FanEntityFeature) ----------

export const FAN = { SET_SPEED: 1, OSCILLATE: 2, DIRECTION: 4, PRESET_MODE: 8 };
export const fanHasSpeed = (st: State | undefined) => num(attr(st).percentage) !== undefined || feature(st, "set_speed", FAN.SET_SPEED);
export const fanHasOscillate = (st: State | undefined) => typeof attr(st).oscillating === "boolean" || feature(st, "oscillate", FAN.OSCILLATE);
export const fanHasDirection = (st: State | undefined) => typeof attr(st).direction === "string" || feature(st, "direction", FAN.DIRECTION);
export const fanPresets = (st: State | undefined) => list(attr(st).preset_modes);

// ---------- media_player (MediaPlayerEntityFeature) ----------

export const MEDIA = {
  PAUSE: 1,
  SEEK: 2,
  VOLUME_SET: 4,
  VOLUME_MUTE: 8,
  PREVIOUS_TRACK: 16,
  NEXT_TRACK: 32,
  TURN_ON: 128,
  TURN_OFF: 256,
  PLAY_MEDIA: 512,
  VOLUME_STEP: 1024,
  SELECT_SOURCE: 2048,
  STOP: 4096,
  PLAY: 16384,
  SELECT_SOUND_MODE: 65536,
  BROWSE_MEDIA: 131072,
  GROUPING: 524288,
};
/** Without feature info, assume the basic set (play/pause, tracks, volume): the previous UI behaviour. */
export function mediaSupports(st: State | undefined, name: string, bit: number): boolean {
  return hasFeatureInfo(st) ? feature(st, name, bit) : true;
}
// Strict checks (missing info = unsupported) for the media browser and seeking.
export const canPlayMedia = (st: State | undefined) => feature(st, "play_media", MEDIA.PLAY_MEDIA);
export const canBrowseMedia = (st: State | undefined) => feature(st, "browse_media", MEDIA.BROWSE_MEDIA);
export const canSeek = (st: State | undefined) => feature(st, "seek", MEDIA.SEEK);
export const mediaSources = (st: State | undefined) => list(attr(st).source_list);

// ---------- remote ----------

/** Learned commands grouped by device: accepts `{device: [cmd]}`, `{device: {cmd: code}}` or a flat `[cmd]` list. */
export function remoteCommands(st: State | undefined): { device: string; commands: string[] }[] {
  const c = attr(st).commands as unknown;
  if (Array.isArray(c)) return c.length ? [{ device: "", commands: c.map(String) }] : [];
  if (c && typeof c === "object") {
    return Object.entries(c as Record<string, unknown>).map(([device, v]) => ({
      device,
      commands: Array.isArray(v) ? v.map(String) : v && typeof v === "object" ? Object.keys(v) : [],
    }));
  }
  return [];
}

// ---------- sensor ----------

export const isNumericState = (st: State | undefined) => !!st && st.state.trim() !== "" && Number.isFinite(Number(st.state));
export const deviceClass = (st: State | undefined) => String(attr(st).device_class ?? "");
