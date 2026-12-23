// i18n: strict
// Heating (domain `heating`): read-mostly glance data. Configuration happens through the assistant / MCP tools;
// the UI only reads GET /api/heating (full status), GET /api/heating/live (per-room render data for the 3D house)
// and calls the quick actions heating.boost, heating.set_mode and heating.hot_water_now.
import { signal } from "@rivetjs/reactivity";
import { api, errorMessage, request } from "./client.ts";
import { callService } from "./store.ts";
import { subscribeEvents } from "./ws.ts";
import type { Dict } from "./types.ts";
import { formatNumber } from "../lib/format.ts";
import { t, type HubI18n } from "../lib/i18n.ts";

export type SystemMode = "home" | "away" | "vacation" | "off";
export type ZoneState = "heating" | "cooling" | "idle" | "window" | "away" | "off";
export type EmitterKind =
  "trv" | "radiator" | "underfloor" | "electric_screed" | "electric_mat" | "ir_panel" | "convector" | "air_conditioner" | "wall_heating";
export type TariffLevel = "cheap" | "normal" | "expensive";

interface Band {
  min: number;
  ideal: number;
  max: number;
}

interface EmitterStatus {
  id: string;
  name: string;
  kind: EmitterKind;
  entity_id?: string | null;
  /** Further valves of the same heated floor / wall panel. */
  extra_valves?: string[];
  on: boolean;
  /** 0..1 */
  level: number;
  power_w: number;
  power_measured: boolean;
  today_kwh: number;
}

export interface ZoneStatus {
  id: string;
  name: string;
  entity_id: string;
  area_id?: string | null;
  operative: number | null;
  air: number | null;
  floor_surface: number | null;
  target: number;
  band: Band;
  humidity: number | null;
  hvac_action: "heating" | "cooling" | "idle" | "off";
  state: ZoneState;
  window_open: boolean;
  reason: string;
  /** Message key of `reason` (render with `hubText`). */
  i18n?: HubI18n | null;
  next_change: { at: string; temperature: number } | null;
  status_lines: string[];
  /** Message keys of `status_lines`, item by item (`{text, params}`). */
  status_i18n?: (HubI18n | null)[];
  emitters: EmitterStatus[];
  power_w: number;
  power_measured: boolean;
  today_kwh: number;
  today_cost: number;
  /** Last 24 h in 30-min points; heating 0..1. */
  history: { times: string[]; temp: (number | null)[]; heating: number[] } | null;
}

export interface SourceStatus {
  id: string;
  name: string;
  kind: string;
  on: boolean;
  stages_on: number;
  stages: number;
  modulation: number | null;
  flow_temp: number | null;
  power_w: number;
  power_measured: boolean;
  starts_today: number;
}

/** A hot-water cylinder (coil from a boiler, or a standalone electric heater with its own thermostat). */
export interface DhwStatus {
  id: string;
  name: string;
  area_id: string | null;
  /** `water_heater.<id>` */
  entity_id: string;
  temperature: number | null;
  /** No temperature sensor: energy-model estimate. */
  estimated: boolean;
  sensor_failed: boolean;
  target: number;
  min: number;
  max: number;
  volume_l: number;
  heat_source: "element" | "boiler";
  mode: "eco" | "performance" | "off";
  state: "charging" | "ready" | "idle" | "off";
  charging: boolean;
  heating: boolean;
  /** 0..1 */
  charge_level: number | null;
  reason: string;
  i18n?: HubI18n | null;
  next_charge: { from: string; to: string; kind: "top_up" | "boost" | "peak" | "legionella" } | null;
  ready_by: string | null;
  legionella_active: boolean;
  power_w: number;
  today_kwh: number;
}

interface BufferStatus {
  name: string;
  area_id: string | null;
  entity_id: string;
  charge_pct: number | null;
  kwh: number | null;
  top: number | null;
  bottom: number | null;
  charging: boolean;
  sensor_failed: boolean;
  min_useful: number;
  max: number;
  flow: number | null;
  flow_target: number | null;
  valve: number | null;
}

interface Decision {
  from: string;
  to: string;
  subject: string;
  text: string;
  i18n?: HubI18n | null;
  /** Estimated saving of this block against plain thermostats (currency units, ≥ 0). */
  saved: number;
}

interface HeatingPlan {
  times: string[];
  price: number[];
  /** Total planned heating power per step. */
  heat_kw: number[];
  zones: { id: string; operative: number[]; min: number[]; max: number[] }[];
  decisions: Decision[];
  cost: number;
  baseline_cost: number;
}

export interface HeatingStatus {
  configured: boolean;
  mode: SystemMode;
  effective_mode: SystemMode;
  headline: string;
  /** Message key of `headline`. */
  i18n?: HubI18n | null;
  price: { current: number; unit: string };
  tariff: { price: number; level: TariffLevel; unit: string };
  power_w: number;
  power_measured: boolean;
  today: { kwh: number; cost: number; baseline_cost: number; saved: number; decisions: Decision[] };
  sources: SourceStatus[];
  zones: ZoneStatus[];
  plan: HeatingPlan | null;
  dhw: DhwStatus[];
  buffer: BufferStatus | null;
  /** Burner / compressor starts today, all sources. */
  starts_today: number;
}

/** GET /api/heating/live: compact per-room render data (polled by the 3D house view). */
interface HeatingLive {
  zones: {
    id: string;
    name: string;
    area_id: string | null;
    operative: number | null;
    target: number;
    band: Band;
    state: ZoneState;
    power_w: number;
    power_measured: boolean;
    emitters: { id: string; kind: EmitterKind; on: boolean; level: number; power_w: number; entity_id: string | null; extra_valves?: string[] }[];
  }[];
  sources: { id: string; on: boolean; power_w: number; stages_on: number; stages: number; flow_temp: number | null }[];
  power_w: number;
  updated: string;
}

/** A built-in heating behaviour shown as a "smart automation". */
export interface SmartAutomation {
  id: string;
  name: string;
  enabled: boolean;
  /** What it does, in plain words, with the current settings filled in. */
  plain: string;
  /** Message keys of `name` / `plain`. */
  i18n?: HubI18n | null;
  /** "Take control" can turn it into plain automations. */
  convertible?: boolean;
}

/** Preview of "take control": the automations it would create and what they can't do. */
export interface TakeControlPlan {
  id: string;
  automations: { alias: string; description?: string }[];
  lost: string[];
  /** Message keys of `lost`, item by item. */
  lost_i18n?: (HubI18n | null)[];
}

/** `heating.check_plan`: heating zones no room of the house plan shows, and what each plan room has. */
export interface PlanCheck {
  has_plan: boolean;
  /** `demo`: every device of the zone is simulated by the Demo house. */
  off_plan: { zone: string; name: string; entity_id: string; area_id: string | null; demo: boolean; suggested_room: string | null }[];
  rooms: {
    id: string;
    name: string;
    floor: string;
    area_id: string | null;
    zone: string | null;
    emitters: number;
    emitters_without_valve: number;
    /** Names of other rooms in the same area (they show the same heating). */
    shares_area_with: string[];
  }[];
}

export const heatingApi = {
  status: () => request<HeatingStatus>("heating"),
  live: () => request<HeatingLive>("heating/live"),
  automations: () => request<SmartAutomation[]>("heating/automations"),
  takeControlPlan: (id: string) => request<TakeControlPlan>(`heating/automations/${encodeURIComponent(id)}/take_control`),
  takeControl: (id: string) =>
    request<{ id: string; automations: { id: string; alias: string }[]; lost: string[] }>(`heating/automations/${encodeURIComponent(id)}/take_control`, { method: "POST" }),
};

// ---------- shared store ----------

export const heating = signal<HeatingStatus | null>(null);
export const heatingError = signal("");

let inflight: Promise<void> | null = null;
/** (Re)load GET /api/heating into `heating`. Concurrent calls share one request. */
function loadHeating(): Promise<void> {
  if (inflight) return inflight;
  const p = heatingApi
    .status()
    .then(
      (s) => {
        heating.set(s);
        heatingError.set("");
      },
      (err) => {
        heatingError.set(errorMessage(err));
      },
    )
    .finally(() => {
      inflight = null;
    });
  inflight = p;
  return p;
}

let users = 0;
let timer: ReturnType<typeof setInterval> | null = null;
let unsub: (() => void) | null = null;
let debounce: ReturnType<typeof setTimeout> | null = null;
/** Keep `heating` fresh while at least one view is mounted: live via the `heating_updated` websocket
 * event (fired by the hub whenever the plan or a zone's visible state changes), plus a slow 5-min
 * safety refresh. Returns the release function. */
export function watchHeating(): () => void {
  users++;
  if (users === 1) {
    void loadHeating();
    unsub = subscribeEvents("heating_updated", () => {
      // Coalesce bursts (several zones changing in one tick) into one fetch.
      if (debounce) return;
      debounce = setTimeout(() => {
        debounce = null;
        void loadHeating();
      }, 300);
    });
    timer = setInterval(() => {
      if (document.visibilityState === "visible") void loadHeating();
    }, 300_000);
  }
  let released = false;
  return () => {
    if (released) return;
    released = true;
    users--;
    if (users === 0) {
      if (timer) clearInterval(timer);
      timer = null;
      unsub?.();
      unsub = null;
      if (debounce) clearTimeout(debounce);
      debounce = null;
    }
  };
}

/** Reload now (after a configuration change). */
export const refreshHeating = (): Promise<void> => loadHeating();

export async function checkHeatingPlan(): Promise<PlanCheck> {
  return (await api.callService("heating", "check_plan")).response as PlanCheck;
}

/** POST services/heating/<service> (error toast on failure) and refresh. */
export async function heatingCall(service: "boost" | "set_mode" | "cancel_boost" | "hot_water_now", data: Dict = {}): Promise<boolean> {
  const ok = await callService("heating", service, data);
  void loadHeating();
  return ok;
}

// ---------- formatting ----------

export function fmtTemp(v: number | null | undefined, digits = 1): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "–";
  return `${formatNumber(v, digits)}°`;
}

/** "≈1.2 kW" / "640 W"; estimated values get the ≈ prefix. */
export function fmtPower(w: number, measured = true): string {
  const s = Math.abs(w) >= 1000 ? `${formatNumber(w / 1000, 1)} kW` : `${formatNumber(w, 0)} W`;
  return measured ? s : `≈${s}`;
}

/** The system mode in words ("Home", "Away" …); call while rendering. */
export function modeLabel(m: SystemMode): string {
  return t(`energy.heating.mode.${m}`);
}
