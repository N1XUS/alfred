// Dev-only Z-Wave JS + Matter mock for mock/server.mjs: one entry each, sample nodes, the panel APIs
// (`GET/POST api/zwave_js/{entry}[/{action}]`, `GET/POST api/matter/{entry}[/{action}]`) with a scripted
// inclusion flow (S2: grant → DSK PIN → added), exclusion, config parameters, commissioning and share.
// Contract: crates/alfred/src/integrations/{zwave_js,matter}/mod.rs `panel()`.
//
// Hooks in server.mjs: registerZwaveMatterMock({ integrations, add }) once at startup and
// `zwaveMatterHttp(...)` in the HTTP handler (after auth).

const json = (res, status, body) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(body));
};
const fail = (res, status, message, code = "error") => json(res, status, { error: { code, message } });
const iso = (msAgo = 0) => new Date(Date.now() - msAgo).toISOString();

// ---------------------------------------------------------------- Z-Wave

const znode = (o) => ({
  user_name: "",
  location: "",
  manufacturer: "",
  product: "",
  product_label: "",
  firmware_version: "",
  status: "alive",
  ready: true,
  interview_stage: "Complete",
  security: "S2 Authenticated",
  is_controller: false,
  is_listening: true,
  is_routing: true,
  device_class: null,
  entities: [],
  ...o,
  name: o.user_name || o.name,
  device_id: o.is_controller ? null : `zwave_js_3245146787_${o.node_id}`,
});

const zw = {
  entry_id: "zw1",
  url: "ws://192.168.1.20:3000",
  connected: true,
  error: null,
  server: { server_version: "1.40.2", driver_version: "14.3.7", schema: 35 },
  controller: { home_id: "c16b3ba3", own_node_id: 1, sdk_version: "7.21.4", firmware_version: "7.21.4", rf_region: 1, supports_smart_start: true },
  inclusion: { state: "idle" },
  heal: { active: false, progress: {} },
  nodes: [
    znode({ node_id: 1, name: "Zooz ZST39 LR", manufacturer: "Zooz", product_label: "ZST39 LR", firmware_version: "1.30", is_controller: true, security: null, device_class: "Static Controller" }),
    znode({ node_id: 5, name: "Kitchen dimmer", user_name: "Kitchen dimmer", location: "Kitchen", manufacturer: "Fibargroup", product_label: "FGD212", product: "Dimmer 2", firmware_version: "3.5", device_class: "Multilevel Switch", entities: ["light.kitchen_dimmer", "sensor.kitchen_dimmer_power", "sensor.kitchen_dimmer_energy"] }),
    znode({ node_id: 7, name: "Hallway multisensor", user_name: "Hallway multisensor", manufacturer: "AEON Labs", product_label: "ZW100", product: "MultiSensor 6", firmware_version: "1.13", status: "asleep", is_listening: false, is_routing: false, security: "None", device_class: "Notification Sensor", entities: ["binary_sensor.hallway_multisensor_motion", "sensor.hallway_multisensor_temperature", "sensor.hallway_multisensor_battery"] }),
    znode({ node_id: 9, name: "Front door lock", user_name: "Front door lock", manufacturer: "Yale", product_label: "YRD256", product: "Assure Lock SL", firmware_version: "1.1", is_routing: false, security: "S2 Access Control", device_class: "Entry Control", entities: ["lock.front_door_lock"] }),
    znode({ node_id: 16, name: "Bedroom shutter", user_name: "Bedroom shutter", manufacturer: "Fibargroup", product_label: "FGR223", product: "Roller Shutter 3", firmware_version: "5.1", status: "dead", device_class: "Multilevel Switch", entities: ["cover.bedroom_shutter"] }),
    znode({ node_id: 21, name: "Node 21", manufacturer: "Zooz", product_label: "ZEN71", product: "On/Off Switch", ready: false, interview_stage: "CommandClasses", security: "S2 Unauthenticated", device_class: "Binary Switch" }),
  ],
};

const zconfig = {
  5: [
    { key: "112-0-1", parameter: 1, bitmask: null, label: "Minimum brightness level", description: "Set automatically during calibration", type: "number", value: 1, min: 1, max: 98, default: 1, unit: "%", writeable: true, readable: true, states: [], allow_manual_entry: true },
    { key: "112-0-2", parameter: 2, bitmask: null, label: "Maximum brightness level", description: null, type: "number", value: 99, min: 2, max: 99, default: 99, unit: "%", writeable: true, readable: true, states: [], allow_manual_entry: true },
    { key: "112-0-9", parameter: 9, bitmask: null, label: "State after power failure", description: null, type: "number", value: 1, min: 0, max: 1, default: 1, unit: null, writeable: true, readable: true, states: [{ value: 0, label: "Off" }, { value: 1, label: "Previous state" }], allow_manual_entry: false },
    { key: "112-0-20", parameter: 20, bitmask: null, label: "Switch type", description: null, type: "number", value: 0, min: 0, max: 2, default: 0, unit: null, writeable: true, readable: true, states: [{ value: 0, label: "Momentary" }, { value: 1, label: "Toggle (on/off)" }, { value: 2, label: "Roller blind" }], allow_manual_entry: false },
  ],
  7: [
    { key: "112-0-3", parameter: 3, bitmask: null, label: "PIR timeout", description: "Seconds without motion before reporting no motion", type: "number", value: 240, min: 10, max: 3600, default: 240, unit: "seconds", writeable: true, readable: true, states: [], allow_manual_entry: true },
    { key: "112-0-4", parameter: 4, bitmask: null, label: "PIR sensitivity", description: null, type: "number", value: 5, min: 0, max: 5, default: 5, unit: null, writeable: true, readable: true, states: [{ value: 0, label: "Disabled" }, { value: 5, label: "Highest" }], allow_manual_entry: true },
  ],
};

let inclusionTimers = [];
function setInclusion(st) {
  zw.inclusion = st;
}
function clearTimers() {
  inclusionTimers.forEach(clearTimeout);
  inclusionTimers = [];
}
function later(ms, fn) {
  inclusionTimers.push(setTimeout(fn, ms));
}

async function zwaveAction(action, body, res) {
  const nodeById = (id) => zw.nodes.find((n) => n.node_id === Number(id));
  switch (action) {
    case "":
    case "status":
      return json(res, 200, zw);
    case "begin_inclusion": {
      clearTimers();
      const strategy = body.strategy ?? "default";
      setInclusion({ state: "including", strategy });
      // Scripted device: found after 4 s; S2 asks for classes, DSK, then added.
      later(4000, () => setInclusion({ state: "node_found", node_id: null }));
      later(5500, () => {
        if (strategy === "insecure" || strategy === "s0") {
          const id = 30;
          zw.nodes.push(znode({ node_id: id, name: `Node ${id}`, ready: false, interview_stage: "ProtocolInfo", security: strategy === "s0" ? "S0 Legacy" : "None" }));
          setInclusion({ state: "added", node_id: id, low_security: false, low_security_reason: null });
        } else setInclusion({ state: "grant_security_classes", requested: [1, 0], client_side_auth: false });
      });
      return json(res, 200, zw.inclusion);
    }
    case "stop_inclusion":
    case "stop_exclusion":
      clearTimers();
      setInclusion({ state: "idle" });
      return json(res, 200, zw.inclusion);
    case "grant_security_classes":
      if (zw.inclusion.state !== "grant_security_classes") return fail(res, 400, "no security class request is pending");
      setInclusion({ state: "securing" });
      later(800, () => setInclusion((body.security_classes ?? []).some((c) => c === 1 || c === 2) ? { state: "validate_dsk", dsk: "_____-32056-63048-01743-40227-52312-10391-43842" } : finishAdd("S2 Unauthenticated")));
      return json(res, 200, zw.inclusion);
    case "validate_dsk":
      if (zw.inclusion.state !== "validate_dsk") return fail(res, 400, "no DSK request is pending");
      if (!/^\d{5}$/.test(String(body.pin ?? ""))) return fail(res, 400, "the PIN must be the 5 underlined DSK digits");
      setInclusion({ state: "securing" });
      later(1500, () => setInclusion(finishAdd("S2 Authenticated")));
      return json(res, 200, zw.inclusion);
    case "reset_inclusion":
      if (!["including", "node_found", "grant_security_classes", "validate_dsk", "securing", "excluding"].includes(zw.inclusion.state)) setInclusion({ state: "idle" });
      return json(res, 200, zw.inclusion);
    case "begin_exclusion":
      clearTimers();
      setInclusion({ state: "excluding" });
      later(5000, () => {
        const victim = zw.nodes.find((n) => n.node_id >= 30) ?? zw.nodes.find((n) => n.node_id === 21);
        if (victim) zw.nodes = zw.nodes.filter((n) => n !== victim);
        setInclusion({ state: "removed", node_id: victim?.node_id ?? 0 });
      });
      return json(res, 200, zw.inclusion);
    case "heal_network":
      zw.heal = { active: true, progress: Object.fromEntries(zw.nodes.filter((n) => !n.is_controller).map((n) => [n.node_id, "pending"])) };
      zw.nodes.filter((n) => !n.is_controller).forEach((n, i) => later(1500 * (i + 1), () => (zw.heal.progress[n.node_id] = n.status === "dead" ? "failed" : "done")));
      later(1500 * zw.nodes.length + 500, () => (zw.heal.active = false));
      return json(res, 200, { active: true });
    case "stop_heal_network":
      zw.heal.active = false;
      return json(res, 200, { active: false });
    case "heal_node":
      return json(res, 200, { success: nodeById(body.node_id)?.status !== "dead" });
    case "ping_node":
      return json(res, 200, { responded: !["dead", "asleep"].includes(nodeById(body.node_id)?.status) });
    case "refresh_node": {
      const n = nodeById(body.node_id);
      if (n) Object.assign(n, { ready: false, interview_stage: "ProtocolInfo" });
      if (n) later(4000, () => Object.assign(n, { ready: true, interview_stage: "Complete" }));
      return json(res, 200, {});
    }
    case "remove_failed_node": {
      const n = nodeById(body.node_id);
      if (!n) return fail(res, 404, `node ${body.node_id} not found`);
      if (n.status !== "dead") return fail(res, 400, "The node is not failed: the controller still reaches it");
      zw.nodes = zw.nodes.filter((x) => x !== n);
      return json(res, 200, {});
    }
    case "rename_node": {
      const n = nodeById(body.node_id);
      if (!n) return fail(res, 404, `node ${body.node_id} not found`);
      if (typeof body.name === "string") (n.user_name = body.name.trim()), (n.name = n.user_name || `Node ${n.node_id}`);
      if (typeof body.location === "string") n.location = body.location.trim();
      return json(res, 200, {});
    }
    case "get_config": {
      const n = nodeById(body.node_id);
      if (!n) return fail(res, 404, `node ${body.node_id} not found`);
      return json(res, 200, { node_id: n.node_id, status: n.status, params: zconfig[n.node_id] ?? [] });
    }
    case "set_config": {
      const p = (zconfig[Number(body.node_id)] ?? []).find((x) => x.parameter === Number(body.parameter));
      if (!p) return fail(res, 404, `parameter ${body.parameter} not found`);
      const v = Number(body.value);
      if (!Number.isFinite(v) || v < p.min || v > p.max) return fail(res, 400, `value must be between ${p.min} and ${p.max}`);
      p.value = v;
      return json(res, 200, {});
    }
    case "reconnect":
      return json(res, 200, {});
    default:
      return fail(res, 400, `unknown Z-Wave action '${action}'`);
  }
}

function finishAdd(security) {
  const id = 30 + zw.nodes.filter((n) => n.node_id >= 30).length;
  zw.nodes.push(znode({ node_id: id, name: `Node ${id}`, ready: false, interview_stage: "NodeInfo", security, manufacturer: "Zooz", product_label: "ZEN32", product: "Scene Controller" }));
  later(6000, () => {
    const n = zw.nodes.find((x) => x.node_id === id);
    if (n) Object.assign(n, { ready: true, interview_stage: "Complete", entities: [`switch.node_${id}`] });
  });
  return { state: "added", node_id: id, low_security: false, low_security_reason: null };
}

// ---------------------------------------------------------------- Matter

const mnode = (o) => ({
  vendor: null,
  product: null,
  sw_version: null,
  serial: null,
  available: true,
  is_bridge: false,
  bridged: [],
  date_commissioned: iso(30 * 86400_000),
  last_interview: iso(3600_000),
  device_types: [],
  network_type: "wifi",
  thread: null,
  entities: [],
  ...o,
  device_id: `matter_9c41560ab5f89806_${o.node_id.toString(16).padStart(16, "0")}`,
});
const thread = (role) => ({ role, network_name: "MyHome1234", channel: 15, pan_id: 0x1a2b, ext_pan_id: "dead00beef00cafe" });

const mt = {
  entry_id: "mt1",
  url: "ws://192.168.1.20:5580/ws",
  connected: true,
  error: null,
  server: { sdk_version: "2024.11.4", schema_version: 11, fabric_id: 1, compressed_fabric_id: "9C41560AB5F89806", wifi_credentials_set: true, thread_credentials_set: true, bluetooth_enabled: false },
  thread: { credentials_set: true, networks: [{ network_name: "MyHome1234", ext_pan_id: "dead00beef00cafe", channel: 15, pan_id: 0x1a2b, nodes: 2, routers: 1 }] },
  last_share: null,
  nodes: [
    mnode({ node_id: 1, name: "Hue Go", vendor: "Signify", product: "Hue go", sw_version: "1.116.3", device_types: ["Extended Color Light"], network_type: "thread", thread: thread("router"), entities: ["light.hue_go"] }),
    mnode({ node_id: 2, name: "Eve Energy", vendor: "Eve Systems", product: "Eve Energy 20ECD1701", sw_version: "3.5.0", device_types: ["On/Off Plug-in Unit"], entities: ["switch.eve_energy", "sensor.eve_energy_power", "sensor.eve_energy_energy"] }),
    mnode({ node_id: 3, name: "Balcony door", vendor: "Aqara", product: "Door and Window Sensor P2", sw_version: "1.0.1", device_types: ["Contact Sensor"], network_type: "thread", thread: thread("sleepy end device"), entities: ["binary_sensor.balcony_door", "sensor.balcony_door_battery"] }),
    mnode({ node_id: 5, name: "SwitchBot Hub 2", vendor: "SwitchBot", product: "Hub 2", sw_version: "2.0", is_bridge: true, available: true, device_types: ["Aggregator"], bridged: [{ endpoint: 2, name: "Bedroom meter", reachable: true }, { endpoint: 3, name: "Curtain", reachable: false }], entities: ["sensor.bedroom_meter_temperature"] }),
  ],
};

async function matterAction(action, body, res) {
  const nodeById = (id) => mt.nodes.find((n) => n.node_id === Number(id));
  switch (action) {
    case "":
    case "status":
      return json(res, 200, mt);
    case "commission": {
      const code = String(body.code ?? "").trim();
      const digits = code.replace(/[\s-]/g, "");
      if (!code.toUpperCase().startsWith("MT:") && !/^\d{11}$|^\d{21}$/.test(digits)) return fail(res, 400, "not a Matter pairing code (MT:… QR payload or 11/21-digit manual code)");
      if (body.network_only === false && !mt.server.bluetooth_enabled) return fail(res, 400, "Bluetooth commissioning is not enabled on the Matter server");
      await new Promise((r) => setTimeout(r, 3000));
      if (digits === "00000000000") return fail(res, 500, "Commissioning failed: device did not respond (PASE session timed out)");
      const id = Math.max(...mt.nodes.map((n) => n.node_id)) + 1;
      mt.nodes.push(mnode({ node_id: id, name: "Nanoleaf Essentials", vendor: "Nanoleaf", product: "NL67", sw_version: "4.1.3", device_types: ["Extended Color Light"], network_type: "thread", thread: thread("router"), date_commissioned: iso(), entities: [`light.nanoleaf_${id}`] }));
      return json(res, 200, { node_id: id });
    }
    case "open_commissioning_window":
    case "share": {
      const n = nodeById(body.node_id);
      if (!n) return fail(res, 404, `node ${body.node_id} not found`);
      if (!n.available) return fail(res, 400, "the node is offline");
      mt.last_share = { node_id: n.node_id, setup_pin_code: 20202021, setup_manual_code: "34970112332", setup_qr_code: "MT:Y.K9042C00KA0648G00" };
      return json(res, 200, mt.last_share);
    }
    case "remove_node": {
      const n = nodeById(body.node_id);
      if (!n) return fail(res, 404, `node ${body.node_id} not found`);
      mt.nodes = mt.nodes.filter((x) => x !== n);
      return json(res, 200, {});
    }
    case "interview_node":
      if (!nodeById(body.node_id)) return fail(res, 404, `node ${body.node_id} not found`);
      nodeById(body.node_id).last_interview = iso();
      return json(res, 200, {});
    case "ping_node": {
      const n = nodeById(body.node_id);
      if (!n) return fail(res, 404, `node ${body.node_id} not found`);
      return json(res, 200, { "fd00::1a2b:3c4d": n.available, "192.168.1.77": n.available && n.network_type === "wifi" });
    }
    case "set_wifi_credentials":
      mt.server.wifi_credentials_set = true;
      return json(res, 200, {});
    case "set_thread_dataset":
      mt.server.thread_credentials_set = true;
      return json(res, 200, {});
    case "reconnect":
      return json(res, 200, {});
    default:
      return fail(res, 400, `unknown Matter action '${action}'`);
  }
}

// ---------------------------------------------------------------- hooks

export async function zwaveMatterHttp({ seg, method, body, user, res }) {
  const kind = seg[0] === "zwave_js" ? "zwave" : seg[0] === "matter" ? "matter" : null;
  if (!kind || !seg[1]) return false;
  if (!user?.is_admin) {
    fail(res, 403, "admin only", "forbidden");
    return true;
  }
  const want = kind === "zwave" ? zw.entry_id : mt.entry_id;
  if (seg[1] !== want) {
    fail(res, 404, `no ${kind === "zwave" ? "Z-Wave JS" : "Matter"} runtime for entry '${seg[1]}' (not loaded?)`, "not_found");
    return true;
  }
  const action = seg[2] ?? "";
  if (method !== (action ? "POST" : "GET")) {
    fail(res, 405, "method not allowed");
    return true;
  }
  await (kind === "zwave" ? zwaveAction : matterAction)(action, body ?? {}, res);
  return true;
}

export function registerZwaveMatterMock({ integrations, add }) {
  const urlSchema = (def, desc) => ({ type: "object", required: ["url"], properties: { url: { type: "string", title: "Server URL", default: def, description: desc } } });
  if (!integrations.some((i) => i.domain === "zwave_js")) {
    integrations.push({
      domain: "zwave_js",
      name: "Z-Wave JS",
      description: "Z-Wave devices through a zwave-js-server (Z-Wave JS UI or the standalone server).",
      kind: "builtin",
      configured: true,
      config_schema: urlSchema("ws://localhost:3000", "WebSocket URL of zwave-js-server, e.g. ws://192.168.1.20:3000"),
      entries: [{ entry_id: zw.entry_id, domain: "zwave_js", title: "Z-Wave JS (c16b3ba3)", options: { url: zw.url, home_id: "3245146787" }, state: "loaded" }],
    });
  }
  if (!integrations.some((i) => i.domain === "matter")) {
    integrations.push({
      domain: "matter",
      name: "Matter",
      description: "Matter devices (Wi-Fi, Thread, Ethernet) through python-matter-server.",
      kind: "builtin",
      configured: true,
      config_schema: urlSchema("ws://localhost:5580/ws", "WebSocket URL of python-matter-server, e.g. ws://192.168.1.20:5580/ws"),
      entries: [{ entry_id: mt.entry_id, domain: "matter", title: "Matter (9C41560AB5F89806)", options: { url: mt.url, fabric_id: "9C41560AB5F89806" }, state: "loaded" }],
    });
  }
  add("light.kitchen_dimmer", "on", { friendly_name: "Kitchen dimmer", supported_color_modes: ["brightness"], color_mode: "brightness", brightness: 153 }, "kitchen");
  add("sensor.kitchen_dimmer_power", "21.3", { friendly_name: "Kitchen dimmer power", unit_of_measurement: "W", device_class: "power", state_class: "measurement" }, "kitchen");
  add("lock.front_door_lock", "locked", { friendly_name: "Front door lock" });
  add("cover.bedroom_shutter", "unavailable", { friendly_name: "Bedroom shutter", device_class: "shutter" }, "bedroom");
  add("binary_sensor.hallway_multisensor_motion", "off", { friendly_name: "Hallway multisensor motion", device_class: "motion" });
  add("light.hue_go", "off", { friendly_name: "Hue Go", supported_color_modes: ["hs", "color_temp"], color_mode: "hs" }, "living_room");
  add("switch.eve_energy", "on", { friendly_name: "Eve Energy" });
  add("sensor.eve_energy_power", "4.2", { friendly_name: "Eve Energy power", unit_of_measurement: "W", device_class: "power", state_class: "measurement" });
  add("binary_sensor.balcony_door", "off", { friendly_name: "Balcony door", device_class: "door" });
}
