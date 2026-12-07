// Dev-only Zigbee2MQTT mock for mock/server.mjs: a bridge + 5 devices, `GET api/zigbee2mqtt`,
// `POST api/zigbee2mqtt/networkmap`, `POST api/services/zigbee2mqtt/*`, the `zigbee2mqtt_updated` /
// `zigbee2mqtt_event` WebSocket events and matching entities. Contract: the backend's zigbee2mqtt API.
//
// Hooks in server.mjs: registerZigbeeMock({...}) once at startup, `zigbeeHttp(...)` in the HTTP handler (after auth)
// and `zigbeeWs(socketState, msg)` for every authenticated WebSocket message (tracks subscribe/unsubscribe_events).

const iso = (msAgo = 0) => new Date(Date.now() - msAgo).toISOString();
const MIN = 60_000;

let ctx = null; // { integrations, add, setState, states, sockets }

const bridge = {
  base_topic: "zigbee2mqtt",
  state: "online",
  version: "2.1.3",
  commit: "a1b2c3d",
  coordinator: { type: "EmberZNet", ieee_address: "0x00124b0012345678", revision: "7.4.1 [GA]" },
  network: { channel: 15, pan_id: 6754, extended_pan_id: "0xdddddddddddddddd" },
  log_level: "info",
  permit_join: false,
  permit_join_end: null,
  restart_required: false,
  frontend_url: "http://192.168.1.20:8080",
};

const dev = (o) => ({
  network_address: Math.floor(Math.random() * 65000) + 1,
  software_build_id: null,
  date_code: null,
  supported: true,
  disabled: false,
  interview_state: "SUCCESSFUL",
  lqi: null,
  battery: null,
  last_seen: iso(),
  availability: "online",
  update: null,
  device_id: `mqtt_zigbee2mqtt_${o.ieee_address}`,
  frontend_url: `${bridge.frontend_url}/#/device/${o.ieee_address}/info`,
  triggers: [],
  ...o,
});

let devices = [
  dev({
    ieee_address: "0x000b57fffe1a2b3c",
    friendly_name: "Living room bulb",
    type: "Router",
    model: "LED1836G9",
    vendor: "IKEA",
    description: "TRADFRI bulb E27 806 lumen, dimmable, warm white",
    model_id: "TRADFRI bulb E27 WW 806lm",
    manufacturer: "IKEA of Sweden",
    power_source: "Mains (single phase)",
    software_build_id: "2.3.087",
    date_code: "20200319",
    lqi: 168,
    last_seen: iso(0.5 * MIN),
    update: { state: "available", installed_version: 16777241, latest_version: 16777250, progress: null, remaining: null },
  }),
  dev({
    ieee_address: "0xa4c138d2e4f5a6b7",
    friendly_name: "Desk plug",
    type: "Router",
    model: "TS011F_plug_1",
    vendor: "Tuya",
    description: "Smart plug (with power monitoring)",
    model_id: "TS011F",
    manufacturer: "_TZ3000_mraovvmm",
    power_source: "Mains (single phase)",
    date_code: "",
    lqi: 142,
    last_seen: iso(1.2 * MIN),
    update: { state: "idle", installed_version: 192, latest_version: 192, progress: null, remaining: null },
  }),
  dev({
    ieee_address: "0x00158d0001a2b3c4",
    friendly_name: "Hallway motion",
    type: "EndDevice",
    model: "RTCGQ11LM",
    vendor: "Aqara",
    description: "Motion sensor",
    model_id: "lumi.sensor_motion.aq2",
    manufacturer: "LUMI",
    power_source: "Battery",
    software_build_id: "3000-0001",
    date_code: "20191205",
    lqi: 87,
    battery: 91,
    last_seen: iso(3 * MIN),
  }),
  dev({
    ieee_address: "0x00158d0004c5d6e7",
    friendly_name: "Front door contact",
    type: "EndDevice",
    model: "MCCGQ11LM",
    vendor: "Aqara",
    description: "Door and window sensor",
    model_id: "lumi.sensor_magnet.aq2",
    manufacturer: "LUMI",
    power_source: "Battery",
    lqi: 54,
    battery: 17,
    last_seen: iso(42 * MIN),
  }),
  dev({
    ieee_address: "0x0017880109f8e7d6",
    friendly_name: "Hue dimmer",
    type: "EndDevice",
    model: "324131092621",
    vendor: "Philips",
    description: "Hue dimmer switch",
    model_id: "RWL021",
    manufacturer: "Philips",
    power_source: "Battery",
    software_build_id: "6.1.1.28573",
    lqi: 112,
    battery: 64,
    last_seen: iso(2 * 3600_000),
    availability: "offline",
    triggers: ["on_press", "off_press", "up_press", "down_press", "on_hold", "off_hold"].map((subtype) => ({ type: "action", subtype })),
  }),
];

/** Devices that join while pairing (one per permit_join). */
const JOINERS = [
  { model: "WSDCGQ11LM", vendor: "Aqara", description: "Temperature, humidity and pressure sensor", model_id: "lumi.weather", manufacturer: "LUMI", type: "EndDevice", power_source: "Battery", battery: 100 },
  { model: "E1743", vendor: "IKEA", description: "TRADFRI ON/OFF switch", model_id: "TRADFRI on/off switch", manufacturer: "IKEA of Sweden", type: "EndDevice", power_source: "Battery", battery: 87 },
  { model: "SNZB-02", vendor: "SONOFF", description: "Temperature and humidity sensor", model_id: "TH01", manufacturer: "eWeLink", type: "EndDevice", power_source: "Battery", battery: 95 },
];
let joinCount = 0;
const events = [];
const timers = new Set();
const later = (ms, fn) => {
  const t = setTimeout(() => {
    timers.delete(t);
    fn();
  }, ms);
  timers.add(t);
  return t;
};
let permitTimer = null;
let joinTimers = [];

const configured = () => !!ctx?.integrations.find((i) => i.domain === "zigbee2mqtt")?.entries.length;

// ---------- websocket events ----------

/** Track subscribe/unsubscribe_events per socket (the server still sends its own result reply). */
export function zigbeeWs(s, msg) {
  if (msg.type === "subscribe_events") {
    if (!s.zSubs) s.zSubs = new Map();
    s.zSubs.set(msg.id, msg.event_type);
  } else if (msg.type === "unsubscribe_events") s.zSubs?.delete(msg.subscription);
}

function fire(event_type, data) {
  const event = { event_type, data, time_fired: iso(), origin: "LOCAL", context: { id: String(Date.now()), user_id: null, parent_id: null } };
  for (const s of ctx?.sockets ?? []) {
    if (!s.authed || !s.zSubs) continue;
    for (const [id, t] of s.zSubs) if (t === event_type || t === undefined) s.ws.send(JSON.stringify({ id, type: "event", event }));
  }
}

let updTimer = null;
function updated() {
  if (updTimer) return;
  updTimer = setTimeout(() => {
    updTimer = null;
    fire("zigbee2mqtt_updated", {});
  }, 300);
}

function bridgeEvent(type, data) {
  events.unshift({ time: iso(), type, data });
  events.length = Math.min(events.length, 50);
  fire("zigbee2mqtt_event", { type, data });
}

function syncPermitEntity() {
  ctx?.setState("switch.zigbee2mqtt_permit_join", bridge.permit_join ? "on" : "off", {
    permit_join_end: bridge.permit_join_end,
    ends_at: bridge.permit_join_end ? new Date(bridge.permit_join_end).toISOString() : null,
  });
}

// ---------- services ----------

class Z2mError extends Error {
  constructor(message, status = 400) {
    super(message);
    this.status = status;
  }
}

function find(ref) {
  const d = devices.find((x) => x.friendly_name === ref || x.ieee_address === ref);
  if (!d) throw new Z2mError(`Device '${ref}' does not exist`);
  return d;
}

function setPermit(duration) {
  for (const t of joinTimers) clearTimeout(t);
  joinTimers = [];
  if (permitTimer) clearTimeout(permitTimer);
  permitTimer = null;
  if (duration <= 0) {
    bridge.permit_join = false;
    bridge.permit_join_end = null;
  } else {
    bridge.permit_join = true;
    bridge.permit_join_end = Date.now() + duration * 1000;
    permitTimer = later(duration * 1000, () => {
      bridge.permit_join = false;
      bridge.permit_join_end = null;
      syncPermitEntity();
      updated();
    });
    if (joinCount < JOINERS.length) scheduleJoin();
  }
  syncPermitEntity();
  updated();
}

function scheduleJoin() {
  const spec = JOINERS[joinCount++];
  const ieee = `0x00158d0007${(0x7a0000 + joinCount * 4099).toString(16).padStart(6, "0")}`;
  joinTimers.push(
    later(5000, () => {
      devices.push(dev({ ieee_address: ieee, friendly_name: ieee, type: spec.type, model: null, vendor: null, description: null, model_id: null, manufacturer: null, power_source: spec.power_source, interview_state: "IN_PROGRESS", lqi: 120, battery: null, supported: false, update: null }));
      bridgeEvent("device_joined", { friendly_name: ieee, ieee_address: ieee });
      updated();
    }),
    later(6500, () => {
      bridgeEvent("device_interview", { friendly_name: ieee, ieee_address: ieee, status: "started" });
    }),
    later(10_000, () => {
      const d = devices.find((x) => x.ieee_address === ieee);
      if (d) Object.assign(d, { ...spec, interview_state: "SUCCESSFUL", supported: true, last_seen: iso() });
      bridgeEvent("device_interview", {
        friendly_name: ieee,
        ieee_address: ieee,
        status: "successful",
        supported: true,
        definition: { model: spec.model, vendor: spec.vendor, description: spec.description },
      });
      updated();
    }),
  );
}

function otaProgress(d) {
  d.update = { ...d.update, state: "updating", progress: 0, remaining: 300 };
  updated();
  const step = () =>
    later(1500, () => {
      if (!devices.includes(d)) return;
      const p = Math.min(100, (d.update.progress ?? 0) + 12.5);
      if (p >= 100) {
        d.update = { state: "idle", installed_version: d.update.latest_version, latest_version: d.update.latest_version, progress: null, remaining: null };
      } else {
        d.update = { ...d.update, progress: p, remaining: Math.round(((100 - p) / 100) * 300) };
        step();
      }
      updated();
    });
  step();
}

async function service(name, body) {
  if (!configured()) throw new Z2mError("Zigbee2MQTT is not set up");
  switch (name) {
    case "permit_join": {
      const duration = Math.max(0, Math.min(254, Number(body.duration ?? 254)));
      setPermit(duration);
      return null;
    }
    case "rename": {
      const d = find(body.device);
      const nn = String(body.name ?? "").trim();
      if (!nn) throw new Z2mError("Name is required");
      if (devices.some((x) => x !== d && x.friendly_name === nn)) throw new Z2mError(`friendly_name '${nn}' is already in use`);
      d.friendly_name = nn;
      updated();
      return null;
    }
    case "remove": {
      const d = find(body.device);
      if (!body.force && d.availability === "offline") {
        throw new Z2mError(`Failed to remove device '${d.friendly_name}' (Error: AREQ - ZDO - mgmtLeaveRsp after 10000ms). Use force=true to remove it anyway.`);
      }
      devices = devices.filter((x) => x !== d);
      bridgeEvent("device_leave", { friendly_name: d.friendly_name, ieee_address: d.ieee_address });
      updated();
      return null;
    }
    case "reconfigure":
    case "interview": {
      const d = find(body.device);
      if (d.availability === "offline") throw new Z2mError(`Failed to ${name} '${d.friendly_name}': device did not respond (timeout)`);
      await new Promise((r) => setTimeout(r, 1200));
      return null;
    }
    case "ota_check": {
      const d = find(body.device);
      if (d.type === "EndDevice" && d.availability === "offline") throw new Z2mError(`Device '${d.friendly_name}' did not respond to OTA request`);
      await new Promise((r) => setTimeout(r, 800));
      const available = d.update?.state === "available";
      return { id: d.friendly_name, update_available: available };
    }
    case "ota_update": {
      const d = find(body.device);
      if (d.update?.state !== "available") throw new Z2mError(`Update or check for update already in progress / no update available for '${d.friendly_name}'`);
      otaProgress(d);
      return { id: d.friendly_name, from: { software_build_id: d.software_build_id }, to: null };
    }
    case "networkmap":
      return networkMap();
    default:
      return {};
  }
}

function networkMap() {
  const C = bridge.coordinator.ieee_address;
  const nodes = [
    { ieeeAddr: C, friendlyName: "Coordinator", type: "Coordinator", networkAddress: 0, lastSeen: null },
    ...devices.map((d) => ({ ieeeAddr: d.ieee_address, friendlyName: d.friendly_name, type: d.type, networkAddress: d.network_address, lastSeen: Date.parse(d.last_seen ?? "") || null })),
  ];
  const nwk = (ieee) => nodes.find((n) => n.ieeeAddr === ieee)?.networkAddress ?? 0;
  const link = (src, dst, lqi, depth, relationship) => ({
    source: { ieeeAddr: src, networkAddress: nwk(src) },
    target: { ieeeAddr: dst, networkAddress: nwk(dst) },
    sourceIeeeAddr: src,
    targetIeeeAddr: dst,
    lqi,
    depth,
    relationship,
  });
  const routers = devices.filter((d) => d.type === "Router");
  const links = [];
  for (const r of routers) links.push(link(r.ieee_address, C, r.lqi ?? 150, 1, 1));
  if (routers.length > 1) links.push(link(routers[0].ieee_address, routers[1].ieee_address, 96, 2, 2));
  devices
    .filter((d) => d.type !== "Router")
    .forEach((d, i) => {
      // Alternate end devices between the coordinator and the routers.
      const parent = i % 3 === 0 || !routers.length ? C : routers[i % routers.length].ieee_address;
      links.push(link(d.ieee_address, parent, d.lqi ?? 100, parent === C ? 1 : 2, 1));
    });
  return { nodes, links };
}

// ---------- http ----------

function sendJson(res, status, body) {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(body));
}

/** Handles zigbee2mqtt REST + services; returns true when it answered. Call after authentication. */
export async function zigbeeHttp({ seg, method, body, user, res }) {
  const isZ = seg[0] === "zigbee2mqtt" || (seg[0] === "services" && seg[1] === "zigbee2mqtt");
  if (!isZ) return false;
  if (!user?.is_admin) {
    sendJson(res, 403, { error: "forbidden", message: "admin only" });
    return true;
  }
  try {
    if (seg[0] === "zigbee2mqtt" && !seg[1] && method === "GET") {
      if (!configured()) sendJson(res, 200, { configured: false, bridge: null, devices: [], events: [] });
      else sendJson(res, 200, { configured: true, mqtt_connected: true, bridge, devices, events });
      return true;
    }
    if (seg[0] === "zigbee2mqtt" && seg[1] === "networkmap" && method === "POST") {
      if (!configured()) throw new Z2mError("Zigbee2MQTT is not set up");
      await new Promise((r) => setTimeout(r, 1500));
      sendJson(res, 200, networkMap());
      return true;
    }
    if (seg[0] === "services" && method === "POST") {
      const response = await service(seg[2], body ?? {});
      sendJson(res, 200, { changed_states: [], response });
      return true;
    }
    sendJson(res, 404, { error: "not_found", message: "Not found" });
  } catch (e) {
    sendJson(res, e.status ?? 500, { error: "service_error", message: e.message });
  }
  return true;
}

// ---------- setup ----------

export function registerZigbeeMock(shared) {
  ctx = shared;
  const { integrations, add } = ctx;
  if (!integrations.some((i) => i.domain === "zigbee2mqtt")) {
    integrations.push({
      domain: "zigbee2mqtt",
      name: "Zigbee2MQTT",
      description: "Zigbee devices through a Zigbee2MQTT bridge (requires MQTT).",
      kind: "builtin",
      configured: true,
      config_schema: {
        type: "object",
        properties: {
          base_topic: { type: "string", title: "Base topic (empty = auto-detect)", default: "zigbee2mqtt" },
          frontend_url: { type: "string", title: "Zigbee2MQTT frontend URL", description: "e.g. http://192.168.1.20:8080" },
          request_timeout: { type: "integer", title: "Request timeout (seconds)", default: 10, minimum: 1, maximum: 120 },
        },
      },
      entries:
        process.env.MOCK_Z2M === "0"
          ? []
          : [{ entry_id: "z2m1", domain: "zigbee2mqtt", title: "Zigbee2MQTT", options: { base_topic: "zigbee2mqtt", frontend_url: bridge.frontend_url, request_timeout: 10 }, state: "loaded" }],
    });
  }
  // Bridge health entities.
  add("sensor.zigbee2mqtt_bridge_state", "online", { friendly_name: "Zigbee2MQTT bridge state", icon: "mdi:router-wireless" });
  add("sensor.zigbee2mqtt_coordinator", bridge.coordinator.type, {
    friendly_name: "Zigbee2MQTT coordinator",
    ieee_address: bridge.coordinator.ieee_address,
    revision: bridge.coordinator.revision,
    channel: bridge.network.channel,
    pan_id: bridge.network.pan_id,
  });
  add("sensor.zigbee2mqtt_version", bridge.version, { friendly_name: "Zigbee2MQTT version", commit: bridge.commit });
  add("switch.zigbee2mqtt_permit_join", "off", { friendly_name: "Zigbee2MQTT permit join", permit_join_end: null, ends_at: null });
  // Device entities.
  add("light.living_room_bulb", "on", { friendly_name: "Living room bulb", supported_color_modes: ["brightness"], color_mode: "brightness", brightness: 180 }, "living_room");
  add("switch.desk_plug", "on", { friendly_name: "Desk plug" }, "office");
  add("sensor.desk_plug_power", "38.4", { friendly_name: "Desk plug power", unit_of_measurement: "W", device_class: "power", state_class: "measurement" }, "office");
  add("sensor.desk_plug_energy", "12.73", { friendly_name: "Desk plug energy", unit_of_measurement: "kWh", device_class: "energy", state_class: "total_increasing" }, "office");
  add("binary_sensor.hallway_motion_occupancy", "off", { friendly_name: "Hallway motion occupancy", device_class: "occupancy" });
  add("sensor.hallway_motion_battery", "91", { friendly_name: "Hallway motion battery", unit_of_measurement: "%", device_class: "battery" });
  add("sensor.hallway_motion_illuminance", "112", { friendly_name: "Hallway motion illuminance", unit_of_measurement: "lx", device_class: "illuminance" });
  add("binary_sensor.front_door_contact", "off", { friendly_name: "Front door contact", device_class: "door" });
  add("sensor.front_door_contact_battery", "17", { friendly_name: "Front door contact battery", unit_of_measurement: "%", device_class: "battery" });
  add("sensor.hue_dimmer_battery", "64", { friendly_name: "Hue dimmer battery", unit_of_measurement: "%", device_class: "battery" });
  add("event.hue_dimmer_action", "unknown", { friendly_name: "Hue dimmer action", event_types: ["on_press", "off_press", "up_press", "down_press", "on_hold", "off_hold"], event_type: null });

  // Background: LQI / power jitter and occasional motion.
  setInterval(() => {
    if (!configured()) return;
    for (const d of devices) {
      if (d.availability === "offline" || d.lqi === null) continue;
      d.lqi = Math.max(10, Math.min(255, Math.round(d.lqi + (Math.random() - 0.5) * 12)));
      if (Math.random() < 0.5) d.last_seen = iso();
    }
    const p = ctx.states.get("sensor.desk_plug_power");
    if (p) ctx.setState("sensor.desk_plug_power", (Math.max(0, Number(p.state) + (Math.random() - 0.5) * 6)).toFixed(1));
    if (Math.random() < 0.25) {
      const m = ctx.states.get("binary_sensor.hallway_motion_occupancy");
      ctx.setState("binary_sensor.hallway_motion_occupancy", m?.state === "on" ? "off" : "on");
    }
    updated();
  }, 15_000);
}
