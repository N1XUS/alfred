// Dev-only mock of the Wi-Fi light / plug integrations for mock/server.mjs: one sample device per brand
// (wled, tplink, yeelight, lifx, nanoleaf, govee_light_local, xiaomi_miio) with HA-shaped entities, their
// config entries, and the explicit network scan (`<domain>.scan_network` service, POST api/integrations/<domain>/scan).
// Light / switch / fan services fall through to server.mjs's generic handlers.
//
// Hooks in server.mjs: registerWifiMock({ integrations, add, states }) once at startup and
// `wifiHttp({ seg, method, body, user, res })` in the HTTP handler (after auth).

const json = (res, status, body) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(body));
};

const LIGHT = { EFFECT: 4, FLASH: 8, TRANSITION: 32 };
const ct = (min, max) => ({ min_color_temp_kelvin: min, max_color_temp_kelvin: max, min_mireds: Math.round(1e6 / max), max_mireds: Math.round(1e6 / min) });
const host = { schema: (extra = {}) => ({ type: "object", required: ["host"], properties: { host: { type: "string", title: "Host / IP" }, name: { type: "string", title: "Device name" }, ...extra } }) };
const secret = (title) => ({ type: "string", title, format: "password" });

/** domain → [name, description, schema, scannable, entry title, host, sample scan results]. */
const BRANDS = {
  wled: ["WLED", "WLED LED controllers over the local JSON API with live WebSocket updates", host.schema(), false, "Desk Strip", "192.168.1.60"],
  tplink: ["TP-Link Kasa / Tapo", "Kasa (XOR / KLAP) and Tapo plugs, bulbs, strips and power strips", host.schema({ username: { type: "string", title: "TP-Link e-mail" }, password: secret("TP-Link password"), protocol: { type: "string", enum: ["auto", "xor", "klap", "aes"], default: "auto" } }), true, "Kitchen Plug", "192.168.1.70"],
  yeelight: ["Yeelight", "Yeelight bulbs and ceiling lights over LAN control (TCP 55443)", host.schema({ model: { type: "string", title: "Model" }, device_id: { type: "string", title: "Device id" } }), true, "Bedside Lamp", "192.168.1.80"],
  lifx: ["LIFX", "LIFX bulbs and strips over the LAN protocol (UDP 56700)", host.schema({ mac: { type: "string", title: "MAC" } }), true, "Hallway Bulb", "192.168.1.90"],
  nanoleaf: ["Nanoleaf", "Nanoleaf panels over the local REST API with live events and touch gestures", host.schema({ token: secret("Auth token (filled by pairing)") }), false, "Living Room Shapes", "192.168.1.95"],
  govee_light_local: ["Govee lights (LAN)", "Govee lights with LAN Control enabled (UDP 4001-4003)", host.schema({ device_id: { type: "string", title: "Device id" }, model: { type: "string", title: "SKU" } }), true, "TV Backlight", "192.168.1.100"],
  xiaomi_miio: ["Xiaomi Miio", "Xiaomi plugs, air purifiers, Roborock vacuums and humidifiers over miIO (UDP 54321)", host.schema({ token: secret("Token (32 hex)"), model: { type: "string", title: "Model override" } }), true, "Air Purifier", "192.168.1.110"],
};

const SCAN = {
  tplink: [{ name: "Kitchen Plug", host: "192.168.1.70", model: "P110", mac: "a8:42:a1:00:11:22", options: { host: "192.168.1.70", protocol: "klap", model: "P110" } }, { name: "Desk Lamp", host: "192.168.1.71", model: "KL130(EU)", mac: "50:c7:bf:01:02:03", options: { host: "192.168.1.71", protocol: "xor", model: "KL130(EU)" } }],
  yeelight: [{ name: "Bedside Lamp", host: "192.168.1.80", model: "bslamp2", mac: null, options: { host: "192.168.1.80", device_id: "0x000000000015243f", model: "bslamp2", fw_ver: "70" } }],
  lifx: [{ name: "Hallway Bulb", host: "192.168.1.90", model: "LIFX A19", mac: "d0:73:d5:12:34:56", options: { host: "192.168.1.90", mac: "d0:73:d5:12:34:56" } }],
  govee_light_local: [{ name: "Govee H6199", host: "192.168.1.100", model: "H6199", mac: "c5:32:32:36:72:4e", options: { host: "192.168.1.100", device_id: "1F:80:C5:32:32:36:72:4E", model: "H6199" } }],
  xiaomi_miio: [{ name: "Xiaomi device 12345678", host: "192.168.1.110", model: null, mac: null, options: { host: "192.168.1.110", device_id: "12345678" } }],
};

let ctx = null;

export function registerWifiMock(shared) {
  ctx = shared;
  const { integrations, add, states } = ctx;
  for (const [domain, [name, description, config_schema, scannable, title, ip]] of Object.entries(BRANDS)) {
    if (integrations.some((i) => i.domain === domain)) continue;
    const entry = { entry_id: `wifi_${domain}`, domain, title, options: { host: ip, name: title }, state: "loaded" };
    integrations.push({ domain, name, description, kind: "builtin", config_schema, single_instance: false, scannable, configured: true, entries: [entry] });
  }
  const once = (id, state, attrs, area) => !states.has(id) && add(id, state, attrs, area);

  // WLED: master light (segment 0) + segment light + selects / numbers / nightlight / firmware.
  const fx = ["Solid", "Blink", "Breathe", "Rainbow", "Fire 2012", "Colorloop"];
  once("light.desk_strip", "on", { friendly_name: "Desk Strip", supported_color_modes: ["rgb"], color_mode: "rgb", brightness: 180, rgb_color: [255, 120, 30], hs_color: [24.7, 88.2], effect_list: fx, effect: "Fire 2012", supported_features: LIGHT.EFFECT | LIGHT.TRANSITION, segments: 2, palette: "Default" }, "office");
  once("light.desk_strip_segment_1", "on", { friendly_name: "Desk Strip Segment 1", supported_color_modes: ["rgb"], color_mode: "rgb", brightness: 255, rgb_color: [0, 80, 255], hs_color: [221.2, 100], effect_list: fx, effect: "Solid", supported_features: LIGHT.EFFECT | LIGHT.TRANSITION }, "office");
  once("select.desk_strip_preset", "Evening", { friendly_name: "Desk Strip Preset", options: ["Warm", "Party", "Evening"] }, "office");
  once("select.desk_strip_color_palette", "Default", { friendly_name: "Desk Strip Color palette", options: ["Default", "* Random Cycle", "Rainbow", "Lava", "Ocean"] }, "office");
  once("number.desk_strip_speed", "128", { friendly_name: "Desk Strip Speed", min: 0, max: 255, step: 1, mode: "slider" }, "office");
  once("number.desk_strip_intensity", "100", { friendly_name: "Desk Strip Intensity", min: 0, max: 255, step: 1, mode: "slider" }, "office");
  once("switch.desk_strip_nightlight", "off", { friendly_name: "Desk Strip Nightlight", duration: 60 }, "office");
  once("update.desk_strip_firmware", "on", { friendly_name: "Desk Strip Firmware", installed_version: "0.14.0", latest_version: "0.15.0", title: "WLED", supported_features: 0, entity_category: "config" }, "office");

  // TP-Link Tapo P110 plug with energy (Energy page).
  once("switch.kitchen_plug", "on", { friendly_name: "Kitchen Plug" }, "kitchen");
  once("sensor.kitchen_plug_current_power", "1187.4", { friendly_name: "Kitchen Plug Current power", unit_of_measurement: "W", device_class: "power", state_class: "measurement" }, "kitchen");
  once("sensor.kitchen_plug_today_s_energy", "1.842", { friendly_name: "Kitchen Plug Today's energy", unit_of_measurement: "kWh", device_class: "energy", state_class: "total_increasing" }, "kitchen");
  once("sensor.kitchen_plug_voltage", "231.2", { friendly_name: "Kitchen Plug Voltage", unit_of_measurement: "V", device_class: "voltage", state_class: "measurement" }, "kitchen");

  // Yeelight bedside lamp (color, flows).
  once("light.bedside_lamp", "on", { friendly_name: "Bedside Lamp", supported_color_modes: ["color_temp", "hs"], color_mode: "color_temp", brightness: 90, color_temp_kelvin: 2700, color_temp: 370, hs_color: [28.6, 65.9], rgb_color: [255, 167, 87], ...ct(1700, 6500), effect_list: ["Disco", "Temp", "Strobe", "Police", "Christmas", "Candle Flicker", "Sunrise", "Sunset", "Stop"], supported_features: LIGHT.EFFECT | LIGHT.FLASH | LIGHT.TRANSITION }, "bedroom");

  // LIFX A19.
  once("light.hallway_bulb", "off", { friendly_name: "Hallway Bulb", supported_color_modes: ["color_temp", "hs"], ...ct(1500, 9000), effect_list: ["Pulse", "Breathe", "Stop"], supported_features: LIGHT.EFFECT | LIGHT.FLASH | LIGHT.TRANSITION }, null);

  // Nanoleaf Shapes.
  once("light.living_room_shapes", "on", { friendly_name: "Living Room Shapes", supported_color_modes: ["color_temp", "hs"], color_mode: "hs", brightness: 200, hs_color: [280, 80], rgb_color: [187, 51, 255], ...ct(1200, 6500), effect_list: ["Northern Lights", "Forest", "Nemo", "Snowfall", "Sunset"], effect: "Northern Lights", supported_features: LIGHT.EFFECT | LIGHT.TRANSITION }, "living_room");

  // Govee H6199 (rgb + ct).
  once("light.tv_backlight", "on", { friendly_name: "TV Backlight", supported_color_modes: ["color_temp", "rgb"], color_mode: "rgb", brightness: 128, rgb_color: [0, 200, 255], hs_color: [193, 100], ...ct(2000, 9000), supported_features: 0 }, "living_room");

  // Xiaomi air purifier (fan + sensors).
  once("fan.air_purifier", "on", { friendly_name: "Air Purifier", preset_modes: ["Auto", "Silent", "Favorite", "Idle"], preset_mode: "Auto", percentage: 50, percentage_step: 6.25, supported_features: 1 | 8 | 16 | 32 }, "bedroom");
  once("sensor.air_purifier_pm2_5", "12", { friendly_name: "Air Purifier PM2.5", unit_of_measurement: "µg/m³", device_class: "pm25", state_class: "measurement" }, "bedroom");
  once("sensor.air_purifier_filter_life", "68", { friendly_name: "Air Purifier Filter life", unit_of_measurement: "%", state_class: "measurement" }, "bedroom");
}

/** Explicit scans: `<domain>.scan_network` and POST api/integrations/<domain>/scan. */
export async function wifiHttp({ seg, method, body, user, res }) {
  if (!user || method !== "POST") return false;
  const scan = (domain) => {
    const conf = ctx.integrations.find((i) => i.domain === domain)?.entries.map((e) => e.options.host) ?? [];
    return (SCAN[domain] ?? []).map((d) => ({ ...d, configured: conf.includes(d.host) }));
  };
  if (seg[0] === "integrations" && seg[2] === "scan" && SCAN[seg[1]]) {
    await new Promise((r) => setTimeout(r, 1500));
    return json(res, 200, scan(seg[1])), true;
  }
  if (seg[0] === "services" && seg[2] === "scan_network" && SCAN[seg[1]]) {
    void body;
    await new Promise((r) => setTimeout(r, 1500));
    return json(res, 200, { changed_states: [], response: { devices: scan(seg[1]) } }), true;
  }
  return false;
}
