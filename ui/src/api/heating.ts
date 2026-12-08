// Heating (domain `heating`): read-mostly glance data. Configuration happens through the assistant / MCP tools;
// the UI only reads GET /api/heating (full status), GET /api/heating/live (per-room render data for the 3D house)
// and calls the quick actions heating.boost, heating.set_mode and heating.hot_water_now.
import { signal } from "@rivetjs/reactivity";
import { errorMessage, request } from "./client.ts";
import { callService } from "./store.ts";
import { subscribeEvents } from "./ws.ts";
import type { Dict } from "./types.ts";

export type SystemMode = "home" | "away" | "vacation" | "off";
export type ZoneState = "heating" | "cooling" | "idle" | "window" | "away" | "off";
export type EmitterKind =
  "trv" | "radiator" | "underfloor" | "electric_screed" | "electric_mat" | "ir_panel" | "convector" | "air_conditioner" | "wall_heating";
export type TariffLevel = "cheap" | "normal" | "expensive";

export interface Band {
  min: number;
  ideal: number;
  max: number;
}

export interface EmitterStatus {
  id: string;
  name: string;
  kind: EmitterKind;
  entity_id?: string | null;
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
  next_change: { at: string; temperature: number } | null;
  status_lines: string[];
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
  next_charge: { from: string; to: string; kind: "top_up" | "boost" | "peak" | "legionella" } | null;
  ready_by: string | null;
  legionella_active: boolean;
  power_w: number;
  today_kwh: number;
}

export interface BufferStatus {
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

export interface Decision {
  from: string;
  to: string;
  subject: string;
  text: string;
  /** Estimated saving of this block against plain thermostats (currency units, ≥ 0). */
  saved: number;
}

export interface HeatingPlan {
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
export interface HeatingLive {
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
    emitters: { id: string; kind: EmitterKind; on: boolean; level: number; power_w: number; entity_id: string | null }[];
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
  /** "Take control" can turn it into plain automations. */
  convertible?: boolean;
}

/** Preview of "take control": the automations it would create and what they can't do. */
export interface TakeControlPlan {
  id: string;
  automations: { alias: string; description?: string }[];
  lost: string[];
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
export function loadHeating(): Promise<void> {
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

/** POST services/heating/<service> (error toast on failure) and refresh. */
export async function heatingCall(service: "boost" | "set_mode" | "cancel_boost" | "hot_water_now", data: Dict = {}): Promise<boolean> {
  const ok = await callService("heating", service, data);
  void loadHeating();
  return ok;
}

// ---------- formatting ----------

export function fmtTemp(v: number | null | undefined, digits = 1): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "–";
  return `${Number(v.toFixed(digits))}°`;
}

export function clock(iso: string | null | undefined): string {
  if (!iso) return "";
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

/** "≈1.2 kW" / "640 W"; estimated values get the ≈ prefix. */
export function fmtPower(w: number, measured = true): string {
  const s = Math.abs(w) >= 1000 ? `${Number((w / 1000).toFixed(1))} kW` : `${Math.round(w)} W`;
  return measured ? s : `≈${s}`;
}

export function fmtMoney(v: number, unit = "€/kWh"): string {
  const cur = unit.split("/")[0] || "€";
  return cur === "€" || cur === "$" || cur === "£" ? `${cur}${v.toFixed(2)}` : `${v.toFixed(2)} ${cur}`;
}

export const MODE_LABEL: Record<SystemMode, string> = { home: "Home", away: "Away", vacation: "Vacation", off: "Off" };
