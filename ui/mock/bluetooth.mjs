// Dev-only Bluetooth LE mock for mock/server.mjs: a local adapter (unsupported, like on macOS; MOCK_BT_LOCAL=scanning
// to make it scan; MOCK_BT_NONE=1 for no scanners at all), two ESPHome Bluetooth proxies and ~8 devices with realistic advertisements; RSSI jitters on every
// request. `GET api/bluetooth`, `GET api/bluetooth/devices/{address}`. Also adds the BLE integrations (bthome,
// xiaomi_ble, govee_ble, switchbot, ibeacon, bluetooth) and matching discovery inbox entries (source "bluetooth").
//
// Hooks in server.mjs: registerBluetoothMock({ integrations, discoveries }) once at startup and
// `bluetoothHttp(...)` in the HTTP handler (after auth).

const json = (res, status, body) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(body));
};
const fail = (res, status, message, code = "error") => json(res, status, { error: { code, message } });
const iso = (msAgo = 0) => new Date(Date.now() - msAgo).toISOString();
const uuid16 = (s) => `0000${s}-0000-1000-8000-00805f9b34fb`;
const jitter = (n, d = 3) => n + Math.round((Math.random() * 2 - 1) * d);
const hex = (...parts) => parts.join("").replace(/\s+/g, "").toLowerCase();
const uid = (addr) => addr.replace(/:/g, "").toLowerCase();

let ctx = null; // { integrations, discoveries }
const startedAt = Date.now();

const LOCAL_SCANNING = process.env.MOCK_BT_LOCAL === "scanning";
const NO_SCANNERS = process.env.MOCK_BT_NONE === "1";

const scanners = [
  {
    id: "hci0",
    name: LOCAL_SCANNING ? "hci0 (Raspberry Pi)" : "hci0",
    kind: "local",
    state: LOCAL_SCANNING ? "scanning" : "unsupported",
    mode: LOCAL_SCANNING ? "passive" : null,
    error: LOCAL_SCANNING ? null : "Local Bluetooth adapters need Linux (BlueZ kernel mgmt API); use an ESPHome Bluetooth proxy instead.",
    connectable: LOCAL_SCANNING,
    advertisements: LOCAL_SCANNING ? 18234 : 0,
    devices: 0,
    last_seen: LOCAL_SCANNING ? iso() : null,
    slots: LOCAL_SCANNING ? { free: 5, limit: 5 } : null,
    features: LOCAL_SCANNING ? ["passive_scan", "active_connections"] : [],
    address: LOCAL_SCANNING ? "DC:A6:32:11:22:33" : null,
  },
  {
    id: "esphome:aa:bb:cc:dd:ee:01",
    name: "Living room proxy",
    kind: "esphome_proxy",
    state: "scanning",
    mode: "active",
    error: null,
    connectable: true,
    advertisements: 48211,
    devices: 0,
    last_seen: iso(),
    slots: { free: 2, limit: 3 },
    features: ["passive_scan", "active_connections", "raw_advertisements", "state_and_mode"],
    address: "AA:BB:CC:DD:EE:01",
  },
  {
    id: "esphome:aa:bb:cc:dd:ee:02",
    name: "Garage proxy",
    kind: "esphome_proxy",
    state: "scanning",
    mode: "passive",
    error: null,
    connectable: false,
    advertisements: 12977,
    devices: 0,
    last_seen: iso(),
    slots: { free: 3, limit: 3 },
    features: ["passive_scan", "raw_advertisements", "state_and_mode"],
    address: "AA:BB:CC:DD:EE:02",
  },
];
const scannerName = (id) => scanners.find((s) => s.id === id)?.name ?? id;
const LR = "esphome:aa:bb:cc:dd:ee:01";
const GA = "esphome:aa:bb:cc:dd:ee:02";

// base: per-source base RSSI. `discovery`: domain + display name + extra properties for the inbox entry.
const devices = [
  {
    address: "A4:C1:38:8D:18:B2",
    name: "Kitchen thermometer",
    base: { [LR]: -58, [GA]: -84 },
    connectable: false,
    tx_power: null,
    manufacturer_data: {},
    // BTHome v2, unencrypted: packet id, battery 100 %, temperature 25.06 °C, humidity 50.55 %
    service_data: () => ({ [uuid16("fcd2")]: hex("40 00", (Math.floor(Date.now() / 60000) % 256).toString(16).padStart(2, "0"), "01 64 02 ca 09 03 bf 13") }),
    service_uuids: [uuid16("fcd2")],
    matched: ["bthome"],
    discovery: { domain: "bthome", integration: "BTHome", name: "Kitchen thermometer" },
  },
  {
    address: "A4:C1:38:5E:22:9F",
    name: "LYWSD03MMC",
    base: { [LR]: -71 },
    connectable: true,
    tx_power: null,
    manufacturer_data: {},
    // MiBeacon v5, encrypted (frame control 0x5858), product id 0x055b, then ciphertext + counter + MIC
    service_data: () => ({ [uuid16("fe95")]: hex("58 58 5b 05 9c 9f 22 5e 38 c1 a4 3e 7b 91 d0 2a 0c 00 00 8e 4f 21 7a") }),
    service_uuids: [uuid16("fe95")],
    matched: ["xiaomi_ble"],
    discovery: { domain: "xiaomi_ble", integration: "Xiaomi BLE", name: "Temperature/Humidity Sensor 229F (LYWSD03MMC)", properties: { encrypted: "yes", model: "LYWSD03MMC" } },
  },
  {
    address: "A4:C1:38:7A:1C:3D",
    name: "ATC_7A1C3D",
    base: { [LR]: -77, [GA]: -69 },
    connectable: true,
    tx_power: null,
    manufacturer_data: {},
    // pvvx custom format: MAC (reversed), temp 21.45 °C, humidity 47.20 %, battery 2.987 V / 88 %, counter, flags
    service_data: () => ({ [uuid16("181a")]: hex("3d 1c 7a 38 c1 a4 61 08 70 12 ab 0b 58 2e 04") }),
    service_uuids: [uuid16("181a")],
    matched: [],
    discovery: null,
  },
  {
    address: "A4:C1:38:D2:4A:2B",
    name: "GVH5075_4A2B",
    base: { [GA]: -66 },
    connectable: false,
    tx_power: null,
    // Govee H5075: 0xEC88 + packed temperature/humidity + battery
    manufacturer_data: { [String(0xec88)]: hex("00 03 5c 7a 5f 00") },
    service_data: () => ({}),
    service_uuids: [uuid16("ec88")],
    matched: ["govee_ble"],
    discovery: { domain: "govee_ble", integration: "Govee BLE", name: "H5075 4A2B" },
  },
  {
    address: "D4:F5:13:6A:9E:01",
    name: null,
    base: { [LR]: -63, [GA]: -88 },
    connectable: true,
    tx_power: null,
    // SwitchBot Meter: company 0x0969 with its MAC, service data 0xFD3D (type 'T', battery 100 %, 22.8 °C, 44 %)
    manufacturer_data: { [String(0x0969)]: hex("d4 f5 13 6a 9e 01 1c 00") },
    service_data: () => ({ [uuid16("fd3d")]: hex("54 00 64 08 96 2c") }),
    service_uuids: [uuid16("fd3d")],
    matched: ["switchbot"],
    discovery: { domain: "switchbot", integration: "SwitchBot", name: "Meter 9E01" },
  },
  {
    address: "5F:3A:6C:E1:90:4D",
    name: null,
    base: { [LR]: -80 },
    connectable: false,
    tx_power: -59,
    // iBeacon: Apple 0x004C, type 0x02 len 0x15, proximity UUID, major 1, minor 2, measured power -59
    manufacturer_data: { [String(0x004c)]: hex("02 15 fd a5 06 93 a4 e2 4f b1 af cf c6 eb 07 64 78 25 00 01 00 02 c5") },
    service_data: () => ({}),
    service_uuids: [],
    matched: ["ibeacon"],
    discovery: { domain: "ibeacon", integration: "iBeacon Tracker", name: "iBeacon FDA50693 1.2", properties: { uuid: "fda50693-a4e2-4fb1-afcf-c6eb07647825", major: "1", minor: "2" } },
  },
  {
    address: "C7:31:5B:2E:9B:2C",
    name: "Ruuvi 9B2C",
    base: { [LR]: -86, [GA]: -74 },
    connectable: true,
    tx_power: 4,
    // RuuviTag data format 5 (RAWv2)
    manufacturer_data: { [String(0x0499)]: hex("05 12 fc 53 94 c3 7c 00 04 ff fc 04 0c ac 36 42 00 cd cb b8 33 4c 88 4f") },
    service_data: () => ({}),
    service_uuids: [],
    matched: [],
    discovery: null,
  },
  {
    address: "7C:2E:91:4B:05:D3",
    name: null,
    base: { [LR]: -91 },
    connectable: true,
    tx_power: 12,
    // Apple "Nearby Info" from a phone (random resolvable address): nothing matches it
    manufacturer_data: { [String(0x004c)]: hex("10 06 1b 1e 4b 8a 3c 68") },
    service_data: () => ({}),
    service_uuids: [],
    matched: [],
    discovery: null,
  },
];

const firstSeen = new Map(devices.map((d, i) => [d.address, iso(3_600_000 * (i + 1))]));

function configuredDomain(d) {
  if (!ctx) return null;
  for (const domain of d.matched) {
    const i = ctx.integrations.find((x) => x.domain === domain);
    if (!i) continue;
    if (domain === "ibeacon" ? i.entries.length > 0 : i.entries.some((e) => String(e.options?.address ?? "").toUpperCase() === d.address)) return domain;
  }
  return null;
}

function rawFor(adv) {
  // AD structures: flags + manufacturer data / service data (16-bit UUID form), as an ESPHome raw proxy would send.
  let out = "020106";
  for (const [cid, data] of Object.entries(adv.manufacturer_data)) {
    const id = Number(cid);
    const body = (id & 0xff).toString(16).padStart(2, "0") + (id >> 8).toString(16).padStart(2, "0") + data;
    out += (body.length / 2 + 1).toString(16).padStart(2, "0") + "ff" + body;
  }
  for (const [u, data] of Object.entries(adv.service_data)) {
    const s = u.slice(4, 8);
    const body = s.slice(2, 4) + s.slice(0, 2) + data;
    out += (body.length / 2 + 1).toString(16).padStart(2, "0") + "16" + body;
  }
  return out;
}

function deviceView(d) {
  const sources = Object.entries(d.base)
    .filter(([id]) => scanners.find((s) => s.id === id)?.state === "scanning")
    .map(([id, rssi]) => ({ source: id, name: scannerName(id), rssi: jitter(rssi), last_seen: iso(Math.floor(Math.random() * 4000)) }));
  if (!sources.length) return null;
  const best = sources.reduce((a, b) => (b.rssi > a.rssi ? b : a));
  const adv = { manufacturer_data: { ...d.manufacturer_data }, service_data: d.service_data() };
  const configured = configuredDomain(d);
  const rawCapable = scanners.find((s) => s.id === best.source)?.features.includes("raw_advertisements");
  return {
    address: d.address,
    name: d.name,
    rssi: best.rssi,
    source: best.source,
    source_name: best.name,
    sources,
    first_seen: firstSeen.get(d.address),
    last_seen: sources.map((s) => s.last_seen).sort().at(-1),
    connectable: d.connectable,
    tx_power: d.tx_power,
    ...adv,
    service_uuids: d.service_uuids,
    raw: rawCapable ? rawFor(adv) : null,
    matched: d.matched,
    configured,
    discovery_id: d.discovery && !configured ? `${d.discovery.domain}:${uid(d.address)}` : null,
  };
}

function history(d, view) {
  const out = [];
  for (let i = 0; i < 20; i++) {
    const src = view.sources[i % view.sources.length];
    const adv = { manufacturer_data: { ...d.manufacturer_data }, service_data: d.service_data() };
    out.push({ time: iso(i * 7000 + Math.floor(Math.random() * 1500)), source: src.source, rssi: jitter(d.base[src.source] ?? view.rssi, 4), ...adv, raw: view.raw ? rawFor(adv) : null });
  }
  return out;
}

/** Drops discovery inbox entries for BLE devices that got configured (the hub does this when the entry is added). */
function pruneDiscoveries() {
  if (!ctx) return;
  for (const d of devices) {
    if (!d.discovery || !configuredDomain(d)) continue;
    const id = `${d.discovery.domain}:${uid(d.address)}`;
    const idx = ctx.discoveries.findIndex((x) => x.id === id);
    if (idx >= 0) ctx.discoveries.splice(idx, 1);
  }
}

export async function bluetoothHttp({ seg, method, user, res }) {
  pruneDiscoveries();
  if (seg[0] !== "bluetooth") return false;
  if (!user?.is_admin) {
    fail(res, 403, "admin only", "forbidden");
    return true;
  }
  if (method !== "GET") {
    fail(res, 405, "method not allowed");
    return true;
  }
  const views = devices.map((d) => [d, deviceView(d)]).filter(([, v]) => v);
  if (!seg[1]) {
    for (const s of scanners) {
      if (s.state !== "scanning") continue;
      s.devices = views.filter(([, v]) => v.sources.some((x) => x.source === s.id)).length;
      s.advertisements += Math.floor(Math.random() * 40) + s.devices * 3;
      s.last_seen = iso(Math.floor(Math.random() * 800));
    }
    json(res, 200, { scanners: NO_SCANNERS ? [] : scanners, devices: views.map(([, v]) => v) });
    return true;
  }
  if (seg[1] === "devices" && seg[2]) {
    const addr = decodeURIComponent(seg[2]).toUpperCase();
    const hit = views.find(([d]) => d.address === addr);
    if (!hit) {
      fail(res, 404, `unknown Bluetooth device ${addr}`, "not_found");
      return true;
    }
    json(res, 200, { ...hit[1], history: history(hit[0], hit[1]) });
    return true;
  }
  fail(res, 404, "not found", "not_found");
  return true;
}

export function registerBluetoothMock({ integrations, discoveries }) {
  ctx = { integrations, discoveries };
  const deviceSchema = (bindkey) => ({
    type: "object",
    required: ["address"],
    properties: {
      address: { type: "string", title: "Bluetooth address" },
      name: { type: "string", title: "Name" },
      ...(bindkey ? { bindkey: { type: "string", title: "Bindkey (encryption key, hex)", description: "32 hex characters (24 for legacy Xiaomi MiBeacon)." } } : {}),
    },
  });
  const add = (domain, name, description, config_schema, entries = []) => {
    if (integrations.some((i) => i.domain === domain)) return;
    integrations.push({ domain, name, description, kind: "builtin", configured: entries.length > 0, config_schema, entries });
  };
  add(
    "bluetooth",
    "Bluetooth",
    "Bluetooth LE scanning with a local adapter; ESPHome Bluetooth proxies join automatically.",
    { type: "object", properties: { adapter: { type: "string", title: "Adapter", default: "hci0" }, mode: { type: "string", title: "Scan mode", enum: ["auto", "passive", "active"], default: "auto" } } },
    [{ entry_id: "bt1", domain: "bluetooth", title: "hci0", options: { adapter: "hci0", mode: "auto" }, state: LOCAL_SCANNING ? "loaded" : "failed", error: LOCAL_SCANNING ? null : scanners[0].error }],
  );
  add("bthome", "BTHome", "BTHome v2 sensors (ATC/pvvx firmware, Shelly BLU …), optionally encrypted.", deviceSchema(true), [
    { entry_id: "bth1", domain: "bthome", title: "Kitchen thermometer", options: { address: "A4:C1:38:8D:18:B2", name: "Kitchen thermometer" }, state: "loaded" },
  ]);
  add("xiaomi_ble", "Xiaomi BLE", "Xiaomi / Mijia MiBeacon sensors; encrypted models need their bindkey.", deviceSchema(true));
  add("govee_ble", "Govee BLE", "Govee Bluetooth thermometers and hygrometers.", deviceSchema(false));
  add("switchbot", "SwitchBot", "SwitchBot meters, plugs, curtains and bots over Bluetooth.", deviceSchema(false));
  add("ibeacon", "iBeacon Tracker", "Track iBeacon advertisements (single instance).", { type: "object", properties: {} });

  const now = new Date(startedAt).toISOString();
  for (const d of devices) {
    if (!d.discovery) continue;
    const id = `${d.discovery.domain}:${uid(d.address)}`;
    if (discoveries.some((x) => x.id === id)) continue;
    discoveries.push({
      id,
      domain: d.discovery.domain,
      integration: d.discovery.integration,
      kind: "builtin",
      name: d.discovery.name,
      host: null,
      port: null,
      unique_id: uid(d.address),
      sources: ["bluetooth"],
      properties: { address: d.address, ...(d.discovery.properties ?? {}) },
      first_seen: now,
      last_seen: now,
      ignored: false,
      options: d.discovery.domain === "ibeacon" ? {} : { address: d.address, name: d.name ?? d.discovery.name },
    });
  }
}
