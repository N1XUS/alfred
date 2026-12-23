// Dev-only mock of the `heating` integration for mock/server.mjs: GET api/heating, api/heating/suggest,
// api/heating/automations, POST api/services/heating/*, climate.* on climate.heating_* and select.heating_mode.
// Options live in the integration entry (the generic PUT / POST entry handlers of server.mjs edit them, so every
// request re-reads them); runtime state (room / slab temperatures, modes, boosts, windows, learning) lives here.
//
// Demo house: 18 kW electric boiler (3 × 6 kW stages) feeding a Floor 1 underfloor circuit (Living Room slab + Hall
// sub-zone) and a radiator circuit (Living Room, Bedroom, Office TRVs); Bathroom has a 0.75 kW electric mat on its
// own relay. TOU tariff: 0.15 €/kWh 23:00–07:00, 0.35 otherwise. The house planner charges the slab at night.
// Temperatures come from a deterministic first-order model (air node + optional floor node per zone).
//
// Hooks in server.mjs: registerHeatingMock({ integrations, add, setState, states, areas }) at startup and
// `heatingHttp({ seg, method, body, user, res, url })` in the HTTP handler after auth.

import { housePlan } from "./house.mjs";

const MIN = 60_000;
const HOUR = 60 * MIN;
let ctx = null; // { integrations, add, setState, states, areas }

// ---------- static data ----------

const DAYS = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"]; // JS getDay() order
const WEEK = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const B = (from, to, temperature) => ({ from, to, temperature });
const week = (workday, weekend) => Object.fromEntries(WEEK.map((d) => [d, d === "sat" || d === "sun" ? weekend : workday]));
const clone = (v) => JSON.parse(JSON.stringify(v));
const r1 = (v) => (v == null ? null : Math.round(v * 10) / 10);
const r2 = (v) => (v == null ? null : Math.round(v * 100) / 100);
const clamp = (v, a, b) => Math.max(a, Math.min(b, v));

const TEMPLATES = [
  { id: "workday", name: "Workday", description: "Warm mornings and evenings, eco while you are out.", schedule: week([B("06:00", "08:30", 21), B("17:00", "22:30", 21)], [B("07:30", "23:00", 21)]) },
  { id: "home_all_day", name: "Home all day", description: "Comfortable from morning to late evening every day.", schedule: week([B("07:00", "22:30", 21)], [B("07:30", "23:00", 21)]) },
  { id: "bedroom_night", name: "Bedroom", description: "Cool for sleeping, a warm hour when you get up and go to bed.", schedule: week([B("06:00", "07:30", 20), B("21:00", "22:30", 19)], [B("07:30", "09:30", 20), B("21:30", "23:00", 19)]) },
  { id: "office", name: "Office", description: "Working hours on weekdays, eco on weekends.", schedule: week([B("08:00", "18:00", 21)], []) },
];

const EMITTER_TYPES = [
  { type: "trv", label: "Radiator with TRV", gain: 1.8, tau_up_min: 25, tau_down_min: 45, max_floor_temp: null, felt_bonus: 0, power_kw: null },
  { type: "radiator", label: "Radiator (no valve)", gain: 1.6, tau_up_min: 25, tau_down_min: 45, max_floor_temp: null, felt_bonus: 0, power_kw: null },
  { type: "underfloor", label: "Underfloor (water)", gain: 0.4, tau_up_min: 180, tau_down_min: 360, max_floor_temp: 29, felt_bonus: 0.6, power_kw: null },
  { type: "electric_mat", label: "Electric floor mat", gain: 0.8, tau_up_min: 40, tau_down_min: 90, max_floor_temp: 28, felt_bonus: 0.5, power_kw: 0.75 },
  { type: "ir_panel", label: "IR panel", gain: 2, tau_up_min: 4, tau_down_min: 10, max_floor_temp: null, felt_bonus: 1.2, power_kw: 0.6 },
  { type: "convector", label: "Convector / heater", gain: 2.5, tau_up_min: 8, tau_down_min: 20, max_floor_temp: null, felt_bonus: -0.2, power_kw: 2 },
  { type: "electric_screed", label: "Underfloor (electric, screed)", gain: 0.5, tau_up_min: 120, tau_down_min: 240, max_floor_temp: 28, felt_bonus: 0.6, power_kw: null },
  { type: "air_conditioner", label: "Air conditioner", gain: 3, tau_up_min: 10, tau_down_min: 25, max_floor_temp: null, felt_bonus: -0.3, power_kw: 1.2 },
];
const acOnly = (z) => (z.emitters ?? []).length > 0 && z.emitters.every((e) => e.type === "air_conditioner");
const typeInfo = (t) => EMITTER_TYPES.find((x) => x.type === t) ?? EMITTER_TYPES[0];
const PARAMS = ["gain", "tau_up_min", "tau_down_min", "max_floor_temp", "felt_bonus", "power_kw"];
const FLOOR_TYPES = new Set(["underfloor", "electric_mat"]);

const source = (id, name, kind, control, extra = {}) => ({
  id, name, kind, control, entity_id: null, stage_entities: [], stage_select: null, stages: 1, power_kw: 18, efficiency: 1, cop: null,
  flow_entity: null, flow_min: 30, flow_max: 70, weather_curve: null, burner_entity: null, modulation_entity: null, power_sensor: null,
  min_on_min: 5, min_off_min: 5, pump: null, overrun_min: 3, boiler_today: null, ...extra,
});
const circuit = (id, name, src, kind, actuator, zones = []) => ({ id, name, source: src, kind, actuator, zones });
const emitter = (id, name, type, extra = {}) => ({
  id, name, type, entity_id: null, circuit: null, source: null, power_kw: null, area_m2: null, gain: null, tau_up_min: null, tau_down_min: null,
  max_floor_temp: null, felt_bonus: null, power_sensor: null, feed: "auto", ...extra,
});
const sensor = (entity_id, role, extra = {}) => ({ entity_id, role, weight: null, offset: null, bias_gain: null, min_guard: false, ...extra });
const zone = (id, name, extra = {}) => ({
  id, name, area_id: id, parent: null, ideal: 21, band_below: 1.5, band_above: 2, eco: 17, allow_precharge: true, eco_when_expensive: false,
  preheat_before_cheap_end: false, floor_blocks: [], sensors: [], emitters: [], windows: [], doors: [], humidity_sensor: null, loss: null,
  door_loss: null, operative_weight: 0.5, coupling: [], preheat: true, window_detection: "auto", window_delay_s: 30, template: null, ...extra,
});

const TOU = { kind: "tou", price: 0.35, windows: [{ from: "23:00", to: "07:00", price: 0.15 }], entity_id: null, select_prices: {}, unit: "€/kWh" };
const BASE_OPTIONS = {
  frost_temp: 7, boost_minutes: 60, knob_override: "next_block", presence: ["person.alex", "person.sam"], auto_away: true, away_delay_min: 15,
  anticipate_arrival: true, anticipate_km: 5, proximity_entity: null, outdoor_sensor: "sensor.outdoor_temperature", horizon_h: 24, step_min: 30,
  replan_min: 15, window_temp_drop: true, window_drop_c: 1.5, window_drop_min: 5, window_hold_min: 20, door_holdoff_min: 5, tariff: TOU,
  max_power_kw: null, house_power_sensor: null, burn_watchdog_h: 6, valve_exercise: true, exercise_day: "sun", exercise_time: "11:00",
  battery_threshold: 20,
};

const ALL_DAYS = [...WEEK];
const DEFAULT_OPTIONS = {
  template: "electric_boiler_ufh_radiators",
  ...BASE_OPTIONS,
  house_power_sensor: "sensor.house_power",
  sources: [
    source("boiler", "Electric boiler", "electric_boiler", "stages", {
      stage_entities: ["switch.boiler_stage_1", "switch.boiler_stage_2", "switch.boiler_stage_3"], stages: 3, power_kw: 18, efficiency: 0.99,
      flow_max: 60, weather_curve: { slope: 1.2, offset: 20 }, power_sensor: "sensor.boiler_power", pump: "switch.heating_pump", boiler_today: "manual_thermostat",
    }),
    source("bathroom_mat", "Bathroom mat", "direct_electric", "relay", { entity_id: "switch.bathroom_mat", power_kw: 0.75, power_sensor: "sensor.bathroom_mat_power", min_on_min: 3, min_off_min: 3, overrun_min: 0 }),
  ],
  circuits: [
    circuit("floor1_ufh", "Floor 1 underfloor", "boiler", "underfloor", "switch.floor1_ufh_valve", ["living_room", "hall"]),
    circuit("radiators", "Radiators", "boiler", "radiators", "switch.heating_pump", ["living_room", "bedroom", "office"]),
  ],
  zones: [
    zone("living_room", "Living Room", {
      ideal: 21.5, eco: 18.5, template: "home_all_day", window_detection: "ours",
      sensors: [sensor("sensor.living_sofa_temperature", "air_head", { weight: 2 }), sensor("sensor.living_radiator_temperature", "near_radiator"), sensor("sensor.living_floor_temperature", "floor_surface", { offset: 0 })],
      emitters: [
        emitter("living_ufh", "Living Room floor", "underfloor", { circuit: "floor1_ufh", area_m2: 45, feed: "none" }),
        emitter("living_trv_window", "Radiator by the window", "trv", { entity_id: "climate.living_trv_window", circuit: "radiators", power_kw: 1.4 }),
        emitter("living_trv_sofa", "Radiator by the sofa", "trv", { entity_id: "climate.living_trv_sofa", circuit: "radiators", power_kw: 1.2, gain: 1.5, feed: "offset" }),
      ],
      windows: ["binary_sensor.living_room_window"], coupling: [{ zone: "hall", ua: 0.3 }],
    }),
    zone("hall", "Hall", {
      parent: "living_room", ideal: 19.5, eco: 17, band_below: 2, template: "home_all_day", sensors: [sensor("sensor.hall_temperature", "air_head")],
      doors: ["binary_sensor.hall_entrance_door"], door_loss: 0.4, window_detection: "off",
    }),
    zone("bedroom", "Bedroom", {
      ideal: 19, eco: 17, template: "bedroom_night", window_detection: "device", sensors: [sensor("sensor.bedroom_temperature", "air_head")],
      emitters: [emitter("bedroom_trv", "Bedroom radiator", "trv", { entity_id: "climate.bedroom_trv", circuit: "radiators", feed: "external" })],
      coupling: [{ zone: "office", ua: 0.03 }, { zone: "bathroom", ua: 0.03 }],
    }),
    zone("office", "Office", {
      ideal: 21, eco: 17, template: "office", sensors: [sensor("sensor.office_desk_temperature", "air_head")],
      emitters: [emitter("office_trv", "Office radiator", "trv", { entity_id: "climate.office_trv", circuit: "radiators", power_kw: 1.2, feed: "compensate" })],
    }),
    zone("bathroom", "Bathroom", {
      ideal: 21.5, eco: 19, band_below: 2, humidity_sensor: "sensor.bathroom_humidity", window_detection: "ours",
      floor_blocks: [{ days: ALL_DAYS, from: "06:00", to: "07:30", temperature: 26 }],
      sensors: [sensor("sensor.bathroom_temperature", "air_head"), sensor("sensor.bathroom_floor_temperature", "floor_surface", { min_guard: true })],
      emitters: [emitter("bathroom_mat", "Bathroom floor mat", "electric_mat", { entity_id: "switch.bathroom_mat", source: "bathroom_mat", area_m2: 5, power_sensor: "sensor.bathroom_mat_power", feed: "none" })],
    }),
    // Cooling-only zone: synthetic values, outside the thermal model (see acZoneStatus / acSeries).
    zone("studio", "Studio", {
      ideal: 21, eco: 19, band_above: 1.5, template: "home_all_day", window_detection: "off", sensors: [sensor("sensor.studio_temperature", "air_head")],
      emitters: [emitter("studio_ac", "Studio air conditioner", "air_conditioner", { entity_id: "climate.studio_ac", power_kw: 1.1, power_sensor: "sensor.studio_ac_power", feed: "none" })],
    }),
  ],
};

const topo = (id, name, description, questions, options) => ({ id, name, description, questions, options: { template: id, ...options } });
const TOPOLOGY_TEMPLATES = [
  topo("electric_boiler_ufh_radiators", "Electric boiler, underfloor + radiators", "A staged electric boiler feeding an underfloor circuit and a radiator circuit; cheap night power charges the floor slab.",
    ["How many power stages does the boiler have, and which switch drives each?", "Which switch opens the underfloor circuit valve or runs its pump?", "Which rooms have underfloor heating, which have radiators with TRVs?", "Do you have a night (cheap) tariff? From when to when?"],
    { tariff: TOU, sources: [source("boiler", "Electric boiler", "electric_boiler", "stages", { stages: 3, power_kw: 18, weather_curve: { slope: 1.2, offset: 20 } })], circuits: [circuit("floor_ufh", "Underfloor", "boiler", "underfloor", null), circuit("radiators", "Radiators", "boiler", "radiators", null)] }),
  topo("gas_boiler_radiators", "Gas boiler with radiators", "A modulating gas boiler (OpenTherm or EMS-ESP) feeding radiators with smart TRVs.",
    ["How is the boiler controlled: plain relay, OpenTherm or EMS-ESP?", "Is there an entity for the flow temperature setpoint?", "Which rooms have TRVs?", "What does the boiler use today: a manual or a smart room thermostat?"],
    { tariff: { ...TOU, kind: "flat", windows: [], price: 0.11, unit: "€/kWh" }, sources: [source("boiler", "Gas boiler", "gas_boiler", "opentherm", { power_kw: 24, efficiency: 0.92, flow_min: 35, flow_max: 75, weather_curve: { slope: 1.4, offset: 20 } })], circuits: [circuit("radiators", "Radiators", "boiler", "radiators", null)] }),
  topo("heat_pump_ufh", "Heat pump with underfloor", "An air-to-water heat pump on a low-temperature underfloor circuit; long, steady runs beat short bursts.",
    ["Which climate entity controls the heat pump?", "Can the flow temperature be set, and what are its limits?", "Which rooms are on the underfloor circuit?", "Do you know the heat pump's typical COP?"],
    { sources: [source("heat_pump", "Heat pump", "heat_pump", "climate", { power_kw: 8, cop: 3.5, flow_min: 25, flow_max: 40, weather_curve: { slope: 0.5, offset: 22 }, min_on_min: 20, min_off_min: 15 })], circuits: [circuit("ufh", "Underfloor", "heat_pump", "underfloor", null)] }),
  topo("direct_electric", "Direct electric heaters", "Convectors, IR panels or oil radiators, each on its own smart plug or relay.",
    ["Which switch or smart plug drives each heater?", "What is the rated power of each heater?", "Is there a power sensor per heater or for the whole house?"],
    { sources: [source("heaters", "Electric heaters", "direct_electric", "relay", { power_kw: 6, min_on_min: 3, min_off_min: 3, overrun_min: 0 })], circuits: [] }),
  topo("electric_mats", "Electric floor mats", "Thin electric mats under tiles, usually with a floor probe; great for bathrooms and kitchens.",
    ["Which switch drives each mat?", "How large is each mat (m²)? We assume 150 W/m².", "Is there a floor temperature probe, and what is the maximum floor temperature?"],
    { sources: [source("mats", "Floor mats", "direct_electric", "relay", { power_kw: 1.5, min_on_min: 3, min_off_min: 3, overrun_min: 0 })], circuits: [] }),
  topo("mixed", "Mixed: boiler radiators + electric extras", "A boiler on radiators plus electric mats or IR panels that cover single rooms or quick top-ups.",
    ["Which boiler and how is it controlled?", "Which rooms have radiators, which have electric extras?", "Should the electric extras only run on the cheap tariff?"],
    { sources: [source("boiler", "Boiler", "gas_boiler", "relay", { power_kw: 24, efficiency: 0.92 }), source("electric", "Electric extras", "direct_electric", "relay", { power_kw: 2, overrun_min: 0 })], circuits: [circuit("radiators", "Radiators", "boiler", "radiators", null)] }),
];

// Device entities the demo zones use (plus a few unassigned ones for the setup wizard).
const T = (name, v, extra = {}) => [v, { friendly_name: name, unit_of_measurement: "°C", device_class: "temperature", ...extra }];
const TRV = (name, temp, battery) => ["heat", { friendly_name: name, current_temperature: 20, temperature: temp, hvac_modes: ["heat", "off"], hvac_action: "idle", min_temp: 5, max_temp: 30, target_temp_step: 0.5, battery }];
const SW = (name, v = "off") => [v, { friendly_name: name }];
const PW = (name, v) => [v, { friendly_name: name, unit_of_measurement: "W", device_class: "power", state_class: "measurement" }];
const DEVICES = [
  ["climate.living_trv_window", ...TRV("Radiator by the window", 21.5, 64), "living_room"],
  ["climate.living_trv_sofa", ...TRV("Radiator by the sofa", 21.5, 12), "living_room"],
  ["climate.bedroom_trv", ...TRV("Bedroom radiator", 19, 81), "bedroom"],
  ["climate.office_trv", ...TRV("Office radiator", 21, 55), "office"],
  ["sensor.living_radiator_temperature", ...T("Radiator sensor", "21.8"), "living_room"],
  ["sensor.living_sofa_temperature", ...T("Sofa sensor", "20.6"), "living_room"],
  ["sensor.living_floor_temperature", ...T("Living floor probe", "25.1"), "living_room"],
  ["binary_sensor.living_room_window", "on", { friendly_name: "Living room window", device_class: "window" }, "living_room"],
  ["switch.living_trv_window_child_lock", ...SW("Radiator by the window child lock"), "living_room"],
  ["switch.living_trv_window_window_detection", ...SW("Radiator by the window open-window detection", "on"), "living_room"],
  ["number.living_trv_window_external_temp", "20.6", { friendly_name: "Radiator by the window external temperature", unit_of_measurement: "°C" }, "living_room"],
  ["button.living_trv_window_calibrate", "unknown", { friendly_name: "Radiator by the window calibrate" }, "living_room"],
  ["button.living_trv_sofa_calibrate", "unknown", { friendly_name: "Radiator by the sofa calibrate" }, "living_room"],
  ["sensor.hall_temperature", ...T("Hall temperature", "19.6"), "hall"],
  ["binary_sensor.hall_entrance_door", "off", { friendly_name: "Entrance door", device_class: "door" }, "hall"],
  ["switch.bedroom_trv_child_lock", ...SW("Bedroom radiator child lock", "on"), "bedroom"],
  ["switch.bedroom_trv_window_detection", ...SW("Bedroom radiator open-window detection", "on"), "bedroom"],
  ["number.bedroom_trv_external_temp", "18.2", { friendly_name: "Bedroom radiator external temperature", unit_of_measurement: "°C" }, "bedroom"],
  ["button.bedroom_trv_calibrate", "unknown", { friendly_name: "Bedroom radiator calibrate" }, "bedroom"],
  ["sensor.office_desk_temperature", ...T("Desk temperature", "20.3"), "office"],
  ["button.office_trv_calibrate", "unknown", { friendly_name: "Office radiator calibrate" }, "office"],
  ["switch.office_space_heater", ...SW("Office space heater"), "office"],
  ["switch.bathroom_mat", ...SW("Bathroom floor mat", "on"), "bathroom"],
  ["sensor.bathroom_mat_power", ...PW("Bathroom mat power", "750"), "bathroom"],
  ["sensor.bathroom_temperature", ...T("Bathroom temperature", "21.4"), "bathroom"],
  ["sensor.bathroom_floor_temperature", ...T("Bathroom floor probe", "24.6"), "bathroom"],
  ["sensor.bathroom_humidity", "58", { friendly_name: "Bathroom humidity", unit_of_measurement: "%", device_class: "humidity" }, "bathroom"],
  ["binary_sensor.bathroom_window", "off", { friendly_name: "Bathroom window", device_class: "window" }, "bathroom"],
  ["climate.studio_ac", "cool", { friendly_name: "Studio air conditioner", current_temperature: 23, temperature: 21, hvac_modes: ["cool", "heat", "fan_only", "off"], hvac_action: "cooling", min_temp: 16, max_temp: 30, target_temp_step: 0.5 }, "studio"],
  ["sensor.studio_temperature", ...T("Studio temperature", "22.9"), "studio"],
  ["sensor.studio_ac_power", ...PW("Studio AC power", "850"), "studio"],
  ["switch.boiler_stage_1", ...SW("Boiler stage 1"), null],
  ["switch.boiler_stage_2", ...SW("Boiler stage 2"), null],
  ["switch.boiler_stage_3", ...SW("Boiler stage 3"), null],
  ["switch.floor1_ufh_valve", ...SW("Floor 1 underfloor valve"), null],
  ["switch.heating_pump", ...SW("Heating circulation pump", "on"), null],
  ["sensor.boiler_power", ...PW("Boiler power", "0"), null],
  ["sensor.house_power", ...PW("House power", "1200"), null],
  ["person.sam", "not_home", { friendly_name: "Sam" }, null],
  ["device_tracker.alex_phone", "home", { friendly_name: "Alex's phone", source_type: "gps" }, null],
  ["climate.kitchen_radiator", ...TRV("Kitchen radiator", 20, 90), "kitchen"],
  ["sensor.kitchen_temperature", ...T("Kitchen temperature", "20.4"), "kitchen"],
  ["binary_sensor.kitchen_window", "off", { friendly_name: "Kitchen window", device_class: "window" }, "kitchen"],
];

// "True" plant of the demo house (the learned model in the status approximates these): air capacity kWh/K,
// heat loss kW/K, internal gains kW. Floor node (slab / mat) capacity and floor→air conductance scale with area.
const PLANT = {
  living_room: { ca: 1.2, ua: 0.085, gains: 0.25 },
  hall: { ca: 0.5, ua: 0.035, gains: 0.05 },
  bedroom: { ca: 0.6, ua: 0.045, gains: 0.08 },
  office: { ca: 0.5, ua: 0.045, gains: 0.15 },
  bathroom: { ca: 0.3, ua: 0.015, gains: 0.05 },
};
const plantOf = (id) => PLANT[id] ?? { ca: 0.6, ua: 0.06, gains: 0.05 };

// ---------- runtime ----------

const rt = new Map(); // zone id -> runtime
const automationEnabled = new Map(); // automation id -> boolean
let systemMode = "home";
let vacation = null; // { start, end }
let learning = { active: true, reset: false };
let version = 0; // bumped by services: invalidates the plan cache
let planCache = { key: null, plan: null, run: null };
let today = { day: null, cost: 0, kwh: 0 };

const PRESETS = {
  living_room: { windowSince: -6, conf: 0.82, samples: 1240 },
  hall: { doorAgo: 3, conf: 0.55, samples: 430 },
  bedroom: { boost: 38, conf: 0.71, samples: 880, childLock: true },
  office: { conf: 0.38, samples: 190 },
  bathroom: { conf: 0.64, samples: 610 },
};

function runtime(id) {
  if (rt.has(id)) return rt.get(id);
  const p = PRESETS[id] ?? { conf: 0, samples: 0 };
  const now = Date.now();
  const r = {
    air: 19.5, floor: 22, mode: "auto", boostUntil: p.boost ? now + p.boost * MIN : null, override: null, schedule: null,
    windowOpen: p.windowSince != null, windowSince: p.windowSince != null ? now + p.windowSince * MIN : null,
    doorLastOpen: p.doorAgo != null ? now - p.doorAgo * MIN : null, feltBias: 0, childLock: !!p.childLock,
    conf: p.conf, samples: p.samples, heatingToday: 0, levels: {}, todayKwh: 0, todayCost: 0, emKwh: {}, hist: [],
  };
  rt.set(id, r);
  return r;
}

function entry() {
  return ctx.integrations.find((i) => i.domain === "heating")?.entries[0] ?? null;
}
function options() {
  const o = entry()?.options;
  if (!o) return null;
  // `zones` = zones in the thermal model; `ac` = cooling-only zones (synthetic); electric screed is modelled as a slab.
  const all = (o.zones ?? []).map((z) => ({ ...z, emitters: (z.emitters ?? []).map((e) => (e.type === "electric_screed" ? { ...e, type: "underfloor", kind: "electric_screed" } : e)) }));
  return { ...BASE_OPTIONS, ...o, tariff: { ...TOU, ...(o.tariff ?? {}) }, sources: o.sources ?? [], circuits: o.circuits ?? [], zones: all.filter((z) => !acOnly(z)), ac: all.filter(acOnly) };
}

const minutesOf = (hhmm) => (hhmm === "24:00" ? 1440 : Number(String(hhmm).slice(0, 2)) * 60 + Number(String(hhmm).slice(3, 5)));
const hm = (t) => new Date(t).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" });
const iso = (t) => new Date(t).toISOString();
const entityName = (id) => ctx.states.get(id)?.attributes.friendly_name ?? id;
const num = (id) => {
  const v = Number(ctx.states.get(id)?.state);
  return id && Number.isFinite(v) ? v : null;
};
const zoneIdOf = (eid) => (typeof eid === "string" && eid.startsWith("climate.heating_") ? eid.slice("climate.heating_".length) : null);

// ---------- schedule, tariff, weather ----------

function zoneSchedule(o, z) {
  const r = runtime(z.id);
  if (r.schedule) return r.schedule;
  if (z.parent && !z.template) {
    const p = o.zones.find((x) => x.id === z.parent);
    if (p) return zoneSchedule(o, p);
  }
  if (z.id === "bathroom" && !z.template) return (r.schedule = week([B("06:00", "08:00", z.ideal ?? 22), B("19:00", "22:30", z.ideal ?? 22)], [B("07:30", "10:00", z.ideal ?? 22), B("19:00", "22:30", z.ideal ?? 22)]));
  const tpl = TEMPLATES.find((t) => t.id === (z.template ?? "workday")) ?? TEMPLATES[0];
  const ideal = z.ideal ?? 21;
  r.schedule = Object.fromEntries(Object.entries(tpl.schedule).map(([d, bl]) => [d, bl.map((b) => ({ ...b, temperature: b.temperature >= 21 ? ideal : b.temperature }))]));
  return r.schedule;
}

function blockAt(blocks, t) {
  const d = new Date(t);
  const m = d.getHours() * 60 + d.getMinutes();
  return (blocks[DAYS[d.getDay()]] ?? []).find((b) => minutesOf(b.from) <= m && m < minutesOf(b.to)) ?? null;
}
const scheduled = (o, z, t) => blockAt(zoneSchedule(o, z), t)?.temperature ?? null;

function floorBlockAt(z, t) {
  const d = new Date(t);
  const m = d.getHours() * 60 + d.getMinutes();
  return (z.floor_blocks ?? []).find((b) => (b.days ?? ALL_DAYS).includes(DAYS[d.getDay()]) && minutesOf(b.from) <= m && m < minutesOf(b.to)) ?? null;
}

function nextChange(o, z, from) {
  const cur = scheduled(o, z, from);
  const start = Math.ceil(from / (15 * MIN)) * 15 * MIN;
  for (let t = start; t < from + 7 * 24 * HOUR; t += 15 * MIN) {
    const v = scheduled(o, z, t);
    if (v !== cur) return { at: iso(t), temperature: v ?? z.eco ?? 17 };
  }
  return null;
}

function priceAt(o, t) {
  const tf = o.tariff;
  if (tf.kind === "tou") {
    const d = new Date(t);
    const m = d.getHours() * 60 + d.getMinutes();
    for (const w of tf.windows ?? []) {
      const a = minutesOf(w.from);
      const b = minutesOf(w.to);
      if (a <= b ? m >= a && m < b : m >= a || m < b) return w.price;
    }
    return tf.price;
  }
  if (tf.kind === "sensor") return num(tf.entity_id) ?? tf.price;
  if (tf.kind === "select") return tf.select_prices?.[ctx.states.get(tf.entity_id)?.state] ?? tf.price;
  return tf.price;
}

// Outdoor: the sensor value now, a daily swing (coldest ~05:00, warmest ~15:00) and a slow day-to-day wander.
function outdoorAt(o, t) {
  const now = Date.now();
  const cur = num(o.outdoor_sensor) ?? 5;
  const wave = (x) => 3 * Math.sin(((new Date(x).getHours() + new Date(x).getMinutes() / 60 - 9) / 24) * 2 * Math.PI) + 1.5 * Math.sin((x - now) / (24 * HOUR) / 1.7);
  return cur - wave(now) + wave(t);
}

// ---------- comfort band ----------

function effectiveMode() {
  if (systemMode === "vacation" && vacation && Date.now() > Date.parse(vacation.end)) ((systemMode = "home"), (vacation = null));
  return systemMode;
}

/** Comfort band and reason for zone z at time t; `live` applies runtime events (window, boost, override). */
function bandAt(o, z, t, live = true) {
  const r = runtime(z.id);
  const sys = live ? effectiveMode() : "home";
  const eco = z.eco ?? 17;
  const ideal0 = z.ideal ?? 21;
  const below = z.band_below ?? 1.5;
  const above = z.band_above ?? 2;
  const mk = (ideal, reason, max = ideal + above, eco = false) => ({ min: r1(ideal - below), ideal: r1(ideal), max: r1(max), reason, eco });
  const zmode = live ? r.mode : "auto";
  if (sys === "off" || zmode === "off") return { min: o.frost_temp, ideal: o.frost_temp, max: o.frost_temp + above, reason: "off" };
  if (live && r.windowOpen && t < Math.max(Date.now() + 1, (r.windowSince ?? 0) + (o.window_hold_min ?? 20) * MIN))
    return { min: o.frost_temp, ideal: o.frost_temp, max: ideal0 + above, reason: "window" };
  const inVacation = sys === "vacation" && vacation && t >= Date.parse(vacation.start) && t < Date.parse(vacation.end);
  if (live && r.boostUntil && t < r.boostUntil) return mk(scheduled(o, z, t) ?? ideal0, "boost");
  if (inVacation) return mk(eco, "vacation");
  if (sys === "away" || zmode === "away") return mk(eco, "away");
  if (zmode === "home") return mk(ideal0, "override");
  if (live && r.override && t < r.override.until) return mk(r.override.temperature, "override");
  const s = scheduled(o, z, t);
  if (s != null) return mk(s, "schedule");
  return mk(eco, "schedule", Math.max(eco, z.allow_precharge === false ? eco : ideal0) + above, true);
}

// ---------- model ----------

function emitterPower(e) {
  if (typeof e.power_kw === "number") return e.power_kw;
  if (e.type === "underfloor") return (e.area_m2 ?? 20) * 0.15;
  if (e.type === "electric_mat") return (e.area_m2 ?? 5) * 0.15;
  return typeInfo(e.type).power_kw ?? 1.5;
}
const hasFloor = (z) => (z.emitters ?? []).some((e) => FLOOR_TYPES.has(e.type));
function floorNode(z) {
  const fe = (z.emitters ?? []).find((e) => FLOOR_TYPES.has(e.type));
  if (!fe) return null;
  const a = fe.area_m2 ?? (fe.type === "underfloor" ? 20 : 5);
  return fe.type === "underfloor" ? { c: 0.08 * a, h: 0.006 * a } : { c: 0.03 * a, h: 0.025 * a };
}

function operative(z, s, lv = {}) {
  const w = z.operative_weight ?? 0.5;
  const rad = s.floor != null ? s.air + 0.45 * (s.floor - s.air) : s.air - 0.5 + 0.6 * Math.max(0, ...(z.emitters ?? []).map((e) => lv[e.id] ?? 0));
  return s.air * (1 - w) + rad * w;
}

function couplings(o) {
  const seen = new Map();
  for (const z of o.zones) for (const c of z.coupling ?? []) {
    const k = [z.id, c.zone].sort().join("|");
    if (c.zone !== z.id && o.zones.some((x) => x.id === c.zone)) seen.set(k, { a: z.id, b: c.zone, ua: c.ua ?? 0.05 });
  }
  return [...seen.values()];
}

/** Advances the house state by dtH hours with emitter levels lv. */
function advance(o, state, lv, tout, dtH, live) {
  const cps = couplings(o);
  const n = Math.max(1, Math.ceil(dtH / (1 / 6)));
  const dt = dtH / n;
  for (let k = 0; k < n; k++) {
    const q = {};
    for (const z of o.zones) {
      const s = state[z.id];
      const p = plantOf(z.id);
      const r = runtime(z.id);
      let ua = typeof z.loss === "number" ? z.loss : p.ua;
      if (live && r.windowOpen) ua += 0.35;
      let qa = p.gains - ua * (s.air - tout);
      let qf = 0;
      const fn = floorNode(z);
      for (const e of z.emitters ?? []) {
        const out = (lv[e.id] ?? 0) * emitterPower(e);
        if (FLOOR_TYPES.has(e.type) && fn) qf += out;
        else qa += out;
      }
      if (fn && s.floor != null) {
        const x = fn.h * (s.floor - s.air);
        qa += x;
        qf -= x + 0.01 * (s.floor - tout);
      }
      q[z.id] = { qa, qf, fn };
    }
    for (const c of cps) {
      const x = c.ua * (state[c.a].air - state[c.b].air);
      q[c.a].qa -= x;
      q[c.b].qa += x;
    }
    for (const z of o.zones) {
      const s = state[z.id];
      s.air += (q[z.id].qa / plantOf(z.id).ca) * dt;
      if (q[z.id].fn && s.floor != null) s.floor += (q[z.id].qf / q[z.id].fn.c) * dt;
    }
  }
}

/** Emitter levels (0..1) for one step: the smart planner, or a plain thermostat for the baseline. */
function control(o, state, bands, t, stepMin, smart, cheap, cheapLeftH, live) {
  const lv = {};
  for (const z of o.zones) {
    const s = state[z.id];
    const b = bands[z.id];
    const op = operative(z, s);
    const slab = (z.emitters ?? []).some((e) => e.type === "underfloor");
    for (const e of z.emitters ?? []) {
      let l = 0;
      const tp = typeInfo(e.type);
      if (b.reason === "off" || b.reason === "window") l = op < o.frost_temp + 0.5 ? 1 : 0;
      else if (b.reason === "boost") l = 1;
      else if (e.type === "underfloor") {
        const cap = Math.min(e.max_floor_temp ?? tp.max_floor_temp ?? 29, 21 + 0.55 * (16 - outdoorAt(o, t)));
        // Just in time: start charging so the slab reaches the cap when the cheap window ends; keep going until it does.
        const fn = floorNode(z);
        const needH = ((cap - s.floor) * fn.c) / (emitterPower(e) * 0.85);
        if (smart) {
          s.charging = cheap && z.allow_precharge !== false && s.floor < cap && (s.charging || needH >= cheapLeftH - 2);
          l = s.charging ? 1 : op < b.min + 0.3 ? 0.6 : 0;
        }
        else l = op < b.ideal - 0.3 ? 1 : 0;
      } else if (e.type === "electric_mat") {
        const lead = smart ? (e.tau_up_min ?? tp.tau_up_min) + 120 : 0;
        const fb = floorBlockAt(z, t) ?? floorBlockAt(z, t + lead * MIN);
        const fmax = e.max_floor_temp ?? tp.max_floor_temp ?? 28;
        let aim = smart ? (b.eco || (z.eco_when_expensive && !cheap) ? b.min + 0.3 : b.ideal - 0.5) : b.ideal - 0.2;
        if (smart && z.preheat !== false) {
          const ahead = bandAt(o, z, t + lead * MIN, live);
          if (!ahead.eco) aim = Math.max(aim, ahead.ideal - 0.5);
        }
        l = s.floor < fmax && ((fb && s.floor < fb.temperature - 0.2) || op < aim) ? 1 : 0;
      } else {
        let aim = slab || b.eco ? b.min + 0.4 : b.ideal - 0.2;
        if (smart && z.eco_when_expensive && !cheap) aim = b.min + 0.2;
        if (smart && z.preheat !== false) {
          const lead = (e.tau_up_min ?? tp.tau_up_min) + 90;
          const ahead = live ? bandAt(o, z, t + lead * MIN, true) : bandAt(o, z, t + lead * MIN, false);
          aim = Math.max(aim, slab || ahead.eco ? ahead.min + 0.4 : ahead.ideal - 0.2);
        }
        l = smart ? (op < aim ? clamp(0.3 + (aim - op) * 0.7, 0, 1) : 0) : op < aim ? 1 : 0;
      }
      lv[e.id] = r2(l);
    }
  }
  return lv;
}

/** Runs the house for n steps; returns per-step series, totals and the final state. */
function runHouse(o, { t0, n, stepMin, smart = true, live = true, init }) {
  const state = clone(init);
  const res = { times: [], price: [], outdoor: [], zones: {}, emitters: {}, sources: {}, circuits: {}, cost: 0, energy: 0, violation: 0, stepCost: [], cheap: [], bands: [] };
  for (const z of o.zones) {
    res.zones[z.id] = { operative: [], air: [], floor: [], min: [], ideal: [], max: [], reason: [] };
    for (const e of z.emitters ?? []) res.emitters[e.id] = [];
  }
  for (const s of o.sources) res.sources[s.id] = [];
  for (const c of o.circuits) res.circuits[c.id] = [];
  const prices = Array.from({ length: n + 48 }, (_, i) => priceAt(o, t0 + i * stepMin * MIN));
  const cheapArr = prices.map((p, i) => {
    const ahead = prices.slice(i, i + Math.round(1440 / stepMin));
    return o.tariff.kind !== "flat" && p <= Math.min(...ahead) + 1e-6 && p < Math.max(...ahead) - 1e-6;
  });
  for (let i = 0; i < n; i++) {
    const t = t0 + i * stepMin * MIN;
    const tout = outdoorAt(o, t);
    const cheap = cheapArr[i];
    let left = 0;
    while (cheapArr[i + left]) left++;
    const bands = Object.fromEntries(o.zones.map((z) => [z.id, bandAt(o, z, t, live)]));
    const lv = control(o, state, bands, t, stepMin, smart, cheap, (left * stepMin) / 60, live);
    res.times.push(iso(t));
    res.price.push(prices[i]);
    res.outdoor.push(r1(tout));
    res.cheap.push(cheap);
    for (const z of o.zones) {
      const s = state[z.id];
      const zr = res.zones[z.id];
      const op = operative(z, s, lv);
      zr.operative.push(r2(op));
      zr.air.push(r2(s.air));
      zr.floor.push(s.floor == null ? null : r2(s.floor));
      zr.min.push(bands[z.id].min);
      zr.ideal.push(bands[z.id].ideal);
      zr.max.push(bands[z.id].max);
      zr.reason.push(bands[z.id].reason);
      if (op < bands[z.id].min - 0.1 && bands[z.id].reason !== "window") res.violation += stepMin;
      for (const e of z.emitters ?? []) res.emitters[e.id].push(lv[e.id]);
    }
    // Source loads: emitters on a circuit draw from its source, others from their own source.
    let stepKwh = 0;
    let stepCost = 0;
    for (const src of o.sources) {
      let p = 0;
      for (const z of o.zones) for (const e of z.emitters ?? []) {
        const sid = e.source ?? o.circuits.find((c) => c.id === e.circuit)?.source;
        if (sid === src.id) p += (lv[e.id] ?? 0) * emitterPower(e);
      }
      if (p > src.power_kw) {
        const k = src.power_kw / p;
        for (const z of o.zones) for (const e of z.emitters ?? []) if ((e.source ?? o.circuits.find((c) => c.id === e.circuit)?.source) === src.id) lv[e.id] = r2(lv[e.id] * k);
        p = src.power_kw;
      }
      const input = src.kind === "heat_pump" ? p / (src.cop ?? 3) : p / (src.efficiency || 1);
      res.sources[src.id].push(r2(input));
      stepKwh += (input * stepMin) / 60;
      stepCost += ((input * stepMin) / 60) * prices[i];
    }
    for (const c of o.circuits) res.circuits[c.id].push(o.zones.some((z) => (z.emitters ?? []).some((e) => e.circuit === c.id && lv[e.id] > 0)));
    res.energy += stepKwh;
    res.cost += stepCost;
    res.stepCost.push(stepCost);
    advance(o, state, lv, tout, stepMin / 60, live && i === 0);
  }
  res.final = state;
  return res;
}

const currentState = (o) => Object.fromEntries(o.zones.map((z) => {
  const r = runtime(z.id);
  return [z.id, { air: r.air, floor: hasFloor(z) ? r.floor : null, charging: !!r.charging }];
}));
const stepStart = (stepMin, t = Date.now()) => Math.floor(t / (stepMin * MIN)) * stepMin * MIN;

/** Warm-up: run the smart controller for 36 h up to now so the current state matches the plan dynamics. */
function warmup(o) {
  const step = 30;
  const t0 = stepStart(step) - 36 * HOUR;
  const init = Object.fromEntries(o.zones.map((z) => [z.id, { air: (z.eco ?? 17) + 1.5, floor: hasFloor(z) ? 22 : null }]));
  const run = runHouse(o, { t0, n: 72, stepMin: step, smart: true, live: false, init });
  const midnight = new Date().setHours(0, 0, 0, 0);
  const isToday = (i) => Date.parse(run.times[i]) >= midnight;
  today = { day: new Date().toDateString(), cost: run.stepCost.reduce((a, c, i) => (isToday(i) ? a + c : a), 0), kwh: run.times.reduce((a, t, i) => (isToday(i) ? a + Object.values(run.sources).reduce((x, src) => x + src[i] * (step / 60), 0) : a), 0) };
  for (const z of o.zones) {
    const r = runtime(z.id);
    r.emKwh = {};
    for (const e of z.emitters ?? []) r.emKwh[e.id] = run.emitters[e.id].reduce((a, l, i) => (isToday(i) ? a + l * emitterPower(e) * (step / 60) : a), 0);
    r.todayKwh = Object.values(r.emKwh).reduce((a, b) => a + b, 0);
    r.todayCost = (z.emitters ?? []).reduce((a, e) => a + run.emitters[e.id].reduce((x, l, i) => (isToday(i) ? x + l * emitterPower(e) * (step / 60) * run.price[i] : x), 0), 0);
    r.hist = run.times.map((t, i) => ({ t, temp: run.zones[z.id].operative[i], heating: Math.max(0, ...(z.emitters ?? []).map((e) => run.emitters[e.id][i])) })).filter((h) => Date.parse(h.t) > Date.now() - 24 * HOUR);
    r.air = run.final[z.id].air;
    r.floor = run.final[z.id].floor ?? r.floor;
    r.charging = !!run.final[z.id].charging;
    r.heatingToday = run.times.filter((t, i) => Date.parse(t) >= midnight && (z.emitters ?? []).some((e) => run.emitters[e.id][i] > 0)).length * (step / 60);
  }
}

// ---------- plan ----------

function decisions(o, run, stepMin) {
  const out = [];
  const end = (i) => iso(Date.parse(run.times[i]) + stepMin * MIN);
  const runs = (arr, pred, gap = 0) => {
    const rs = [];
    let a = -1;
    arr.forEach((v, i) => {
      if (pred(v, i) && a < 0) a = i;
      if ((!pred(v, i) || i === arr.length - 1) && a >= 0) (rs.push([a, pred(v, i) ? i : i - 1]), (a = -1));
    });
    return rs.reduce((m, r) => (m.length && r[0] - m[m.length - 1][1] <= gap + 1 ? ((m[m.length - 1][1] = r[1]), m) : [...m, r]), []);
  };
  for (const z of o.zones) {
    const zr = run.zones[z.id];
    for (const e of z.emitters ?? []) {
      const lv = run.emitters[e.id];
      if (e.type === "underfloor") {
        const c = o.circuits.find((x) => x.id === e.circuit);
        const src = o.sources.find((x) => x.id === (e.source ?? c?.source));
        for (const [a, b] of runs(lv, (v, i) => v >= 1 && run.cheap[i], 2)) {
          const f = Math.max(...zr.floor.slice(a, b + 2).filter((x) => x != null));
          const peak = src ? Math.max(...run.sources[src.id].slice(a, b + 1)) : 0;
          const stages = src?.stages > 1 ? ` (${Math.ceil(peak / (src.power_kw / src.stages) - 0.05)} of ${src.stages} stages)` : "";
          let k = b + 1;
          while (k < zr.operative.length && zr.operative[k] >= zr.min[k] - 0.1) k++;
          let until = k;
          if (k >= zr.operative.length) for (let j = k - 1; j > b; j--) if (zr.ideal[j] >= (z.ideal ?? 21) - 0.01) { until = j + 1; break; }
          const minC = Math.max(...zr.min.slice(b + 1, Math.max(b + 2, until)));
          out.push({ from: run.times[a], to: end(b), subject: src?.name ?? e.name,
            text: `${src?.name ?? e.name} on ${hm(run.times[a])}–${hm(end(b))}${stages}: cheap tariff (${run.price[a]} ${o.tariff.unit}), charging ${c?.name ?? e.name} to ${r1(f)}° so ${z.name} stays above ${r1(minC)}° until ${until < zr.operative.length ? hm(run.times[until]) : hm(end(zr.operative.length - 1))}` });
        }
        for (const [a, b] of runs(lv, (v, i) => v > 0 && v < 1 && !run.cheap[i]))
          out.push({ from: run.times[a], to: end(b), subject: z.name, text: `${e.name} at ${Math.round(lv[a] * 100)}% ${hm(run.times[a])}–${hm(end(b))}: the slab alone would let ${z.name} drop below ${zr.min[a]}°` });
        continue;
      }
      const back = (u) => {
        let a = u;
        if (a > 1 && lv[a - 1] < 0.5 && lv[a - 2] >= 0.5) a--;
        while (a > 0 && lv[a - 1] >= 0.5) a--;
        return a;
      };
      const boost = runs(zr.reason, (v) => v === "boost")[0];
      if (boost && lv[boost[0]] > 0) out.push({ from: run.times[boost[0]], to: end(boost[1]), subject: z.name, text: `${e.name} at full power ${hm(run.times[boost[0]])}–${hm(end(boost[1]))}: boost` });
      for (let u = 1; u < lv.length; u++) {
        const fbu = e.type === "electric_mat" ? floorBlockAt(z, Date.parse(run.times[u])) : null;
        const fbStart = fbu && fbu !== floorBlockAt(z, Date.parse(run.times[u - 1]));
        if (!(zr.ideal[u] > zr.ideal[u - 1] + 0.05) && !fbStart) continue;
        const a = back(u);
        if (a === u) continue;
        let b = u;
        while (b + 1 < lv.length && lv[b + 1] >= 0.5) b++;
        const text = fbStart
          ? `${e.name} on ${hm(run.times[a])}–${hm(end(b))}: floor to ${fbu.temperature}° for ${fbu.from}–${fbu.to}${run.cheap[a] ? " (cheap tariff)" : ""}`
          : `${e.name} opens at ${hm(run.times[a])} so ${z.name} reaches ${zr.ideal[u]}° by ${hm(run.times[u])}`;
        out.push({ from: run.times[a], to: end(b), subject: z.name, text });
      }
    }
    if (zr.reason[0] === "window") out.push({ from: run.times[0], to: end(zr.reason.lastIndexOf("window")), subject: z.name, text: `${z.name} paused: window open; holding ${o.frost_temp}° until it closes` });
  }
  if (run.cost > 0) {
    const exp = run.price.map((p, i) => !run.cheap[i]);
    const share = run.stepCost.reduce((a, c, i) => a + (exp[i] ? c : 0), 0) / run.cost;
    out.push({ from: run.times[0], to: end(run.times.length - 1), subject: "Tariff", text: `${Math.round((1 - share) * 100)}% of the heating cost falls in cheap hours; expensive hours only get top-ups` });
  }
  return out.sort((a, b) => Date.parse(a.from) - Date.parse(b.from)).slice(0, 14);
}

/** Synthetic series for a cooling-only zone: starts a little above the band and the AC pulls it back under the top. */
function acSeries(o, z, times) {
  const out = { operative: [], air: [], floor: [], min: [], ideal: [], max: [], level: [] };
  const drift = 0.1 * Math.sin(Date.now() / (2 * HOUR));
  const off = (b) => b.reason === "off" || b.reason === "away" || b.reason === "vacation";
  times.forEach((t, i) => {
    const b = bandAt(o, z, Date.parse(t));
    const k = Math.exp(-i / 4);
    const op = off(b) ? b.max + 0.9 : b.max - 0.3 + 0.7 * k + drift;
    out.operative.push(r2(op));
    out.air.push(r2(op + 0.15));
    out.floor.push(null);
    out.min.push(b.min);
    out.ideal.push(b.ideal);
    out.max.push(b.max);
    out.level.push(off(b) ? 0 : r2(clamp(0.35 + 0.5 * k, 0, 1)));
  });
  return out;
}

function computePlan(o, force = false) {
  const step = o.step_min ?? 30;
  const t0 = stepStart(step);
  const key = `${t0}|${Math.floor(Date.now() / ((o.replan_min ?? 15) * MIN))}|${version}|${JSON.stringify(o)}`;
  if (!force && planCache.key === key) return planCache;
  const n = Math.round(((o.horizon_h ?? 24) * 60) / step);
  const init = currentState(o);
  const run = runHouse(o, { t0, n, stepMin: step, smart: true, live: true, init });
  const base = runHouse(o, { t0, n, stepMin: step, smart: false, live: true, init });
  const ac = o.ac.map((z) => ({ z, a: acSeries(o, z, run.times) }));
  const plan = {
    computed_at: new Date().toISOString(),
    step_min: step,
    horizon_h: o.horizon_h ?? 24,
    times: run.times,
    price: run.price,
    outdoor: run.outdoor,
    sources: o.sources.map((s) => ({ id: s.id, power_kw: run.sources[s.id] })),
    circuits: o.circuits.map((c) => ({ id: c.id, on: run.circuits[c.id] })),
    emitters: [
      ...o.zones.flatMap((z) => (z.emitters ?? []).map((e) => ({ id: e.id, zone: z.id, level: run.emitters[e.id] }))),
      ...ac.flatMap(({ z, a }) => z.emitters.map((e) => ({ id: e.id, zone: z.id, level: a.level }))),
    ],
    zones: [
      ...o.zones.map((z) => {
        const zr = run.zones[z.id];
        return { id: z.id, operative: zr.operative, air: zr.air, floor: zr.floor, min: zr.min, ideal: zr.ideal, max: zr.max };
      }),
      ...ac.map(({ z, a }) => ({ id: z.id, operative: a.operative, air: a.air, floor: a.floor, min: a.min, ideal: a.ideal, max: a.max })),
    ],
    heat_kw: run.times.map((_, i) => r2(o.zones.reduce((acc, z) => acc + (z.emitters ?? []).reduce((x, e) => x + (run.emitters[e.id][i] ?? 0) * emitterPower(e), 0), 0))),
    cost: r2(run.cost),
    baseline_cost: r2(base.cost),
    energy_kwh: r1(run.energy),
    baseline_energy_kwh: r1(base.energy),
    violation_min: run.violation,
    decisions: decisions(o, run, step),
  };
  planCache = { key, plan, run };
  return planCache;
}

function simulate(o, days) {
  const step = 60;
  const t0 = new Date().setHours(0, 0, 0, 0);
  const n = days * 24;
  const init = currentState(o);
  const run = runHouse(o, { t0, n, stepMin: step, smart: true, live: false, init });
  const base = runHouse(o, { t0, n, stepMin: step, smart: false, live: false, init });
  const param_error = [];
  for (const z of o.zones) {
    const r = runtime(z.id);
    const p = plantOf(z.id);
    if (r.conf > 0) {
      const learnedLoss = r2(p.ua * (1 + ((z.id.length % 5) - 2) * 0.04));
      param_error.push({ subject: z.name, param: "loss", true_value: p.ua, learned: learnedLoss, error_pct: r1(((learnedLoss - p.ua) / p.ua) * 100) });
    }
    (z.emitters ?? []).forEach((e, i) => {
      const L = learnedFor(z, e, i);
      if (!L.confidence) return;
      const tp = typeInfo(e.type);
      for (const k of ["gain", "tau_up_min"]) {
        const truth = r2(tp[k] * (k === "gain" ? 1.04 : 0.97));
        param_error.push({ subject: e.name, param: k, true_value: truth, learned: L[k], error_pct: r1(((L[k] - truth) / truth) * 100) });
      }
    });
  }
  return {
    days, step_min: step, times: run.times, outdoor: run.outdoor, price: run.price,
    zones: o.zones.map((z) => ({ id: z.id, name: z.name, operative: run.zones[z.id].operative, min: run.zones[z.id].min, max: run.zones[z.id].max })),
    sources: o.sources.map((s) => ({ id: s.id, power_kw: run.sources[s.id] })),
    cost: r2(run.cost), baseline_cost: r2(base.cost), energy_kwh: r1(run.energy), baseline_energy_kwh: r1(base.energy),
    violation_min: run.violation, baseline_violation_min: base.violation, param_error,
  };
}

// ---------- status ----------

function learnedFor(z, e, i) {
  const r = runtime(z.id);
  const tp = typeInfo(e.type);
  if (r.conf <= 0) return { gain: null, tau_up_min: null, tau_down_min: null, confidence: 0, samples: 0 };
  const k = 1 + ((i + z.id.length) % 3) * 0.05 - 0.04;
  return { gain: r2(tp.gain * k), tau_up_min: Math.round(tp.tau_up_min * (2 - k)), tau_down_min: Math.round(tp.tau_down_min * k), confidence: r2(r.conf * (i ? 0.85 : 1)), samples: Math.round(r.samples * (i ? 0.7 : 1)) };
}

function emitterParams(e, learned) {
  const tp = typeInfo(e.type);
  const params = {};
  const param_source = {};
  for (const k of PARAMS) {
    if (typeof e[k] === "number") ((params[k] = e[k]), (param_source[k] = "manual"));
    else if (learned[k] != null && learned.confidence >= 0.3) ((params[k] = learned[k]), (param_source[k] = "learned"));
    else ((params[k] = k === "power_kw" ? r2(emitterPower(e)) : tp[k]), (param_source[k] = "default"));
  }
  return { params, param_source };
}

function sensorDefaults(role) {
  return { weight: { air_head: 1, air_low: 0.5, near_radiator: 0.3, floor_surface: 0.3, ceiling: 0.2 }[role] ?? 1, offset: { near_radiator: -1.2, ceiling: -0.6, air_low: 0.3 }[role] ?? 0, bias: role === "near_radiator" ? 0.08 : 0 };
}

function zoneStatus(o, z, plan, run) {
  const r = runtime(z.id);
  const now = Date.now();
  const pz = plan.zones.find((x) => x.id === z.id);
  const band = bandAt(o, z, now);
  const lv0 = Object.fromEntries((z.emitters ?? []).map((e) => [e.id, run.emitters[e.id]?.[0] ?? 0]));
  r.levels = lv0;
  const heating = Object.values(lv0).some((v) => v > 0);
  const s = { air: r.air, floor: hasFloor(z) ? r.floor : null };
  const op = operative(z, s, lv0) + r.feltBias;
  const radiant = r1(((op - r.feltBias) - s.air * (1 - (z.operative_weight ?? 0.5))) / (z.operative_weight ?? 0.5));
  let reason = band.reason;
  const holdoffUntil = r.doorLastOpen ? r.doorLastOpen + (o.door_holdoff_min ?? 5) * MIN : null;
  const doorOpen = (z.doors ?? []).some((d) => ctx.states.get(d)?.state === "on");
  if (reason === "schedule" && (doorOpen || (holdoffUntil && holdoffUntil > now))) reason = "door_holdoff";
  else if (reason === "schedule" && heating && op >= band.min) {
    const charging = (z.emitters ?? []).some((e) => e.type === "underfloor" && lv0[e.id] >= 1) && run.cheap[0];
    reason = charging ? "precharge" : op >= band.ideal - 0.25 || pz.ideal.slice(1, 5).some((v) => v > band.ideal) ? "preheat" : "schedule";
  } else if ((reason === "off" || reason === "window") && heating) reason = "frost";
  const target = reason === "boost" ? band.ideal + 1.5 : band.ideal;
  const sensors = (z.sensors ?? []).map((x) => {
    const d = sensorDefaults(x.role);
    const raw = num(x.entity_id);
    const offset = typeof x.offset === "number" ? x.offset : r.conf > 0.3 ? d.offset : 0;
    return {
      entity_id: x.entity_id, name: entityName(x.entity_id), role: x.role, weight: typeof x.weight === "number" ? x.weight : d.weight, raw, offset,
      offset_source: typeof x.offset === "number" ? "manual" : r.conf > 0.3 ? "learned" : "default", bias_gain: typeof x.bias_gain === "number" ? x.bias_gain : d.bias,
      corrected: raw == null ? null : r2(raw + offset), available: raw != null, min_guard: !!x.min_guard,
    };
  });
  const emitters = (z.emitters ?? []).map((e, i) => {
    const learned = learnedFor(z, e, i);
    const { params, param_source } = emitterParams(e, learned);
    const level = lv0[e.id] ?? 0;
    const st = e.entity_id ? ctx.states.get(e.entity_id) : null;
    const obj = e.entity_id?.split(".")[1] ?? e.id;
    const isClimate = !!e.entity_id?.startsWith("climate.");
    const battery = typeof st?.attributes.battery === "number" ? st.attributes.battery : null;
    const feedS = !isClimate ? (e.entity_id ? "relay" : null) : e.feed === "auto" || !e.feed ? (ctx.states.has(`number.${obj}_external_temp`) ? "external" : "offset") : e.feed;
    const feedE = feedS === "external" && ctx.states.has(`number.${obj}_external_temp`) ? `number.${obj}_external_temp` : null;
    const measured = e.power_sensor ? num(e.power_sensor) : null;
    return {
      id: e.id, entity_id: e.entity_id, name: e.name, type: e.type, circuit: e.circuit, source: e.source ?? o.circuits.find((c) => c.id === e.circuit)?.source ?? null,
      level, output: r2(clamp(level * (FLOOR_TYPES.has(e.type) ? 0.85 : 0.95) + (heating ? 0.05 : 0), 0, 1)), on: level > 0,
      power_kw: r2(measured != null ? measured / 1000 : level * emitterPower(e)), power_source: measured != null ? "measured" : "estimated",
      params, param_source, learned,
      feed: feedS ? { strategy: feedS, entity_id: feedE, last_value: feedS === "relay" ? null : r1(feedS === "offset" ? -0.8 : s.air), last_at: feedS === "relay" ? null : iso(now - 3 * MIN) } : null,
      battery, battery_low: battery != null && battery < (o.battery_threshold ?? 20),
      child_lock: ctx.states.has(`switch.${obj}_child_lock`) ? { entity_id: `switch.${obj}_child_lock`, locked: r.childLock } : null,
      window_detection: ctx.states.has(`switch.${obj}_window_detection`) ? { entity_id: `switch.${obj}_window_detection`, on: ctx.states.get(`switch.${obj}_window_detection`).state === "on" } : null,
      calibrate: ctx.states.has(`button.${obj}_calibrate`) ? `button.${obj}_calibrate` : null,
      available: e.entity_id ? !!st && st.state !== "unavailable" : true,
    };
  });
  const battery_low = emitters.filter((e) => e.battery_low).map((e) => e.entity_id);
  const hum = z.humidity_sensor ? num(z.humidity_sensor) : null;
  const nc = nextChange(o, z, now);
  const upIdx = pz.ideal.findIndex((v, i) => i > 0 && v > pz.ideal[i - 1]);
  let st0 = upIdx;
  while (st0 > 0 && (z.emitters ?? []).some((e) => run.emitters[e.id][st0 - 1] > 0)) st0--;
  const leadMin = upIdx > 0 && st0 < upIdx ? (upIdx - st0) * plan.step_min : null;

  const lines = [];
  if (reason === "window") lines.push(`Window open — paused (${Math.max(1, Math.round((now - (r.windowSince ?? now)) / MIN))} min)`);
  if (reason === "door_holdoff") lines.push(doorOpen ? "Entrance door open — waiting before reacting" : `Door opened ${Math.round((now - r.doorLastOpen) / MIN)} min ago — holding off until ${hm(holdoffUntil)}`);
  if (reason === "boost") lines.push(`Boosting until ${hm(r.boostUntil)}, then back to the schedule`);
  if (reason === "off") lines.push(`Heating is off — only frost protection (${o.frost_temp}°)`);
  if (reason === "away" || reason === "vacation") lines.push(`${reason === "away" ? "Away" : "Vacation"} — holding ${band.ideal}°`);
  if (reason === "precharge") lines.push(`Charging the floor on the cheap tariff (floor ${r1(r.floor)}°)`);
  if (z.parent) lines.push(`Sub-zone of ${o.zones.find((x) => x.id === z.parent)?.name ?? z.parent}: heated through it`);
  for (const fb of z.floor_blocks ?? []) {
    const mat = (z.emitters ?? []).find((e) => e.type === "electric_mat");
    const lv = mat ? run.emitters[mat.id] : [];
    const f = run.times.findIndex((t, i) => i > 0 && floorBlockAt(z, Date.parse(t)) === fb && floorBlockAt(z, Date.parse(run.times[i - 1])) !== fb);
    let start = f > 0 && (lv[f] > 0 || lv[f - 1] > 0) ? f : -1;
    while (start > 0 && (lv[start - 1] > 0 || (start > 1 && lv[start - 2] > 0))) start--;
    lines.push(`Floor ${fb.temperature}° ${fb.from}–${fb.to}${start >= 0 ? `, mat ${start === 0 ? "running" : `starts ${hm(run.times[start])}`}` : ""}`);
  }
  if (hasFloor(z) && (z.emitters ?? []).some((e) => e.type === "underfloor") && reason !== "precharge") lines.push(`Floor at ${r1(r.floor)}° keeps the room warm; radiators only top up`);
  if (leadMin && z.preheat !== false && reason !== "boost") lines.push(`Starts ${leadMin} min early for ${pz.ideal[upIdx]}° at ${hm(plan.times[upIdx])}`);
  if (battery_low.length) lines.push(`${battery_low.map(entityName).join(", ")}: battery low`);
  if (hum != null && hum > 65) lines.push(`Humidity ${hum}% — a short airing would help`);

  const p = plantOf(z.id);
  return {
    id: z.id, name: z.name, entity_id: `climate.heating_${z.id}`, area_id: z.area_id, parent: z.parent ?? null,
    operative: r1(op), air: r1(s.air), floor_surface: s.floor == null ? null : r1(s.floor), radiant,
    target: r1(target), band: { min: band.min, ideal: band.ideal, max: band.max }, humidity: hum,
    hvac_action: band.reason === "off" && !heating ? "off" : heating ? "heating" : "idle", reason, mode: r.mode,
    preset: reason === "boost" ? "boost" : reason === "away" || reason === "vacation" ? "away" : ["window", "off", "frost"].includes(reason) ? "frost" : band.ideal > (z.eco ?? 17) ? "comfort" : "eco",
    boost_until: r.boostUntil && r.boostUntil > now ? iso(r.boostUntil) : null,
    override_until: r.override && r.override.until > now ? iso(r.override.until) : null,
    window: { open: r.windowOpen, source: r.windowOpen ? ((z.windows ?? []).length ? "contact" : "temp_drop") : null, since: r.windowOpen && r.windowSince ? iso(r.windowSince) : null },
    door: { open: doorOpen, last_open: r.doorLastOpen ? iso(r.doorLastOpen) : null, holdoff_until: holdoffUntil && holdoffUntil > now ? iso(holdoffUntil) : null },
    next_change: nc, demand: Math.round(Math.max(0, ...Object.values(lv0)) * 100), heating_today_h: r1(r.heatingToday), status_lines: lines, sensors, emitters,
    model: {
      loss: typeof z.loss === "number" ? z.loss : r.conf > 0.3 ? r2(p.ua * 1.04) : 0.06, loss_source: typeof z.loss === "number" ? "manual" : r.conf > 0.3 ? "learned" : "default",
      door_loss: (z.doors ?? []).length ? (typeof z.door_loss === "number" ? z.door_loss : 0.3) : null, confidence: r.conf, samples: r.samples, operative_weight: z.operative_weight ?? 0.5,
    },
    preheat: { enabled: z.preheat !== false, active: reason === "preheat" || reason === "precharge", lead_min: z.preheat !== false ? leadMin : null },
    allow_precharge: z.allow_precharge !== false, window_detection: z.window_detection ?? "auto", battery_low,
  };
}

/** Status for a cooling-only zone (synthetic, outside the thermal model). */
function acZoneStatus(o, z, plan) {
  const r = runtime(z.id);
  const now = Date.now();
  const pz = plan.zones.find((x) => x.id === z.id);
  const pe = plan.emitters.filter((x) => x.zone === z.id);
  const band = bandAt(o, z, now);
  const level = pe[0]?.level[0] ?? 0;
  const op = pz.operative[0] + r.feltBias;
  const cooling = level > 0;
  const emitters = z.emitters.map((e, i) => {
    const lv = pe[i]?.level[0] ?? 0;
    const measured = e.power_sensor ? num(e.power_sensor) : null;
    const { params, param_source } = emitterParams(e, learnedFor(z, e, i));
    return {
      id: e.id, entity_id: e.entity_id, name: e.name, type: e.type, circuit: null, source: null, level: lv, output: lv, on: lv > 0,
      power_kw: r2(measured != null ? measured / 1000 : lv * emitterPower(e)), power_source: measured != null ? "measured" : "estimated", params, param_source, learned: learnedFor(z, e, i),
      feed: null, battery: null, battery_low: false, child_lock: null, window_detection: null, calibrate: null, available: !!ctx.states.get(e.entity_id),
    };
  });
  return {
    id: z.id, name: z.name, entity_id: `climate.heating_${z.id}`, area_id: z.area_id, parent: z.parent ?? null, operative: r1(op), air: r1(pz.air[0]), floor_surface: null, radiant: r1(op - 0.15),
    target: band.ideal, band: { min: band.min, ideal: band.ideal, max: band.max }, humidity: null, hvac_action: cooling ? "cooling" : band.reason === "off" ? "off" : "idle",
    reason: band.reason, mode: r.mode, preset: band.reason === "away" || band.reason === "vacation" ? "away" : "none", boost_until: null,
    override_until: r.override && r.override.until > now ? iso(r.override.until) : null, window: { open: false, source: null, since: null }, door: { open: false, last_open: null, holdoff_until: null },
    next_change: nextChange(o, z, now), demand: Math.round(level * 100), heating_today_h: 0,
    status_lines: cooling ? [`Cooling: ${r1(op - band.max)}° above the band — the studio runs warm (equipment and afternoon sun)`] : ["Within band, the air conditioner is idle"],
    sensors: (z.sensors ?? []).map((x) => ({ entity_id: x.entity_id, name: entityName(x.entity_id), role: x.role, weight: 1, raw: num(x.entity_id), offset: 0, offset_source: "default", bias_gain: 0, corrected: num(x.entity_id), available: num(x.entity_id) != null, min_guard: false })),
    emitters, model: { loss: null, loss_source: "default", door_loss: null, confidence: 0, samples: 0, operative_weight: z.operative_weight ?? 0.5 },
    preheat: { enabled: false, active: false, lead_min: null }, allow_precharge: false, window_detection: z.window_detection ?? "off", battery_low: [],
  };
}

// Glance fields on top of ZoneStatus: state, power, today's energy and a 24 h history.
function enrichZone(o, z, zs, plan) {
  const r = runtime(z.id);
  const ac = acOnly(z);
  zs.window_open = zs.window.open;
  zs.state = zs.reason === "off" ? "off" : zs.reason === "window" ? "window" : zs.reason === "away" || zs.reason === "vacation" ? "away" : zs.hvac_action === "cooling" ? "cooling" : zs.hvac_action === "heating" ? "heating" : "idle";
  for (const e of zs.emitters) {
    e.kind = (z.emitters.find((x) => x.id === e.id) ?? {}).kind ?? e.type;
    e.power_w = Math.round(e.power_kw * 1000);
    e.power_measured = e.power_source === "measured";
    e.today_kwh = r2(ac ? e.power_kw * 6 : r.emKwh[e.id] ?? 0);
  }
  zs.power_w = zs.emitters.reduce((a, e) => a + e.power_w, 0);
  zs.power_measured = zs.emitters.length > 0 && zs.emitters.every((e) => e.power_measured);
  zs.today_kwh = r2(zs.emitters.reduce((a, e) => a + e.today_kwh, 0));
  zs.today_cost = r2(ac ? zs.today_kwh * priceAt(o, Date.now()) : r.todayCost);
  if (ac) {
    const t0 = stepStart(30) - 47 * 30 * MIN;
    const times = Array.from({ length: 48 }, (_, i) => iso(t0 + i * 30 * MIN));
    const b = (t) => bandAt(o, z, Date.parse(t), false);
    zs.history = { times, temp: times.map((t, i) => r1(b(t).max + 0.3 + 0.3 * Math.sin(i / 5))), heating: times.map(() => 0) };
  } else zs.history = { times: r.hist.map((h) => h.t), temp: r.hist.map((h) => h.temp), heating: r.hist.map((h) => h.heating) };
  void plan;
  return zs;
}

function headline(o, plan, zones) {
  const now = Date.now();
  const ds = plan.decisions.filter((d) => d.subject !== "Tariff");
  const cur = ds.find((d) => Date.parse(d.from) <= now && now < Date.parse(d.to) && o.sources.some((s) => s.name === d.subject));
  if (cur) return cur.text;
  const win = zones.find((z) => z.state === "window");
  const next = ds.find((d) => Date.parse(d.from) > now && o.sources.some((s) => s.name === d.subject)) ?? ds.find((d) => Date.parse(d.from) > now);
  if (win && next) return `${win.name} window is open, so it is paused. Next: ${next.text.charAt(0).toLowerCase()}${next.text.slice(1)}`;
  if (next) return `Next: ${next.text.charAt(0).toLowerCase()}${next.text.slice(1)}`;
  return zones.every((z) => z.operative == null || z.operative >= z.band.min) ? "Every room is in its comfort band; nothing to do" : "Heating the rooms below their band";
}

function flowTemp(src, o) {
  if (!src.weather_curve) return null;
  return r1(clamp(src.weather_curve.offset + src.weather_curve.slope * (20 - outdoorAt(o, Date.now())), src.flow_min ?? 30, src.flow_max ?? 70));
}

function learningItems(o) {
  if (learning.reset) return o.zones.slice(0, 3).map((z) => `${z.name}: collecting data from scratch`);
  const items = [];
  for (const z of o.zones) {
    const r = runtime(z.id);
    if (r.conf > 0 && r.conf < 0.6) items.push(`${z.name}: heat loss (${Math.round(r.conf * 100)}% confident, ${r.samples} samples)`);
    const slab = (z.emitters ?? []).find((e) => e.type === "underfloor");
    if (slab && r.conf > 0) items.push(`${slab.name}: time constants (${Math.round(r.conf * 85)}% confident)`);
  }
  return items.slice(0, 4);
}

function status() {
  const e = entry();
  const o = options();
  const base = { now: new Date().toISOString(), templates: TEMPLATES, topology_templates: TOPOLOGY_TEMPLATES, emitter_types: EMITTER_TYPES };
  if (!e || !o)
    return {
      ...base, configured: false, entry_id: null, options: null, mode: "home", effective_mode: "home", auto_away: true,
      presence: { home: 0, tracked: 0, away_since: null, approaching: false }, vacation: null, learning: { active: false, items: [] },
      price: null, sources: [], circuits: [], zones: [], plan: null,
    };
  const { plan, run } = computePlan(o);
  const zones = [...o.zones.map((z) => zoneStatus(o, z, plan, run)), ...o.ac.map((z) => acZoneStatus(o, z, plan))].map((zs) => enrichZone(o, [...o.zones, ...o.ac].find((z) => z.id === zs.id), zs, plan));
  const tracked = (o.presence ?? []).length;
  const home = (o.presence ?? []).filter((p) => ctx.states.get(p)?.state === "home").length;
  const sources = o.sources.map((src) => {
    const p = run.sources[src.id]?.[0] ?? 0;
    const per = (src.power_kw || 1) / Math.max(1, src.stages ?? 1);
    const stagesOn = p > 0.05 ? Math.min(src.stages ?? 1, Math.ceil(p / per - 0.05)) : 0;
    const measured = src.power_sensor ? num(src.power_sensor) : null;
    const feeding = o.circuits.filter((c) => c.source === src.id && run.circuits[c.id]?.[0]);
    const own = o.zones.filter((z) => (z.emitters ?? []).some((em) => em.source === src.id && (run.emitters[em.id]?.[0] ?? 0) > 0));
    const charging = feeding.some((c) => c.kind === "underfloor") && run.cheap[0];
    const reason = p <= 0.05 ? "No circuit needs heat" : charging ? `Charging ${feeding.find((c) => c.kind === "underfloor").name} on the cheap tariff` : feeding.length ? `Feeding ${feeding.map((c) => c.name).join(", ")}` : `Heating ${own.map((z) => z.name).join(", ")}`;
    return {
      id: src.id, name: src.name, kind: src.kind, control: src.control, on: p > 0.05, stages_on: stagesOn, stages: src.stages ?? 1, power_kw: src.power_kw,
      power_now_kw: measured != null ? r2(measured / 1000) : r2(p), power_source: measured != null ? "measured" : "estimated",
      flow_temp: p > 0.05 ? flowTemp(src, o) : null, burner: src.kind === "gas_boiler" ? p > 0.05 : null, modulation: src.modulation_entity ? num(src.modulation_entity) : null,
      watchdog: false, reason, power_w: Math.round((measured != null ? measured / 1000 : p) * 1000), power_measured: measured != null,
    };
  });
  const priceNow = priceAt(o, Date.now());
  const avg = plan.price.reduce((a, b) => a + b, 0) / Math.max(1, plan.price.length);
  const level = run.cheap[0] || priceNow < avg * 0.85 ? "cheap" : priceNow > avg * 1.15 ? "expensive" : "normal";
  const baseRatio = plan.cost > 0 ? plan.baseline_cost / plan.cost : 1;
  const circuits = o.circuits.map((c) => ({ id: c.id, name: c.name, source: c.source, kind: c.kind, actuator: c.actuator, on: !!run.circuits[c.id]?.[0], zones: c.zones ?? [] }));
  return {
    ...base, configured: true, entry_id: e.entry_id, options: e.options, mode: systemMode, effective_mode: effectiveMode(), auto_away: !!o.auto_away,
    presence: { home, tracked, away_since: home === 0 && tracked ? iso(Date.now() - 40 * MIN) : null, approaching: false },
    vacation: systemMode === "vacation" ? vacation : null,
    learning: { active: learning.active, items: learning.active ? learningItems(o) : [] },
    price: { current: priceNow, unit: o.tariff.unit ?? "€/kWh", forecast: plan.times.map((t, i) => ({ t, price: plan.price[i] })) },
    tariff: { price: priceNow, level, unit: o.tariff.unit ?? "€/kWh" },
    headline: headline(o, plan, zones),
    power_w: sources.reduce((a, x) => a + x.power_w, 0) + zones.filter((z) => o.ac.some((a) => a.id === z.id)).reduce((a, z) => a + z.power_w, 0),
    power_measured: sources.length > 0 && sources.every((x) => x.power_measured),
    today: { kwh: r1(today.kwh), cost: r2(today.cost), baseline_cost: r2(today.cost * baseRatio), saved: r2(today.cost * baseRatio - today.cost) },
    sources, circuits, zones, plan,
  };
}

function live() {
  const s = status();
  if (!s.configured) return { zones: [], sources: [], power_w: 0, updated: new Date().toISOString() };
  return {
    zones: s.zones.map((z) => ({
      id: z.id, name: z.name, area_id: z.area_id, operative: z.operative, target: z.target, band: z.band, state: z.state, power_w: z.power_w, power_measured: z.power_measured,
      emitters: z.emitters.map((e) => ({ id: e.id, kind: e.kind, on: e.on, level: e.level, power_w: e.power_w, entity_id: e.entity_id })),
    })),
    sources: s.sources.map((x) => ({ id: x.id, on: x.on, power_w: x.power_w, stages_on: x.stages_on, stages: x.stages, flow_temp: x.flow_temp })),
    power_w: s.power_w,
    updated: new Date().toISOString(),
  };
}

// ---------- entities ----------

function put(id, state, attrs, area = null) {
  const cur = ctx.states.get(id);
  if (!cur) {
    ctx.add(id, state, attrs, area);
    return ctx.states.get(id);
  }
  const same = cur.state === state && Object.entries(attrs ?? {}).every(([k, v]) => JSON.stringify(cur.attributes[k]) === JSON.stringify(v));
  return same ? null : ctx.setState(id, state, attrs);
}

function syncEntities() {
  const o = options();
  if (!o) return [];
  const changed = [];
  const s = status();
  const { run } = planCache;
  for (const z of s.zones) {
    const r = runtime(z.id);
    const zo = [...o.zones, ...o.ac].find((x) => x.id === z.id);
    const cool = acOnly(zo);
    const st = r.mode === "off" || effectiveMode() === "off" ? "off" : cool ? "cool" : "heat";
    const attrs = {
      friendly_name: z.name, current_temperature: z.operative, temperature: z.target, hvac_action: z.hvac_action, hvac_modes: ["heat", "off"],
      preset_mode: z.preset === "comfort" || z.preset === "eco" ? "none" : z.preset, preset_modes: ["none", "comfort", "eco", "away", "boost", "frost"],
      preset: z.preset, min_temp: 5, max_temp: 30, target_temp_step: 0.5, supported_features: 401, native_schedule: true,
      schedule: zoneSchedule(o, zo), next_target: z.next_change, status_lines: z.status_lines, window_open: z.window.open, battery_low: z.battery_low,
      boost_until: z.boost_until, heating_reason: z.reason, current_humidity: z.humidity, operative: z.operative, air: z.air, floor_surface: z.floor_surface,
      band_min: z.band.min, band_max: z.band.max, heating_zone: z.id, zone_mode: z.mode, demand: z.demand,
    };
    const c = put(z.entity_id, st, attrs, z.area_id);
    if (c) changed.push(c);
    put(`sensor.heating_${z.id}_heating_time`, String(z.heating_today_h), { friendly_name: `${z.name} heating time`, unit_of_measurement: "h", state_class: "total_increasing" }, z.area_id);
    put(`sensor.heating_${z.id}_demand`, String(z.demand), { friendly_name: `${z.name} heating demand`, unit_of_measurement: "%", state_class: "measurement" }, z.area_id);
    // Device entities follow the plan's first step.
    for (const e of zo.emitters ?? []) {
      if (!e.entity_id || !ctx.states.has(e.entity_id)) continue;
      const lv = cool ? planCache.plan.emitters.find((x) => x.id === e.id)?.level[0] ?? 0 : run.emitters[e.id]?.[0] ?? 0;
      if (e.entity_id.startsWith("switch.")) put(e.entity_id, lv > 0 ? "on" : "off", {});
      else if (cool) put(e.entity_id, lv > 0 ? "cool" : "off", { current_temperature: z.air, temperature: z.band.ideal, hvac_action: lv > 0 ? "cooling" : "off" });
      else if (e.entity_id.startsWith("climate.")) put(e.entity_id, "heat", { current_temperature: r1(r.air + 0.4), temperature: lv > 0 ? r1(Math.max(z.target, r.air + 1)) : z.band.ideal, hvac_action: lv > 0 ? "heating" : "idle" });
      if (e.power_sensor) put(e.power_sensor, String(Math.round(lv * emitterPower(e) * 1000)), {});
    }
  }
  for (const src of o.sources) {
    const ss = s.sources.find((x) => x.id === src.id);
    const p = run.sources[src.id]?.[0] ?? 0;
    (src.stage_entities ?? []).forEach((id, i) => ctx.states.has(id) && put(id, i < ss.stages_on ? "on" : "off", {}));
    if (src.power_sensor && !(src.entity_id && src.entity_id === src.power_sensor)) put(src.power_sensor, String(Math.round(p * 1000)), {});
    if (src.pump && ctx.states.has(src.pump) && !o.circuits.some((c) => c.actuator === src.pump)) put(src.pump, ss.on ? "on" : "off", {});
  }
  for (const c of s.circuits) if (c.actuator && ctx.states.has(c.actuator)) put(c.actuator, c.on ? "on" : "off", {});
  if (o.house_power_sensor && ctx.states.has(o.house_power_sensor)) put(o.house_power_sensor, String(Math.round(350 + s.sources.reduce((a, x) => a + x.power_now_kw, 0) * 1000)), {});
  put("select.heating_mode", effectiveMode(), { friendly_name: "Heating mode", options: ["home", "away", "vacation", "off"], vacation_start: vacation?.start ?? null, vacation_end: vacation?.end ?? null, auto_away: !!o.auto_away });
  put("binary_sensor.heating_demand", s.zones.some((z) => z.demand > 0) ? "on" : "off", { friendly_name: "Heating demand", device_class: "heat" });
  put("sensor.heating_price", String(s.price.current), { friendly_name: "Heating electricity price", unit_of_measurement: s.price.unit, forecast: s.price.forecast.slice(0, 48) });
  const rest = s.plan.times.reduce((a, t, i) => (new Date(t).toDateString() === new Date().toDateString() ? a + run.stepCost[i] : a), 0);
  put("sensor.heating_plan_cost", String(r2(today.cost + rest)), { friendly_name: "Heating cost today (estimate)", unit_of_measurement: "€", device_class: "monetary", plan_cost_24h: s.plan.cost, baseline_cost_24h: s.plan.baseline_cost });
  return changed;
}

// ---------- automations ----------

function automations() {
  const o = options();
  if (!o) return [];
  const out = [];
  const item = (id, kind, zone_id, alias, description, steps, plain, edit_href) =>
    out.push({ id, kind, type: "smart/heating", zone_id, alias, description, enabled: automationEnabled.get(id) ?? true, steps, edit_href, plain: { ...plain, alias, description, enabled: true, mode: "restart" } });
  const stageList = o.sources.flatMap((s) => (s.stage_entities?.length ? s.stage_entities : s.entity_id ? [s.entity_id] : []));
  item("heating_house_planner", "house_planner", null, "Heating: house planner", `Plans the whole house ${o.horizon_h} h ahead every ${o.replan_min} min against the ${o.tariff.kind === "tou" ? "time-of-use" : o.tariff.kind} tariff.`,
    [`Every ${o.replan_min} min and on any zone change`, `Predict every zone ${o.horizon_h} h ahead in ${o.step_min}-min steps`, "Pick the cheapest heating that keeps every zone in its comfort band",
      ...o.sources.map((s) => `Drive ${s.name} (${s.control}${s.stages > 1 ? `, ${s.stages} stages` : ""})`), ...o.circuits.map((c) => `Open ${c.name}${c.actuator ? ` via ${entityName(c.actuator)}` : ""}`)],
    { triggers: [{ trigger: "time_pattern", minutes: `/${o.replan_min}` }], conditions: [], actions: [{ action: "heating.replan", data: {} }, ...stageList.map((id) => ({ action: "switch.turn_{{ 'on' if is_state_attr('sensor.heating_plan_cost', 'x', 1) else 'off' }}", target: { entity_id: id } }))] },
    "#/heating");
  for (const z of o.zones) {
    const climate = `climate.heating_${z.id}`;
    const ems = (z.emitters ?? []).filter((e) => e.entity_id);
    item(`heating_${z.id}_helper`, "zone_helper", z.id, `${z.name}: zone helper`, `Feeds the ${z.name} temperature to its devices and follows the planner's levels.`,
      [`Combine ${(z.sensors ?? []).length} sensor${(z.sensors ?? []).length === 1 ? "" : "s"} into the operative temperature`, ...ems.map((e) => `Drive ${entityName(e.entity_id)} (${typeInfo(e.type).label})`), `Knob turned on a device: ${o.knob_override.replace("_", " ")}`],
      { triggers: (z.sensors ?? []).map((s) => ({ trigger: "state", entity_id: s.entity_id })), conditions: [],
        actions: ems.map((e) => (e.entity_id.startsWith("climate.") ? { action: "climate.set_temperature", target: { entity_id: e.entity_id }, data: { temperature: `{{ state_attr('${climate}', 'temperature') }}` } } : { action: `switch.turn_{{ 'on' if state_attr('${climate}', 'hvac_action') == 'heating' else 'off' }}`, target: { entity_id: e.entity_id } })) },
      `#/heating/${z.id}`);
    if ((z.windows ?? []).length || (z.window_detection ?? "auto") !== "off")
      item(`heating_${z.id}_window`, "window", z.id, `${z.name}: pause when a window opens`, "Drops to frost protection while a window is open and resumes when it closes.",
        [(z.windows ?? []).length ? `When ${z.windows.map(entityName).join(" or ")} opens for ${z.window_delay_s} s` : `When the temperature drops ${o.window_drop_c}° within ${o.window_drop_min} min`, `Hold ${o.frost_temp}° until closed (max ${o.window_hold_min} min for detected drops)`, "Resume the plan"],
        { triggers: (z.windows ?? []).map((w) => ({ trigger: "state", entity_id: w, to: "on", for: { seconds: z.window_delay_s } })), conditions: [], actions: [{ action: "climate.set_preset_mode", target: { entity_id: climate }, data: { preset_mode: "frost" } }] },
        `#/heating/${z.id}`);
    if ((z.doors ?? []).length)
      item(`heating_${z.id}_door`, "door", z.id, `${z.name}: ignore short door openings`, `Holds off reacting for ${o.door_holdoff_min} min after a door opens, so the cold draft does not start the heating.`,
        [`When ${z.doors.map(entityName).join(" or ")} opens`, `Hold the plan for ${o.door_holdoff_min} min`, "Then replan with the extra door loss"],
        { triggers: z.doors.map((d) => ({ trigger: "state", entity_id: d, to: "on" })), conditions: [], actions: [{ action: "delay", data: { minutes: o.door_holdoff_min } }, { action: "heating.replan", data: {} }] },
        `#/heating/${z.id}`);
  }
  if ((o.presence ?? []).length)
    item("heating_away", "away", null, "Heating: away when everyone leaves", "Switches the house to away when nobody is home and back when someone approaches.",
      [`When ${o.presence.map(entityName).join(", ")} are all away for ${o.away_delay_min} min`, "Set every zone to its eco temperature", o.anticipate_arrival ? `Warm up again when someone is within ${o.anticipate_km} km` : "Back to home when someone arrives"],
      { triggers: [{ trigger: "state", entity_id: o.presence, to: "not_home", for: { minutes: o.away_delay_min } }], conditions: o.presence.map((p) => ({ condition: "state", entity_id: p, state: "not_home" })), actions: [{ action: "heating.set_mode", data: { mode: "away" } }] },
      "#/heating");
  item("heating_vacation", "vacation", null, "Heating: vacation", "Holds eco temperatures for the vacation and warms the house up before you return.",
    ["During the vacation dates", "Hold every zone at its eco temperature", "Start heating in time for your return"],
    { triggers: [{ trigger: "state", entity_id: "select.heating_mode", to: "vacation" }], conditions: [], actions: [{ action: "climate.set_preset_mode", target: { entity_id: o.zones.map((z) => `climate.heating_${z.id}`) }, data: { preset_mode: "away" } }] },
    "#/heating");
  return out;
}

// ---------- suggest ----------

const AREA_ALIASES = { living_room: ["living"], bathroom: ["bathroom"], bedroom: ["bedroom"], office: ["office"], kitchen: ["kitchen"], hall: ["hall", "hallway"], garden: ["garden", "outdoor"] };

function suggest(areaId) {
  const keys = AREA_ALIASES[areaId] ?? [areaId];
  const out = { climates: [], switches: [], temperature_sensors: [], windows: [], doors: [], humidity: [], power_sensors: [] };
  for (const [id, s] of ctx.states) {
    const [dom, obj] = id.split(".");
    if (id.startsWith("climate.heating_") || id.startsWith("sensor.heating_") || !keys.some((k) => obj.startsWith(k))) continue;
    const name = s.attributes.friendly_name ?? obj;
    const dc = s.attributes.device_class;
    if (dom === "climate") out.climates.push({ entity_id: id, name, suggested_type: /floor|ufh/.test(obj) ? "underfloor" : "trv" });
    else if (dom === "switch" && /floor|heat|ir|radiator|panel|mat|ufh/.test(obj) && !/lock|detection/.test(obj))
      out.switches.push({ entity_id: id, name, suggested_type: /ir_panel/.test(obj) ? "ir_panel" : /mat/.test(obj) ? "electric_mat" : /floor|ufh/.test(obj) ? "underfloor" : "convector" });
    else if (dom === "sensor" && dc === "temperature")
      out.temperature_sensors.push({ entity_id: id, name, suggested_role: /floor/.test(obj) ? "floor_surface" : /radiator/.test(obj) ? "near_radiator" : /ceiling/.test(obj) ? "ceiling" : "air_head" });
    else if (dom === "binary_sensor" && dc === "window") out.windows.push({ entity_id: id, name });
    else if (dom === "binary_sensor" && (dc === "door" || dc === "opening") && !/fridge/.test(obj)) out.doors.push({ entity_id: id, name });
    else if (dom === "sensor" && dc === "humidity") out.humidity.push({ entity_id: id, name });
    else if (dom === "sensor" && dc === "power") out.power_sensors.push({ entity_id: id, name });
  }
  return out;
}

// ---------- services ----------

class HeatErr extends Error {
  constructor(message, status = 400) {
    super(message);
    this.status = status;
  }
}

function targetZones(o, body, all = false) {
  const ids = [].concat(body.entity_id ?? []);
  if (!ids.length) return all ? o.zones : [];
  return ids.map((eid) => {
    const z = [...o.zones, ...o.ac].find((x) => x.id === zoneIdOf(eid));
    if (!z) throw new HeatErr(`${eid} is not a heating zone`);
    return z;
  });
}
const storedZone = (id) => entry().options.zones.find((x) => x.id === id);

/** heating.check_plan (a stand-in for crates/alfred/src/integrations/heating/plan_match.rs). */
function planCheck(o) {
  const plan = housePlan();
  const rooms = (plan?.floors ?? []).flatMap((f) => f.rooms.map((r) => ({ ...r, floor: f.name, emitters: f.emitters.filter((e) => e.room_id === r.id) })));
  const linked = new Set(rooms.flatMap((r) => r.emitters.flatMap((e) => [e.entity_id, ...(e.extra_valves ?? [])])));
  const off = o.zones.filter((z) => !rooms.some((r) => r.area_id && r.area_id === z.area_id) && !(z.emitters ?? []).some((e) => e.entity_id && linked.has(e.entity_id)));
  const free = (r) => r.area_id && !o.zones.some((z) => z.area_id === r.area_id);
  return {
    has_plan: !!plan,
    off_plan: plan ? off.map((z) => ({ zone: z.id, name: z.name, entity_id: `climate.heating_${z.id}`, area_id: z.area_id, demo: false, suggested_room: rooms.find((r) => free(r) && r.name === z.name)?.id ?? null })) : [],
    rooms: rooms.map((r) => ({
      id: r.id, name: r.name, floor: r.floor, area_id: r.area_id, zone: o.zones.find((z) => z.area_id && z.area_id === r.area_id)?.id ?? null,
      emitters: r.emitters.length, emitters_without_valve: r.emitters.filter((e) => !e.entity_id).length,
      shares_area_with: rooms.filter((x) => x.id !== r.id && x.area_id && x.area_id === r.area_id).map((x) => x.name),
    })),
  };
}

let planIgnored = "";
/** GET api/repairs: only the heating / house plan mismatch. */
function repairsReport() {
  const o = options();
  const off = o ? planCheck(o).off_plan : [];
  const fp = off.map((z) => z.zone).join();
  if (!off.length) planIgnored = "";
  if (!off.length || planIgnored === fp) return { issues: [], ignored: off.length ? 1 : 0 };
  const params = { count: off.length, names: off.map((z) => z.name).join(", "), demo: "no" };
  const title = off.length === 1 ? "A heated room is not on your house plan" : `${off.length} heated rooms are not on your house plan`;
  return {
    issues: [{
      id: "heating:plan", severity: "info", title, description: `${params.names}: heating here does not show in the house view, because no room of the plan is matched to it.`, entities: off.map((z) => z.entity_id),
      fix: { kind: "link", href: "#/heating?match=1", label: "Match rooms", i18n: { label: "repairs.fix.match_rooms" } },
      i18n: { title: "repairs.heating_plan.title", description: "repairs.heating_plan.description", params },
    }],
    ignored: 0,
  };
}

function service(domain, name, body) {
  const o = options();
  if (!o) throw new HeatErr("Heating is not set up");
  if (domain === "select") {
    if (name === "select_option") return service("heating", "set_mode", { mode: body.option });
    throw new HeatErr(`select.${name} is not supported by select.heating_mode`);
  }
  if (domain === "climate") {
    const [z] = targetZones(o, body);
    if (!z) throw new HeatErr("entity_id is required");
    const r = runtime(z.id);
    switch (name) {
      case "set_temperature": {
        const nc = nextChange(o, z, Date.now());
        r.override = { temperature: Number(body.temperature), until: nc ? Date.parse(nc.at) : Date.now() + 4 * HOUR };
        return null;
      }
      case "set_hvac_mode":
        return ((r.mode = body.hvac_mode === "off" ? "off" : "auto"), null);
      case "set_preset_mode":
        if (body.preset_mode === "boost") r.boostUntil = Date.now() + o.boost_minutes * MIN;
        else if (body.preset_mode === "away") r.mode = "away";
        else if (body.preset_mode === "comfort") r.mode = "home";
        else if (body.preset_mode === "frost") r.mode = "off";
        else ((r.mode = "auto"), (r.boostUntil = null), (r.override = null));
        return null;
      case "set_schedule":
        if (!body.schedule || typeof body.schedule !== "object") throw new HeatErr("schedule is required");
        return ((r.schedule = body.schedule), (r.override = null), null);
      case "turn_on":
      case "turn_off":
        return ((r.mode = name === "turn_on" ? "auto" : "off"), null);
      default:
        throw new HeatErr(`climate.${name} is not supported by heating zones`);
    }
  }
  switch (name) {
    case "set_mode": {
      const zones = targetZones(o, body);
      if (zones.length) {
        if (!["auto", "home", "away", "off"].includes(body.mode)) throw new HeatErr("mode must be auto, home, away or off");
        for (const z of zones) runtime(z.id).mode = body.mode;
        return null;
      }
      if (!["home", "away", "vacation", "off"].includes(body.mode)) throw new HeatErr("mode must be home, away, vacation or off");
      if (body.mode === "vacation") {
        if (!body.end || Number.isNaN(Date.parse(body.end))) throw new HeatErr("vacation needs an end (ISO date)");
        vacation = { start: body.start ?? new Date().toISOString(), end: body.end };
      } else vacation = null;
      systemMode = body.mode;
      return null;
    }
    case "boost": {
      const minutes = Number(body.minutes ?? o.boost_minutes);
      if (!Number.isFinite(minutes) || minutes <= 0) throw new HeatErr("minutes must be a positive number");
      for (const z of targetZones(o, body, true)) runtime(z.id).boostUntil = Date.now() + minutes * MIN;
      return null;
    }
    case "cancel_boost":
      return (targetZones(o, body, true).forEach((z) => (runtime(z.id).boostUntil = null)), null);
    case "apply_template": {
      const tpl = TEMPLATES.find((t) => t.id === body.template);
      if (!tpl) throw new HeatErr(`unknown template ${body.template}`);
      for (const z of targetZones(o, body)) runtime(z.id).schedule = clone(tpl.schedule);
      return null;
    }
    case "copy_schedule": {
      const [src] = targetZones(o, body);
      if (!src) throw new HeatErr("entity_id is required");
      const sched = zoneSchedule(o, src);
      for (const z of targetZones(o, { entity_id: body.target ?? [] })) runtime(z.id).schedule = clone(sched);
      return null;
    }
    case "feels_like": {
      const t = Number(body.temperature);
      if (!Number.isFinite(t)) throw new HeatErr("temperature is required");
      for (const z of targetZones(o, body)) {
        const r = runtime(z.id);
        r.feltBias = r1(t - operative(z, { air: r.air, floor: hasFloor(z) ? r.floor : null }, r.levels));
        r.samples += 1;
      }
      learning.active = true;
      return null;
    }
    case "set_zone_option": {
      for (const z of targetZones(o, body)) {
        const sz = storedZone(z.id);
        if (typeof body.preheat === "boolean") sz.preheat = body.preheat;
        if (typeof body.allow_precharge === "boolean") sz.allow_precharge = body.allow_precharge;
        if (typeof body.window_detection === "string") {
          if (!["auto", "ours", "device", "off"].includes(body.window_detection)) throw new HeatErr("window_detection must be auto, ours, device or off");
          sz.window_detection = body.window_detection;
        }
      }
      return null;
    }
    case "set_child_lock":
      return (targetZones(o, body).forEach((z) => (runtime(z.id).childLock = !!body.locked)), null);
    case "calibrate_valves":
    case "exercise_valves":
      targetZones(o, body, true);
      return { started: true };
    case "reset_learning":
      for (const z of targetZones(o, body, true)) Object.assign(runtime(z.id), { conf: 0, samples: 0, feltBias: 0 });
      learning = { active: true, reset: true };
      return null;
    case "set_automation_enabled":
      if (!automations().some((a) => a.id === body.automation_id)) throw new HeatErr(`unknown automation ${body.automation_id}`, 404);
      return (automationEnabled.set(body.automation_id, !!body.enabled), null);
    case "check_plan":
      return planCheck(o);
    case "match_rooms": {
      const rooms = planCheck(o).rooms;
      for (const m of body.matches ?? []) {
        const area = m.room ? rooms.find((r) => r.id === m.room)?.area_id : (m.area_id ?? null);
        if (area === undefined) throw new HeatErr(`unknown room '${m.room}'`);
        storedZone(m.zone).area_id = area;
      }
      return { check: planCheck(options()) };
    }
    case "status":
      return status();
    case "replan":
      return computePlan(o, true).plan;
    case "simulate": {
      const days = Math.round(Number(body.days ?? 7));
      if (!Number.isFinite(days) || days < 1 || days > 14) throw new HeatErr("days must be between 1 and 14");
      return simulate(o, days);
    }
    default:
      throw new HeatErr(`Service heating.${name} not found`, 404);
  }
}

// ---------- http ----------

function sendJson(res, status, body) {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(body));
}

/** Handles the heating REST endpoints and services; returns true when it answered. Call after authentication. */
export async function heatingHttp({ seg, method, body, user, res, url }) {
  try {
    if (seg[0] === "heating") {
      if (!seg[1] && method === "GET") return (sendJson(res, 200, status()), true);
      if (seg[1] === "suggest" && method === "GET") return (sendJson(res, 200, suggest(url?.searchParams.get("area_id") ?? "")), true);
      if (seg[1] === "automations" && method === "GET") return (sendJson(res, 200, automations()), true);
      if (seg[1] === "live" && method === "GET") return (sendJson(res, 200, live()), true);
      return (sendJson(res, 404, { error: "not_found", message: "Not found" }), true);
    }
    if (seg[0] === "repairs") {
      if (!user?.is_admin) return (sendJson(res, 403, { error: "forbidden", message: "admin only" }), true);
      const o = options();
      if (seg[2] === "ignore" && o) planIgnored = planCheck(o).off_plan.map((z) => z.zone).join();
      if (seg[1] === "ignored" && method === "DELETE") planIgnored = "";
      return (sendJson(res, 200, repairsReport()), true);
    }
    if (seg[0] !== "services" || method !== "POST") return false;
    const b = body ?? {};
    const isHeating = seg[1] === "heating";
    const isZoneClimate = seg[1] === "climate" && [].concat(b.entity_id ?? []).some((e) => zoneIdOf(e));
    const isModeSelect = seg[1] === "select" && [].concat(b.entity_id ?? []).includes("select.heating_mode");
    if (!isHeating && !isZoneClimate && !isModeSelect) return false;
    if (isHeating && ["set_automation_enabled", "reset_learning", "match_rooms"].includes(seg[2]) && !user?.is_admin) return (sendJson(res, 403, { error: "forbidden", message: "admin only" }), true);
    const response = service(seg[1], seg[2], b);
    if (!["replan", "simulate", "status", "check_plan"].includes(seg[2])) version++;
    const changed = syncEntities().filter((s) => s.entity_id.startsWith("climate.heating_"));
    sendJson(res, 200, { changed_states: changed, response });
  } catch (e) {
    sendJson(res, e.status ?? 500, { error: "service_error", message: e.message });
  }
  return true;
}

// ---------- setup ----------

export function registerHeatingMock(shared) {
  ctx = shared;
  const { integrations, add, areas } = ctx;
  if (areas && !areas.some((a) => a.id === "bathroom")) areas.push({ id: "bathroom", name: "Bathroom", icon: "bath", floor: "2" });
  if (areas && !areas.some((a) => a.id === "hall")) areas.push({ id: "hall", name: "Hall", icon: "door-open", floor: "1" });
  if (areas && !areas.some((a) => a.id === "studio")) areas.push({ id: "studio", name: "Studio", icon: "monitor", floor: "2" });
  for (const [id, state, attrs, area] of DEVICES) if (!ctx.states.has(id)) add(id, state, attrs, area);
  if (!integrations.some((i) => i.domain === "heating")) {
    integrations.push({
      domain: "heating",
      name: "Heating",
      description: "Whole-house heating planner: comfort bands, tariff-aware slab charging, pre-heating, windows, presence and learned room models.",
      kind: "builtin",
      configured: process.env.MOCK_HEATING !== "0",
      config_schema: null,
      entries: process.env.MOCK_HEATING === "0" ? [] : [{ entry_id: "heating1", domain: "heating", title: "Heating", options: clone(DEFAULT_OPTIONS), state: "loaded" }],
    });
  }
  const o = options();
  if (o) warmup(o);
  syncEntities();
  // Background: advance the model in real time with the plan's current levels; sensors follow it.
  let last = Date.now();
  setInterval(() => {
    const o = options();
    const now = Date.now();
    const dtH = (now - last) / HOUR;
    last = now;
    if (!o) return;
    if (today.day !== new Date().toDateString()) {
      today = { day: new Date().toDateString(), cost: 0, kwh: 0 };
      for (const z of o.zones) Object.assign(runtime(z.id), { todayKwh: 0, todayCost: 0, emKwh: {}, heatingToday: 0 });
    }
    const door = new Set();
    for (const z of o.zones) {
      const r = runtime(z.id);
      const open = (z.windows ?? []).some((w) => ctx.states.get(w)?.state === "on");
      if (open !== r.windowOpen) ((r.windowOpen = open), (r.windowSince = open ? now : null), version++);
      if ((z.doors ?? []).some((d) => ctx.states.get(d)?.state === "on")) ((r.doorLastOpen = now), door.add(z.id));
    }
    const { run } = computePlan(o);
    for (const z of o.zones) runtime(z.id).charging = (z.emitters ?? []).some((e) => e.type === "underfloor" && run.emitters[e.id][0] >= 1 && run.cheap[0]);
    const lv = Object.fromEntries(Object.entries(run.emitters).map(([k, v]) => [k, v[0] ?? 0]));
    const state = currentState(o);
    advance(o, state, lv, outdoorAt(o, now), dtH, true);
    const price = priceAt(o, now);
    for (const src of o.sources) ((today.kwh += (run.sources[src.id]?.[0] ?? 0) * dtH), (today.cost += (run.sources[src.id]?.[0] ?? 0) * dtH * price));
    const slot = iso(stepStart(30, now));
    for (const z of o.zones) {
      const r = runtime(z.id);
      r.air = state[z.id].air + (door.has(z.id) ? -0.002 : 0);
      if (state[z.id].floor != null) r.floor = state[z.id].floor;
      if ((z.emitters ?? []).some((e) => lv[e.id] > 0)) r.heatingToday += dtH;
      for (const e of z.emitters ?? []) {
        const kwh = (lv[e.id] ?? 0) * emitterPower(e) * dtH;
        ((r.emKwh[e.id] = (r.emKwh[e.id] ?? 0) + kwh), (r.todayKwh += kwh), (r.todayCost += kwh * price));
      }
      if (r.hist.at(-1)?.t !== slot) {
        r.hist.push({ t: slot, temp: r2(operative(z, state[z.id], lv)), heating: Math.max(0, ...(z.emitters ?? []).map((e) => lv[e.id] ?? 0)) });
        r.hist = r.hist.filter((h) => Date.parse(h.t) > now - 24 * HOUR);
      }
      for (const s of z.sensors ?? []) {
        const d = sensorDefaults(s.role);
        const off = typeof s.offset === "number" ? s.offset : r.conf > 0.3 ? d.offset : 0;
        const trv = Math.max(0, ...(z.emitters ?? []).filter((e) => !FLOOR_TYPES.has(e.type)).map((e) => lv[e.id] ?? 0));
        const v = s.role === "floor_surface" && hasFloor(z) ? r.floor : s.role === "near_radiator" ? r.air + 1.0 + 1.5 * trv : r.air - off;
        if (ctx.states.has(s.entity_id)) put(s.entity_id, v.toFixed(1), {});
      }
    }
    const plan = planCache.plan;
    for (const z of o.ac) {
      const pz = plan.zones.find((x) => x.id === z.id);
      for (const s of z.sensors ?? []) if (ctx.states.has(s.entity_id)) put(s.entity_id, pz.air[0].toFixed(1), {});
      for (const e of z.emitters) if (e.power_sensor && ctx.states.has(e.power_sensor)) put(e.power_sensor, String(Math.round((plan.emitters.find((x) => x.id === e.id)?.level[0] ?? 0) * emitterPower(e) * 1000)), {});
    }
    syncEntities();
  }, 5000);
}
