// Dev-only mock of the `house` domain (house model + floor plan) for mock/server.mjs:
// GET / PUT / DELETE api/house, POST api/house/preview, POST api/house/import, POST api/house/undo, POST api/services/house/{place_device,move_device,set_plan}.
// Data: mock/house-demo.json ({ plan, derived, issues }, generated from the Rust demo plan). When `derived` is missing
// (or after an edit) a small derive() here recomputes it, so the mock never depends on the exact demo contents.
// Entity ids of the demo are remapped through ENTITY_MAP onto entities of the mock; ids still unknown are added
// (lights, contacts, motion sensors, ...) so every placed device has a state.
//
// Hooks in server.mjs: registerHouseMock({ add, setState, states, areas }) at startup and
// `houseHttp({ seg, method, body, user, res, url })` in the HTTP handler after auth.
import { readFileSync } from "node:fs";

let ctx = null; // { add, setState, states, areas }
let current = null; // { plan, derived, issues } | null
/** The plan the last PUT replaced (one undo, cleared by the next change). */
let previous = null;

// Rust demo entity ids → entities that already exist in the mock (heating mock / server.mjs). Several candidates per id:
// the first one that exists wins (the heating mock's entity ids changed over time); none → the id is added as is.
const ENTITY_MAP = {
  "climate.thermostat": ["climate.living_trv_window", "climate.living_radiator_window"],
  "climate.living_radiator_sofa": ["climate.living_trv_sofa"],
  "climate.bedroom_radiator": ["climate.bedroom_trv"],
  "switch.bathroom_floor_heating": ["switch.bathroom_mat"],
  "climate.office_floor_heating": ["climate.office_trv"],
  "climate.kids_ac": ["climate.studio_ac"],
  "sensor.living_room_temperature": ["sensor.living_sofa_temperature", "sensor.living_temperature"],
  "light.ceiling_light": ["light.living_ceiling"],
};

// Initial states for demo entities the mock does not have yet: [state, attributes]. Anything else gets a domain default.
const EXTRA = {
  "binary_sensor.hallway_motion": ["on", { friendly_name: "Hallway motion", device_class: "motion" }],
  "binary_sensor.back_door": ["off", { friendly_name: "Back door", device_class: "door" }],
  "binary_sensor.bedroom_window": ["on", { friendly_name: "Bedroom window", device_class: "window" }],
  "lock.front_door": ["locked", { friendly_name: "Front door" }],
  "light.kitchen_spots": ["on", { friendly_name: "Kitchen spots", brightness: 200, supported_color_modes: ["brightness"], color_mode: "brightness" }],
  "light.bedside": ["on", { friendly_name: "Bedside lamp", brightness: 90, supported_color_modes: ["brightness"], color_mode: "brightness" }],
  "sensor.boiler_power": ["8400", { friendly_name: "Boiler power", unit_of_measurement: "W", device_class: "power", state_class: "measurement" }],
  "climate.kids_ac": ["cool", { friendly_name: "Kids room AC", current_temperature: 21.2, temperature: 21, hvac_modes: ["off", "cool", "heat"], hvac_action: "idle" }],
};

// After registration: make the demo lively (heating in several rooms, a window open while heating, boiler running).
const LIVELY = [
  ["climate.kitchen_radiator", "heat", { hvac_action: "heating", current_temperature: 19.6, temperature: 21 }],
  ["binary_sensor.bedroom_window", "on", {}],
  ["switch.boiler", "on", {}],
];

function domainDefault(id) {
  const d = id.split(".")[0];
  const name = id.split(".")[1].replace(/_/g, " ").replace(/^./, (c) => c.toUpperCase());
  if (d === "light") return ["off", { friendly_name: name, supported_color_modes: ["onoff"], color_mode: "onoff" }];
  if (d === "binary_sensor") return ["off", { friendly_name: name, device_class: /motion|presence/.test(id) ? "motion" : /smoke/.test(id) ? "smoke" : /leak|moisture/.test(id) ? "moisture" : /door/.test(id) ? "door" : "window" }];
  if (d === "sensor" && /humid/.test(id)) return ["48", { friendly_name: name, unit_of_measurement: "%", device_class: "humidity" }];
  if (d === "sensor" && /temp/.test(id)) return ["20.5", { friendly_name: name, unit_of_measurement: "°C", device_class: "temperature" }];
  if (d === "sensor" && /power/.test(id)) return ["0", { friendly_name: name, unit_of_measurement: "W", device_class: "power" }];
  if (d === "climate") return ["heat", { friendly_name: name, current_temperature: 20, temperature: 20, hvac_modes: ["off", "heat"], hvac_action: "idle" }];
  if (d === "lock") return ["locked", { friendly_name: name }];
  if (d === "cover") return ["closed", { friendly_name: name, current_position: 0, supported_features: 15, ...(/garage/.test(id) ? { device_class: "garage" } : {}) }];
  if (d === "sensor" && /wifi|router/.test(id)) return ["42", { friendly_name: name, unit_of_measurement: "clients" }];
  if (d === "media_player") return ["playing", { friendly_name: name, device_class: "tv" }];
  if (d === "camera") return ["idle", { friendly_name: name }];
  if (d === "switch" || d === "valve") return ["off", { friendly_name: name }];
  return ["unknown", { friendly_name: name }];
}

// ---------- geometry (mirrors the hub's derive, simplified) ----------

const EPS = 1e-6;
const sub = (a, b) => [a[0] - b[0], a[1] - b[1]];
const len = (v) => Math.hypot(v[0], v[1]);
const r3 = (v) => Math.round(v * 1000) / 1000;
const r2 = (v) => Math.round(v * 100) / 100;

function polyArea(p) {
  let s = 0;
  for (let i = 0; i < p.length; i++) {
    const [x1, y1] = p[i];
    const [x2, y2] = p[(i + 1) % p.length];
    s += x1 * y2 - x2 * y1;
  }
  return s / 2;
}
function centroid(p) {
  const a = polyArea(p);
  if (Math.abs(a) < EPS) return [p.reduce((s, q) => s + q[0], 0) / p.length, p.reduce((s, q) => s + q[1], 0) / p.length];
  let cx = 0;
  let cy = 0;
  for (let i = 0; i < p.length; i++) {
    const [x1, y1] = p[i];
    const [x2, y2] = p[(i + 1) % p.length];
    const f = x1 * y2 - x2 * y1;
    cx += (x1 + x2) * f;
    cy += (y1 + y2) * f;
  }
  return [cx / (6 * a), cy / (6 * a)];
}
function inside(pt, p) {
  let c = false;
  for (let i = 0, j = p.length - 1; i < p.length; j = i++) {
    const [xi, yi] = p[i];
    const [xj, yj] = p[j];
    if (yi > pt[1] !== yj > pt[1] && pt[0] < ((xj - xi) * (pt[1] - yi)) / (yj - yi) + xi) c = !c;
  }
  return c;
}
/** Projection of pt onto segment a-b: { t (0..1), d (distance), q (point) }. */
function project(pt, a, b) {
  const ab = sub(b, a);
  const l2 = ab[0] * ab[0] + ab[1] * ab[1];
  const t = l2 < EPS ? 0 : Math.max(0, Math.min(1, ((pt[0] - a[0]) * ab[0] + (pt[1] - a[1]) * ab[1]) / l2));
  const q = [a[0] + ab[0] * t, a[1] + ab[1] * t];
  return { t, d: len(sub(pt, q)), q };
}

/** Compass the outward normal (plan coords, y down) faces, given the bearing of plan-up. */
function compassOf(n, northDeg) {
  const planBearing = (Math.atan2(n[0], -n[1]) * 180) / Math.PI; // bearing relative to plan-up
  const b = (((planBearing + northDeg) % 360) + 360) % 360;
  return ["N", "E", "S", "W"][Math.round(b / 90) % 4];
}

/** Split every room edge at the other rooms' vertices so shared walls line up, then classify. */
function wallsOf(floor, northDeg) {
  const segs = [];
  for (const room of floor.rooms) {
    const p = room.polygon;
    const ccw = polyArea(p) > 0; // y down: positive area = clockwise on screen
    for (let i = 0; i < p.length; i++) {
      const a = p[i];
      const b = p[(i + 1) % p.length];
      const cuts = [0, 1];
      for (const other of floor.rooms)
        for (const v of other.polygon) {
          const pr = project(v, a, b);
          if (pr.d < 0.01 && pr.t > 0.001 && pr.t < 0.999) cuts.push(pr.t);
        }
      cuts.sort((x, y) => x - y);
      for (let k = 0; k < cuts.length - 1; k++) {
        if (cuts[k + 1] - cuts[k] < 1e-4) continue;
        const s = [a[0] + (b[0] - a[0]) * cuts[k], a[1] + (b[1] - a[1]) * cuts[k]];
        const e = [a[0] + (b[0] - a[0]) * cuts[k + 1], a[1] + (b[1] - a[1]) * cuts[k + 1]];
        const d = sub(e, s);
        const l = len(d);
        // outward normal of this room's edge
        const n = ccw ? [d[1] / l, -d[0] / l] : [-d[1] / l, d[0] / l];
        segs.push({ a: s, b: e, room: room.id, n });
      }
    }
  }
  const key = (p) => `${p[0].toFixed(2)},${p[1].toFixed(2)}`;
  const byKey = new Map();
  const walls = [];
  for (const s of segs) {
    const k1 = `${key(s.a)}|${key(s.b)}`;
    const k2 = `${key(s.b)}|${key(s.a)}`;
    const w = byKey.get(k2) ?? byKey.get(k1);
    if (w) {
      w.rooms.push(s.room);
      w.exterior = false;
      w.orientation = null;
      continue;
    }
    const nw = { a: s.a.map(r3), b: s.b.map(r3), exterior: true, rooms: [s.room], orientation: compassOf(s.n, northDeg), normal: s.n.map(r3) };
    byKey.set(k1, nw);
    walls.push(nw);
  }
  return walls;
}

function snap(at, walls) {
  let best = null;
  for (const w of walls) {
    const pr = project(at, w.a, w.b);
    if (!best || pr.d < best.d) best = { ...pr, w };
  }
  return best;
}

function derive(plan) {
  const issues = [];
  const out = { floors: [], rooms: [], doors: [], windows: [], emitters: [], equipment: [], placements: [], adjacency: [], totals: { area_m2: 0, volume_m3: 0, window_m2: 0, ua_w_k: 0 } };
  let elevation = 0;
  for (const f of [...plan.floors].sort((a, b) => a.level - b.level)) {
    const walls = wallsOf(f, plan.north_deg ?? 0);
    const pts = f.rooms.flatMap((r) => r.polygon);
    const bbox = pts.length
      ? [Math.min(...pts.map((p) => p[0])), Math.min(...pts.map((p) => p[1])), Math.max(...pts.map((p) => p[0])), Math.max(...pts.map((p) => p[1]))]
      : [0, 0, 0, 0];
    let floorArea = 0;
    for (const r of f.rooms) {
      const area = Math.abs(polyArea(r.polygon));
      floorArea += area;
      const ceiling = r.ceiling_m ?? f.height_m;
      const ext = { N: 0, E: 0, S: 0, W: 0 };
      for (const w of walls) if (w.exterior && w.rooms[0] === r.id) ext[w.orientation] += len(sub(w.b, w.a));
      const win = { N: 0, E: 0, S: 0, W: 0 };
      const c = centroid(r.polygon);
      const room = {
        id: r.id,
        floor_id: f.id,
        name: r.name,
        area_id: r.area_id,
        area_m2: r2(area),
        volume_m3: r2(area * ceiling),
        perimeter_m: r2(r.polygon.reduce((s, p, i) => s + len(sub(r.polygon[(i + 1) % r.polygon.length], p)), 0)),
        centroid: c.map(r3),
        label_at: (inside(c, r.polygon) ? c : r.polygon[0]).map(r3),
        ceiling_m: ceiling,
        exterior_wall_m: Object.fromEntries(Object.entries(ext).map(([k, v]) => [k, r2(v)])),
        window_m2: win,
        roof_m2: 0,
        ground_m2: f.level === 0 ? r2(area) : 0,
        priors: { ua_w_k: 0, loss_per_h: 0, heat_capacity_kj_k: r2(area * ceiling * 1.2 * 1.005 * 8), solar_aperture_m2: 0, emitter_w: 0 },
      };
      out.rooms.push(room);
    }
    const roomAt = (pt) => f.rooms.find((r) => inside(pt, r.polygon))?.id ?? null;
    const opening = (o, isWindow) => {
      const s = snap(o.at, walls);
      if (!s || s.d > 0.5) {
        issues.push({ level: "warning", message: `${isWindow ? "Window" : "Door"} ${o.id} is not on a wall`, floor_id: f.id });
        return null;
      }
      const d = sub(s.w.b, s.w.a);
      const angle = (Math.atan2(d[1], d[0]) * 180) / Math.PI;
      const area = isWindow ? o.width_m * o.height_m : o.width_m * 2.0;
      return {
        id: o.id,
        floor_id: f.id,
        room_id: s.w.rooms[0],
        rooms: [...s.w.rooms],
        exterior: s.w.exterior,
        at: s.q.map(r3),
        wall: { a: s.w.a, b: s.w.b },
        angle_deg: r2(angle),
        width_m: o.width_m,
        orientation: s.w.exterior ? s.w.orientation : null,
        area_m2: r2(area),
      };
    };
    for (const d of f.doors) {
      const o = opening(d, false);
      if (o) out.doors.push(o);
    }
    for (const w of f.windows) {
      const o = opening(w, true);
      if (!o) continue;
      out.windows.push(o);
      const room = out.rooms.find((r) => r.id === o.room_id);
      if (room && o.orientation) room.window_m2[o.orientation] = r2(room.window_m2[o.orientation] + o.area_m2);
      out.totals.window_m2 += o.area_m2;
    }
    for (const e of f.emitters) {
      let at = e.at;
      let angle = 0;
      if (at) {
        const s = snap(at, walls);
        if (s && s.d < 0.6 && e.kind === "radiator") {
          const d = sub(s.w.b, s.w.a);
          angle = (Math.atan2(d[1], d[0]) * 180) / Math.PI;
        }
      } else if (e.polygon?.length) at = centroid(e.polygon);
      const coverage = e.polygon?.length ? Math.abs(polyArea(e.polygon)) : 0;
      const power = e.power_w ?? (e.w_per_m2 && coverage ? e.w_per_m2 * coverage : e.kind === "radiator" ? Math.round((e.length_m ?? 1) * 1200) : 1000);
      const room_id = e.room_id ?? (at ? roomAt(at) : null);
      out.emitters.push({ id: e.id, floor_id: f.id, room_id, kind: e.kind, at: at ? at.map(r3) : null, angle_deg: r2(angle), power_w: Math.round(power), coverage_m2: r2(coverage) });
      const room = out.rooms.find((r) => r.id === room_id);
      if (room) room.priors.emitter_w += Math.round(power);
    }
    for (const q of f.equipment ?? []) {
      const size = { hot_water_tank: [0.55, 0.55, 1.1], water_pump: [0.22, 0.18, 0.25], battery: [0.6, 0.24, 1.3], solar_panels: [q.polygon ? Math.abs(polyArea(q.polygon)) : 0, 0.05, 0.05] }[q.kind];
      out.equipment.push({ id: q.id, floor_id: f.id, kind: q.kind, room_id: roomAt(q.at), at: q.at, angle_deg: q.angle_deg ?? 0, polygon: q.polygon, width_m: size[0], depth_m: size[1], height_m: size[2] });
    }
    for (const p of plan.placements.filter((p) => p.floor_id === f.id)) {
      const room_id = roomAt([p.x, p.y]);
      const room = f.rooms.find((r) => r.id === room_id);
      const id = p.entity_id;
      const role = /floor/.test(id) ? "floor_surface" : /radiator|valve|trv/.test(id) ? "near_heat_source" : "room_air";
      out.placements.push({ entity_id: id, floor_id: f.id, room_id, area_id: room?.area_id ?? null, x: p.x, y: p.y, height_m: p.height_m, sensor_role: role });
    }
    out.floors.push({ id: f.id, level: f.level, elevation_m: r2(elevation), bbox: bbox.map(r3), area_m2: r2(floorArea), walls });
    out.totals.area_m2 += floorArea;
    elevation += f.height_m + 0.25;
  }
  for (const r of out.rooms) {
    const extM = Object.values(r.exterior_wall_m).reduce((a, b) => a + b, 0);
    const winM = Object.values(r.window_m2).reduce((a, b) => a + b, 0);
    r.priors.ua_w_k = r2(extM * r.ceiling_m * 0.35 + winM * 1.1 + r.ground_m2 * 0.25 + r.roof_m2 * 0.2);
    r.priors.loss_per_h = r2((r.priors.ua_w_k * 3.6) / Math.max(1, r.priors.heat_capacity_kj_k));
    r.priors.solar_aperture_m2 = r2((r.window_m2.S ?? 0) * 0.5 + ((r.window_m2.E ?? 0) + (r.window_m2.W ?? 0)) * 0.3);
    out.totals.volume_m3 += r.volume_m3;
    out.totals.ua_w_k += r.priors.ua_w_k;
  }
  out.totals = Object.fromEntries(Object.entries(out.totals).map(([k, v]) => [k, r2(v)]));
  return { derived: out, issues };
}

function withDerived(plan) {
  const { derived, issues } = derive(plan);
  return { plan, derived, issues };
}

// ---------- entity remap + registration ----------

function remapIds(obj) {
  let s = JSON.stringify(obj);
  for (const [from, candidates] of Object.entries(ENTITY_MAP)) {
    const to = candidates.find((c) => ctx?.states.has(c));
    if (to) s = s.split(`"${from}"`).join(`"${to}"`);
  }
  return JSON.parse(s);
}

function planEntityIds(plan) {
  const ids = new Set();
  for (const f of plan.floors) for (const o of [...f.doors, ...f.windows, ...f.emitters]) for (const id of [o.entity_id, ...(o.extra_valves ?? [])]) if (id) ids.add(id);
  for (const p of plan.placements) ids.add(p.entity_id);
  if (plan.heat_source?.entity_id) ids.add(plan.heat_source.entity_id);
  if (plan.heat_source?.power_entity) ids.add(plan.heat_source.power_entity);
  return ids;
}

function ensureEntities(h) {
  if (!ctx || !h?.plan) return;
  const areaOfRoom = new Map(h.plan.floors.flatMap((f) => f.rooms.map((r) => [r.id, r.area_id])));
  const areaOfEntity = new Map();
  for (const f of h.plan.floors) for (const o of [...f.doors, ...f.windows]) if (o.entity_id) areaOfEntity.set(o.entity_id, null);
  for (const p of h.derived?.placements ?? []) areaOfEntity.set(p.entity_id, p.area_id);
  for (const e of h.plan.floors.flatMap((f) => f.emitters)) for (const id of [e.entity_id, ...(e.extra_valves ?? [])]) if (id) areaOfEntity.set(id, areaOfRoom.get(e.room_id) ?? null);
  for (const id of planEntityIds(h.plan)) {
    if (ctx.states.has(id)) continue;
    const [state, attrs] = EXTRA[id] ?? domainDefault(id);
    ctx.add(id, state, attrs, areaOfEntity.get(id) ?? null);
  }
}

function ensureAreas(plan) {
  if (!ctx?.areas || !plan) return;
  for (const f of plan.floors)
    for (const r of f.rooms) if (r.area_id && !ctx.areas.some((a) => a.id === r.area_id)) ctx.areas.push({ id: r.area_id, name: r.name, icon: null, floor: String(f.level + 1) });
}

/** Rooms without an area get the one with their name, else a new one (like resolve_areas in the hub). */
function nameAreas(plan) {
  for (const f of plan.floors)
    for (const r of f.rooms) {
      if (r.area_id) continue;
      const known = ctx?.areas?.find((a) => a.name.toLowerCase() === r.name.toLowerCase());
      r.area_id = known?.id ?? r.name.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "_");
    }
}

function loadDemo() {
  try {
    const raw = JSON.parse(readFileSync(new URL("./house-demo.json", import.meta.url), "utf8"));
    const data = remapIds(raw);
    if (!data.plan) return null;
    // Re-derive when the file has no derived part; otherwise trust it (it comes from the hub's own derive).
    return data.derived ? { plan: data.plan, derived: data.derived, issues: data.issues ?? [] } : withDerived(data.plan);
  } catch (e) {
    console.warn("[mock] house-demo.json not loaded:", e.message);
    return null;
  }
}

// ---------- HTTP ----------

function sendJson(res, status, body) {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(body));
}
const empty = () => ({ plan: null, derived: null, issues: [] });

function previewOf(plan) {
  const h = withDerived(plan);
  const areas = {};
  for (const f of plan.floors)
    for (const r of f.rooms) {
      const area_id = r.area_id ?? r.name.toLowerCase().replace(/\W+/g, "_");
      areas[r.id] = { area_id, name: ctx?.areas?.find((a) => a.id === area_id)?.name ?? r.name, created: !ctx?.areas?.some((a) => a.id === area_id) };
    }
  return { ...h, areas, needs_scale: null, notes: "" };
}

function scalePlan(plan, k) {
  const s = (p) => [r3(p[0] * k), r3(p[1] * k)];
  return {
    ...plan,
    floors: plan.floors.map((f) => ({
      ...f,
      rooms: f.rooms.map((r) => ({ ...r, polygon: r.polygon.map(s) })),
      doors: f.doors.map((d) => ({ ...d, at: s(d.at), width_m: r2(d.width_m * k) })),
      windows: f.windows.map((w) => ({ ...w, at: s(w.at), width_m: r2(w.width_m * k) })),
      stairs: f.stairs.map((st) => ({ ...st, polygon: st.polygon.map(s) })),
      emitters: f.emitters.map((e) => ({ ...e, at: e.at ? s(e.at) : null, polygon: e.polygon ? e.polygon.map(s) : null, length_m: e.length_m ? r2(e.length_m * k) : null })),
    })),
    placements: plan.placements.map((p) => ({ ...p, x: r3(p.x * k), y: r3(p.y * k) })),
    heat_source: plan.heat_source ? { ...plan.heat_source, at: s(plan.heat_source.at) } : null,
  };
}

function houseService(svc, b) {
  if (svc === "set_plan") {
    // the hand editor (PlanEditor.tsx) saves the whole plan; the hub validates it (the mock trusts it)
    if (!b.plan?.floors) throw Object.assign(new Error("plan is required"), { status: 400 });
    nameAreas(b.plan);
    current = withDerived(b.plan);
    ensureAreas(current.plan);
    ensureEntities(current);
    previous = null;
    return;
  }
  if (!current?.plan) throw Object.assign(new Error("No house plan yet"), { status: 400 });
  const plan = current.plan;
  const id = String(b.entity_id ?? "");
  if (!id) throw Object.assign(new Error("entity_id is required"), { status: 400 });
  const x = Number(b.x);
  const y = Number(b.y);
  if (!Number.isFinite(x) || !Number.isFinite(y)) throw Object.assign(new Error("x and y are required"), { status: 400 });
  if (svc === "place_device") {
    const floor_id = String(b.floor_id ?? plan.floors[0]?.id);
    if (!plan.floors.some((f) => f.id === floor_id)) throw Object.assign(new Error(`unknown floor ${floor_id}`), { status: 400 });
    const height_m = Number.isFinite(Number(b.height_m)) ? Number(b.height_m) : 1.5;
    plan.placements = plan.placements.filter((p) => p.entity_id !== id);
    plan.placements.push({ entity_id: id, floor_id, x: r3(x), y: r3(y), height_m });
  } else if (svc === "move_device") {
    const p = plan.placements.find((q) => q.entity_id === id);
    if (!p) throw Object.assign(new Error(`${id} is not placed`), { status: 400 });
    p.x = r3(x);
    p.y = r3(y);
    if (b.floor_id) p.floor_id = String(b.floor_id);
  } else throw Object.assign(new Error(`house.${svc} is not supported by the mock`), { status: 400 });
  current = withDerived(plan);
  ensureEntities(current);
  previous = null;
}

/** Handles api/house* and api/services/house/*; returns true when it answered. Call after authentication. */
export async function houseHttp({ seg, method, body, user, res }) {
  try {
    if (seg[0] === "house") {
      if (!seg[1]) {
        if (method === "GET") return (sendJson(res, 200, { ...(current ?? empty()), can_undo: !!previous }), true);
        if (!user?.is_admin) return (sendJson(res, 403, { error: "forbidden", message: "admin only" }), true);
        if (method === "PUT") {
          if (!body?.plan) return (sendJson(res, 400, { error: "invalid", message: "plan is required" }), true);
          const old = current?.plan ? structuredClone(current.plan) : null;
          // the hub carries devices over by room name; the mock keeps the ones the new plan doesn't place
          const carried = { kept: [], unplaced: [] };
          for (const p of old?.placements ?? []) {
            if (body.plan.placements.some((q) => q.entity_id === p.entity_id)) carried.kept.push(p.entity_id);
            else carried.unplaced.push(p.entity_id);
          }
          current = withDerived(body.plan);
          ensureAreas(current.plan);
          ensureEntities(current);
          previous = old;
          return (sendJson(res, 200, { ...current, can_undo: !!previous, carried }), true);
        }
        if (method === "DELETE") {
          current = null;
          previous = null;
          return (sendJson(res, 200, empty()), true);
        }
      }
      if (seg[1] === "preview" && method === "POST") {
        if (!body?.plan) return (sendJson(res, 400, { error: "invalid", message: "plan is required" }), true);
        const plan = body.scale ? scalePlan(body.plan, Number(body.scale)) : body.plan;
        return (sendJson(res, 200, previewOf(plan)), true);
      }
      if (seg[1] === "undo" && method === "POST") {
        if (!user?.is_admin) return (sendJson(res, 403, { error: "forbidden", message: "admin only" }), true);
        if (!previous) return (sendJson(res, 409, { error: "conflict", message: "nothing to undo: the plan was not replaced since the last change" }), true);
        current = withDerived(previous);
        previous = null;
        return (sendJson(res, 200, { ...current, can_undo: false }), true);
      }
      if (seg[1] === "import" && method === "POST") {
        const demo = loadDemo();
        if (!demo) return (sendJson(res, 422, { error: "import_failed", message: "The mock has no demo plan to return" }), true);
        const p = previewOf(demo.plan);
        if (current?.plan) {
          const ids = new Set(demo.plan.placements.map((q) => q.entity_id));
          const all = current.plan.placements.map((q) => q.entity_id);
          p.replaces = { kept: all.filter((e) => ids.has(e)), unplaced: all.filter((e) => !ids.has(e)) };
        }
        p.notes = `Mock import of a ${body?.format ?? "file"}: returning the demo house (${demo.plan.floors.length} floors, ${p.derived.rooms.length} rooms).`;
        return (sendJson(res, 200, p), true);
      }
      return (sendJson(res, 404, { error: "not_found", message: "Not found" }), true);
    }
    if (seg[0] !== "services" || seg[1] !== "house" || method !== "POST") return false;
    if (["check", "fix", "check_settings"].includes(seg[2])) return false; // house check: mock/server.mjs
    houseService(seg[2], body ?? {});
    sendJson(res, 200, { changed_states: [], response: null });
  } catch (e) {
    sendJson(res, e.status ?? 500, { error: "service_error", message: e.message });
  }
  return true;
}

// ---------- setup ----------

/** The saved plan (for the heating mock). */
export const housePlan = () => current?.plan ?? null;

export function registerHouseMock(shared) {
  ctx = shared;
  if (process.env.MOCK_HOUSE === "0") return;
  current = loadDemo();
  if (!current) return;
  ensureAreas(current.plan);
  ensureEntities(current);
  for (const [id, state, attrs] of LIVELY) if (ctx.states.has(id)) ctx.setState(id, state, attrs);
}

/** For generating a provisional house-demo.json: `node -e "import('./mock/house.mjs').then(m => m.deriveForFile())"`. */
export function deriveForFile(plan) {
  return withDerived(plan);
}
