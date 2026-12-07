// Dev-only camera mock for mock/server.mjs: camera entities (generic MJPEG, go2rtc, ONVIF PTZ, Frigate), a generated
// JPEG test pattern (baseline encoder below, no dependencies), `api/camera_proxy[_stream]`, `api/camera/sign_path`,
// `api/frigate/events/<id>/<file>` media, services `frigate.get_events` / `onvif.scan`, the `api/webrtc/<id>` WebSocket
// (always answers an error so the UI falls back to MJPEG), camera.* / onvif.ptz services and `frigate_event` events.
//
// Hooks in server.mjs: registerCamerasMock({...}) at startup, camerasHttp(...) before the auth check (the proxy
// endpoints also accept `?token=` / `?authSig=`), camerasUpgrade(...) first in the upgrade handler and
// camerasWs(socketState, msg) for every authenticated WebSocket message (tracks frigate_event subscriptions).
import { randomBytes } from "node:crypto";
import { WebSocketServer } from "ws";

let ctx = null; // { integrations, add, setState, states, sockets }

// ====================================================================================================
// Minimal baseline JPEG encoder (4:4:4, one quant table, generated fixed-length Huffman tables).
// ====================================================================================================

const ZIGZAG = [
  0, 1, 5, 6, 14, 15, 27, 28, 2, 4, 7, 13, 16, 26, 29, 42, 3, 8, 12, 17, 25, 30, 41, 43, 9, 11, 18, 24, 31, 40, 44, 53, 10, 19, 23, 32, 39, 45, 52, 54, 20, 22, 33,
  38, 46, 51, 55, 60, 21, 34, 37, 47, 50, 56, 59, 61, 35, 36, 48, 49, 57, 58, 62, 63,
];
const BASE_Q = [
  16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77,
  24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
const AASF = [1.0, 1.387039845, 1.306562965, 1.175875602, 1.0, 0.785694958, 0.5411961, 0.275899379];

function makeQuant(quality) {
  const sf = quality < 50 ? Math.floor(5000 / quality) : 200 - quality * 2;
  const table = new Array(64); // zigzag order
  for (let i = 0; i < 64; i++) table[ZIGZAG[i]] = Math.min(255, Math.max(1, Math.floor((BASE_Q[i] * sf + 50) / 100)));
  const fdtbl = new Float64Array(64);
  let k = 0;
  for (let row = 0; row < 8; row++) for (let col = 0; col < 8; col++, k++) fdtbl[k] = 1 / (table[ZIGZAG[k]] * AASF[row] * AASF[col] * 8);
  return { table, fdtbl };
}
const QUANT = makeQuant(80);

// Huffman: DC symbols 0..11 all 4 bits; AC symbols (EOB, ZRL, run<<4|size for size 1..10) all 8 bits.
const DC_SYMBOLS = Array.from({ length: 12 }, (_, i) => i);
const AC_SYMBOLS = [0x00, 0xf0];
for (let run = 0; run < 16; run++) for (let size = 1; size <= 10; size++) AC_SYMBOLS.push((run << 4) | size);
function huff(symbols, len) {
  const codes = new Map();
  symbols.forEach((s, i) => codes.set(s, [i, len]));
  return codes;
}
const HT_DC = huff(DC_SYMBOLS, 4);
const HT_AC = huff(AC_SYMBOLS, 8);

class BitWriter {
  constructor() {
    this.bytes = [];
    this.acc = 0;
    this.n = 0;
  }
  bits(value, len) {
    for (let i = len - 1; i >= 0; i--) {
      this.acc = (this.acc << 1) | ((value >> i) & 1);
      if (++this.n === 8) {
        this.bytes.push(this.acc);
        if (this.acc === 0xff) this.bytes.push(0);
        this.acc = 0;
        this.n = 0;
      }
    }
  }
  flush() {
    if (this.n > 0) this.bits((1 << (8 - this.n)) - 1, 8 - this.n);
  }
}

function fdct(d) {
  for (let o = 0; o < 64; o += 8) dct1(d, o, 1);
  for (let o = 0; o < 8; o++) dct1(d, o, 8);
}
function dct1(d, o, s) {
  const d0 = d[o], d1 = d[o + s], d2 = d[o + 2 * s], d3 = d[o + 3 * s], d4 = d[o + 4 * s], d5 = d[o + 5 * s], d6 = d[o + 6 * s], d7 = d[o + 7 * s];
  const t0 = d0 + d7, t7 = d0 - d7, t1 = d1 + d6, t6 = d1 - d6, t2 = d2 + d5, t5 = d2 - d5, t3 = d3 + d4, t4 = d3 - d4;
  let t10 = t0 + t3;
  const t13 = t0 - t3;
  let t11 = t1 + t2;
  let t12 = t1 - t2;
  d[o] = t10 + t11;
  d[o + 4 * s] = t10 - t11;
  const z1 = (t12 + t13) * 0.707106781;
  d[o + 2 * s] = t13 + z1;
  d[o + 6 * s] = t13 - z1;
  t10 = t4 + t5;
  t11 = t5 + t6;
  t12 = t6 + t7;
  const z5 = (t10 - t12) * 0.382683433;
  const z2 = 0.5411961 * t10 + z5;
  const z4 = 1.306562965 * t12 + z5;
  const z3 = t11 * 0.707106781;
  const z11 = t7 + z3;
  const z13 = t7 - z3;
  d[o + 5 * s] = z13 + z2;
  d[o + 3 * s] = z13 - z2;
  d[o + s] = z11 + z4;
  d[o + 7 * s] = z11 - z4;
}

function category(v) {
  let a = Math.abs(v);
  let c = 0;
  while (a) {
    c++;
    a >>= 1;
  }
  return c;
}
function writeValue(w, v, cat) {
  if (cat) w.bits(v >= 0 ? v : v + (1 << cat) - 1, cat);
}

const du = new Int32Array(64);
function encodeBlock(w, block, prevDc) {
  fdct(block);
  for (let i = 0; i < 64; i++) du[ZIGZAG[i]] = Math.round(block[i] * QUANT.fdtbl[i]);
  const diff = du[0] - prevDc;
  const dcCat = category(diff);
  const [dcCode, dcLen] = HT_DC.get(dcCat);
  w.bits(dcCode, dcLen);
  writeValue(w, diff, dcCat);
  let end = 63;
  while (end > 0 && du[end] === 0) end--;
  let i = 1;
  while (i <= end) {
    let zeros = 0;
    while (du[i] === 0 && i <= end) {
      zeros++;
      i++;
    }
    while (zeros >= 16) {
      const [c, l] = HT_AC.get(0xf0);
      w.bits(c, l);
      zeros -= 16;
    }
    const cat = Math.min(10, category(du[i]));
    const [c, l] = HT_AC.get((zeros << 4) | cat);
    w.bits(c, l);
    writeValue(w, du[i], cat);
    i++;
  }
  if (end !== 63) {
    const [c, l] = HT_AC.get(0x00);
    w.bits(c, l);
  }
  return du[0];
}

function dhtSegment(cls, id, symbols, len) {
  const counts = new Array(16).fill(0);
  counts[len - 1] = symbols.length;
  return [cls << 4 | id, ...counts, ...symbols];
}

/** Encode an RGB buffer (w*h*3) as a baseline JPEG. */
export function encodeJpeg(rgb, w, h) {
  const out = [];
  const seg = (marker, data) => out.push(0xff, marker, (data.length + 2) >> 8, (data.length + 2) & 0xff, ...data);
  out.push(0xff, 0xd8);
  seg(0xe0, [0x4a, 0x46, 0x49, 0x46, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0]);
  seg(0xdb, [0, ...QUANT.table]);
  seg(0xc0, [8, h >> 8, h & 0xff, w >> 8, w & 0xff, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
  seg(0xc4, [...dhtSegment(0, 0, DC_SYMBOLS, 4), ...dhtSegment(1, 0, AC_SYMBOLS, 8)]);
  seg(0xda, [3, 1, 0x00, 2, 0x00, 3, 0x00, 0, 63, 0]);
  const wr = new BitWriter();
  const Y = new Float64Array(64), U = new Float64Array(64), V = new Float64Array(64);
  let dy = 0, du_ = 0, dv = 0;
  for (let by = 0; by < h; by += 8) {
    for (let bx = 0; bx < w; bx += 8) {
      for (let k = 0; k < 64; k++) {
        const x = Math.min(w - 1, bx + (k & 7));
        const y = Math.min(h - 1, by + (k >> 3));
        const p = (y * w + x) * 3;
        const r = rgb[p], g = rgb[p + 1], b = rgb[p + 2];
        Y[k] = 0.299 * r + 0.587 * g + 0.114 * b - 128;
        U[k] = -0.16874 * r - 0.33126 * g + 0.5 * b;
        V[k] = 0.5 * r - 0.41869 * g - 0.08131 * b;
      }
      dy = encodeBlock(wr, Y, dy);
      du_ = encodeBlock(wr, U, du_);
      dv = encodeBlock(wr, V, dv);
    }
  }
  wr.flush();
  return Buffer.concat([Buffer.from(out), Buffer.from(wr.bytes), Buffer.from([0xff, 0xd9])]);
}

// ====================================================================================================
// Test pattern
// ====================================================================================================

const BARS = [
  [192, 192, 192],
  [192, 192, 0],
  [0, 192, 192],
  [0, 192, 0],
  [192, 0, 192],
  [192, 0, 0],
  [0, 0, 192],
];
// 3×5 digit font (rows as 3-bit masks) plus ':' (index 10) and '-' (11).
const FONT = [
  [7, 5, 5, 5, 7],
  [2, 6, 2, 2, 7],
  [7, 1, 7, 4, 7],
  [7, 1, 7, 1, 7],
  [5, 5, 7, 1, 1],
  [7, 4, 7, 1, 7],
  [7, 4, 7, 5, 7],
  [7, 1, 1, 1, 1],
  [7, 5, 7, 5, 7],
  [7, 5, 7, 1, 7],
  [0, 2, 0, 2, 0],
  [0, 0, 7, 0, 0],
];

function rect(buf, w, h, x0, y0, rw, rh, c) {
  for (let y = Math.max(0, y0); y < Math.min(h, y0 + rh); y++)
    for (let x = Math.max(0, x0); x < Math.min(w, x0 + rw); x++) {
      const p = (y * w + x) * 3;
      buf[p] = c[0];
      buf[p + 1] = c[1];
      buf[p + 2] = c[2];
    }
}
function text(buf, w, h, str, x, y, scale, c) {
  for (const ch of str) {
    const g = ch === ":" ? FONT[10] : ch === "-" ? FONT[11] : FONT[Number(ch)];
    if (g) for (let r = 0; r < 5; r++) for (let col = 0; col < 3; col++) if (g[r] & (4 >> col)) rect(buf, w, h, x + col * scale, y + r * scale, scale, scale, c);
    x += 4 * scale;
  }
}

/** One frame: color bars shifted by the PTZ position, a moving box, a gradient strip, a clock and a frame counter. */
function frame(cam, w = 320, h = 180) {
  const buf = new Uint8Array(w * h * 3);
  if (cam && cam.off) {
    rect(buf, w, h, 0, 0, w, h, [24, 24, 28]);
    text(buf, w, h, "-- -- --", w / 2 - 60, h / 2 - 10, 4, [90, 90, 96]);
    return encodeJpeg(buf, w, h);
  }
  const n = cam ? cam.frames++ : 0;
  const pan = cam?.ptz ? cam.pos.pan : 0;
  const tilt = cam?.ptz ? cam.pos.tilt : 0;
  const zoom = cam?.ptz ? 1 + cam.pos.zoom : 1;
  const tint = cam?.tint ?? [0, 0, 0];
  const barsH = Math.round(h * 0.62);
  const barW = (w / BARS.length) * zoom;
  for (let y = 0; y < barsH; y++)
    for (let x = 0; x < w; x++) {
      const i = Math.floor(((((x + pan * w + tilt * 0.3 * y) / barW) % BARS.length) + BARS.length) % BARS.length);
      const c = BARS[i];
      const p = (y * w + x) * 3;
      buf[p] = Math.min(255, c[0] + tint[0]);
      buf[p + 1] = Math.min(255, c[1] + tint[1]);
      buf[p + 2] = Math.min(255, c[2] + tint[2]);
    }
  for (let y = barsH; y < h; y++)
    for (let x = 0; x < w; x++) {
      const v = Math.round((x / (w - 1)) * 255);
      const p = (y * w + x) * 3;
      buf[p] = v;
      buf[p + 1] = v;
      buf[p + 2] = v;
    }
  // Moving box (bounces horizontally) with a shadow.
  const span = w - 40;
  const t = n % (2 * span);
  const bx = t < span ? t : 2 * span - t;
  rect(buf, w, h, bx + 3, barsH - 34 + 3, 34, 34, [20, 20, 20]);
  rect(buf, w, h, bx, barsH - 34, 34, 34, [255, 255, 255]);
  // Clock + frame counter on a dark strip.
  rect(buf, w, h, 0, h - 30, w, 30, [16, 16, 20]);
  const d = new Date();
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  const ss = String(d.getSeconds()).padStart(2, "0");
  text(buf, w, h, `${hh}:${mm}:${ss}`, 8, h - 25, 4, [255, 255, 255]);
  text(buf, w, h, String(n % 100000).padStart(5, "0"), w - 5 * 16 - 4, h - 25, 4, [250, 204, 21]);
  return encodeJpeg(buf, w, h);
}

const LABEL_TINT = { person: [60, 0, 0], car: [0, 0, 70], dog: [0, 50, 0] };
const eventImageCache = new Map();
function eventImage(ev, kind) {
  const key = `${ev.id}:${kind}`;
  let img = eventImageCache.get(key);
  if (!img) {
    const w = kind === "thumbnail" ? 176 : 320;
    const h = kind === "thumbnail" ? 104 : 180;
    const cam = { frames: Math.round(ev.start_time) % 300, tint: LABEL_TINT[ev.label] ?? [30, 30, 30], ptz: false };
    img = frame(cam, w, h);
    eventImageCache.set(key, img);
  }
  return img;
}

// ====================================================================================================
// Entities, tokens, signatures
// ====================================================================================================

const token = () => randomBytes(24).toString("hex");

/** entity_id → camera runtime (tokens, PTZ position, frame counter). */
const cams = new Map();

const PRESETS = [
  { token: "1", name: "Gate", pos: { pan: 0, tilt: 0, zoom: 0 } },
  { token: "2", name: "Driveway", pos: { pan: 0.35, tilt: 0.2, zoom: 0.4 } },
  { token: "3", name: "Garden", pos: { pan: -0.4, tilt: -0.1, zoom: 0 } },
];

function camAttrs(id) {
  const c = cams.get(id);
  return { access_token: c.token, entity_picture: `/api/camera_proxy/${id}?token=${c.token}` };
}

function addCamera(id, attrs, area, extra = {}) {
  cams.set(id, { token: token(), prevToken: null, frames: 0, off: false, ptz: !!attrs.ptz, pos: { pan: 0, tilt: 0, zoom: 0 }, vel: { pan: 0, tilt: 0, zoom: 0 }, ...extra });
  ctx.add(id, "idle", { ...attrs, ...camAttrs(id) }, area);
}

const signatures = new Map(); // sig → { path, exp }

function sign(path, expires) {
  const sig = token();
  signatures.set(sig, { path, exp: Date.now() + expires * 1000 });
  return sig;
}

/** Request auth for the proxy endpoints: Bearer user, `?token=` (camera access token) or `?authSig=`. */
function authorized(user, url, path, entityId) {
  if (user) return true;
  const sig = url.searchParams.get("authSig");
  if (sig) {
    const s = signatures.get(sig);
    return !!s && s.exp > Date.now() && s.path === path;
  }
  const t = url.searchParams.get("token");
  const c = entityId && cams.get(entityId);
  return !!(t && c && (t === c.token || t === c.prevToken));
}

// ====================================================================================================
// Frigate events
// ====================================================================================================

const FRIGATE_CAMERA = "front_door";
const FRIGATE_ENTITY = "camera.front_door";
const LABELS = ["person", "car", "dog", "person", "person"];
let frigateEvents = [];

function makeEvent(start, label, ended = true) {
  const id = `${start.toFixed(6)}-${randomBytes(3).toString("hex")}`;
  const score = 0.6 + Math.random() * 0.38;
  return {
    id,
    camera: FRIGATE_CAMERA,
    label,
    sub_label: label === "person" && Math.random() < 0.3 ? "Alice" : null,
    score: Number(score.toFixed(3)),
    top_score: Number(Math.min(0.99, score + 0.04).toFixed(3)),
    start_time: start,
    end_time: ended ? start + 8 + Math.random() * 40 : null,
    zones: label === "car" ? ["driveway"] : Math.random() < 0.5 ? ["porch"] : ["porch", "walkway"],
    has_snapshot: true,
    has_clip: ended,
    thumbnail_path: `/api/frigate/events/${id}/thumbnail.jpg`,
    snapshot_path: `/api/frigate/events/${id}/snapshot.jpg`,
    clip_path: `/api/frigate/events/${id}/clip.mp4`,
    entity_id: FRIGATE_ENTITY,
  };
}

function seedFrigate() {
  const nowS = Date.now() / 1000;
  for (let i = 0; i < 14; i++) frigateEvents.push(makeEvent(nowS - 600 - i * 1700 - Math.random() * 600, LABELS[i % LABELS.length]));
  frigateEvents.sort((a, b) => b.start_time - a.start_time);
}

function fire(event_type, data) {
  const event = { event_type, data, time_fired: new Date().toISOString(), origin: "LOCAL", context: { id: String(Date.now()), user_id: null, parent_id: null } };
  for (const s of ctx?.sockets ?? []) {
    if (!s.authed || !s.camSubs) continue;
    for (const [id, t] of s.camSubs) if (t === event_type || t === undefined) s.ws.send(JSON.stringify({ id, type: "event", event }));
  }
}

function newFrigateEvent() {
  const ev = makeEvent(Date.now() / 1000, LABELS[Math.floor(Math.random() * LABELS.length)], false);
  frigateEvents.unshift(ev);
  frigateEvents = frigateEvents.slice(0, 60);
  fire("frigate_event", { type: "new", ...ev });
  ctx.setState("binary_sensor.front_door_person_occupancy", ev.label === "person" ? "on" : ctx.states.get("binary_sensor.front_door_person_occupancy")?.state ?? "off");
  if (ev.label === "person") ctx.setState("sensor.front_door_person_count", "1");
  setTimeout(() => {
    ev.end_time = Date.now() / 1000;
    ev.has_clip = true;
    fire("frigate_event", { type: "end", ...ev });
    if (ev.label === "person") {
      ctx.setState("binary_sensor.front_door_person_occupancy", "off");
      ctx.setState("sensor.front_door_person_count", "0");
    }
  }, 12_000);
}

// ====================================================================================================
// HTTP
// ====================================================================================================

const json = (res, status, body) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(body));
};
const jpeg = (res, buf) => {
  res.writeHead(200, { "Content-Type": "image/jpeg", "Cache-Control": "no-store", "Content-Length": buf.length });
  res.end(buf);
};

const ONVIF_DEVICES = [
  {
    endpoint: "urn:uuid:5f1e2a10-0000-4000-8000-a1b2c3d4e5f6",
    name: "Reolink E1 Zoom",
    hardware: "E1 Zoom",
    host: "192.168.1.64",
    port: 8000,
    xaddrs: ["http://192.168.1.64:8000/onvif/device_service"],
    scopes: ["onvif://www.onvif.org/name/Reolink_E1_Zoom", "onvif://www.onvif.org/hardware/E1_Zoom", "onvif://www.onvif.org/Profile/Streaming"],
  },
  {
    endpoint: "urn:uuid:2b9c7e40-0000-4000-8000-112233445566",
    name: "TP-Link Tapo C210",
    hardware: "C210",
    host: "192.168.1.71",
    port: 2020,
    xaddrs: ["http://192.168.1.71:2020/onvif/device_service"],
    scopes: ["onvif://www.onvif.org/name/TP-IPC", "onvif://www.onvif.org/hardware/C210", "onvif://www.onvif.org/Profile/Streaming"],
  },
  {
    endpoint: "urn:uuid:9a8b7c6d-0000-4000-8000-0f0e0d0c0b0a",
    name: "Hikvision DS-2CD2143G2",
    hardware: "DS-2CD2143G2-I",
    host: "192.168.1.80",
    port: 80,
    xaddrs: ["http://192.168.1.80/onvif/device_service"],
    scopes: ["onvif://www.onvif.org/name/HIKVISION", "onvif://www.onvif.org/hardware/DS-2CD2143G2-I", "onvif://www.onvif.org/Profile/Streaming"],
  },
];

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function cameraService(service, body) {
  let ids = body.entity_id ?? [];
  if (typeof ids === "string") ids = [ids];
  const changed = [];
  for (const id of ids) {
    const c = cams.get(id);
    const s = ctx.states.get(id);
    if (!c || !s) throw Object.assign(new Error(`Entity ${id} not found`), { status: 400 });
    let state = s.state;
    const attrs = {};
    switch (service) {
      case "turn_on":
        c.off = false;
        state = "streaming";
        break;
      case "turn_off":
        c.off = true;
        state = "off";
        break;
      case "enable_motion_detection":
        attrs.motion_detection = true;
        break;
      case "disable_motion_detection":
        attrs.motion_detection = false;
        break;
      case "snapshot":
      case "play_stream":
        break;
      case "record":
        state = "recording";
        setTimeout(() => !c.off && ctx.setState(id, "streaming"), Math.min(60, Number(body.duration ?? 10)) * 1000);
        break;
      default:
        throw Object.assign(new Error(`Service camera.${service} not found`), { status: 400 });
    }
    changed.push(ctx.setState(id, state, attrs));
  }
  return { changed_states: changed, response: null };
}

const DIR = { LEFT: -1, RIGHT: 1, UP: -1, DOWN: 1, ZOOM_OUT: -1, ZOOM_IN: 1 };
function ptzService(body) {
  const c = cams.get(body.entity_id);
  if (!c || !c.ptz) throw Object.assign(new Error(`${body.entity_id} has no PTZ`), { status: 400 });
  const speed = Number(body.speed ?? 0.5);
  switch (body.move_mode) {
    case "ContinuousMove":
      c.vel = { pan: (DIR[body.pan] ?? 0) * speed, tilt: (DIR[body.tilt] ?? 0) * speed, zoom: (DIR[body.zoom] ?? 0) * speed };
      if (body.continuous_duration) setTimeout(() => (c.vel = { pan: 0, tilt: 0, zoom: 0 }), Number(body.continuous_duration) * 1000);
      break;
    case "RelativeMove": {
      const dist = Number(body.distance ?? 0.1);
      c.pos.pan += (DIR[body.pan] ?? 0) * dist;
      c.pos.tilt += (DIR[body.tilt] ?? 0) * dist;
      c.pos.zoom = Math.max(0, Math.min(1, c.pos.zoom + (DIR[body.zoom] ?? 0) * dist));
      break;
    }
    case "GotoPreset": {
      const p = PRESETS.find((x) => x.token === String(body.preset));
      if (!p) throw Object.assign(new Error(`Unknown preset ${body.preset}`), { status: 400 });
      c.pos = { ...p.pos };
      break;
    }
    case "Stop":
      c.vel = { pan: 0, tilt: 0, zoom: 0 };
      break;
    default:
      c.pos = { pan: 0, tilt: 0, zoom: 0 };
  }
  return { changed_states: [], response: null };
}

/** Returns true when the request was handled. Runs before the server's own auth check. */
export async function camerasHttp({ url, seg, method, body, user, res, req }) {
  const path = "/api/" + seg.join("/");
  switch (seg[0]) {
    case "camera_proxy": {
      if (!authorized(user, url, path, seg[1])) return json(res, 401, { error: "unauthorized", message: "Unauthorized" }), true;
      const c = cams.get(seg[1]);
      if (!c) return json(res, 404, { error: "not_found", message: "Camera not found" }), true;
      jpeg(res, frame(c));
      return true;
    }
    case "camera_proxy_stream": {
      if (!authorized(user, url, path, seg[1])) return json(res, 401, { error: "unauthorized", message: "Unauthorized" }), true;
      const c = cams.get(seg[1]);
      if (!c) return json(res, 404, { error: "not_found", message: "Camera not found" }), true;
      const fps = Math.max(1, Math.min(10, Number(url.searchParams.get("fps") ?? 5) || 5));
      const boundary = "frame";
      res.writeHead(200, { "Content-Type": `multipart/x-mixed-replace; boundary=${boundary}`, "Cache-Control": "no-store", Connection: "close" });
      const push = () => {
        const buf = frame(c);
        res.write(`--${boundary}\r\nContent-Type: image/jpeg\r\nContent-Length: ${buf.length}\r\n\r\n`);
        res.write(buf);
        res.write("\r\n");
      };
      push();
      const timer = setInterval(push, 1000 / fps);
      req.on("close", () => clearInterval(timer));
      return true;
    }
    case "camera":
      if (seg[1] === "sign_path" && method === "POST") {
        if (!user) return json(res, 401, { error: "unauthorized", message: "Unauthorized" }), true;
        const p = String(body.path ?? "");
        if (!/^\/api\/(camera_proxy|camera_proxy_stream|webrtc|frigate)\//.test(p)) return json(res, 400, { error: "invalid", message: "Path not allowed" }), true;
        const expires = Math.max(1, Math.min(3600, Number(body.expires ?? 30)));
        const sig = sign(p.split("?")[0], expires);
        json(res, 200, { path: `${p}${p.includes("?") ? "&" : "?"}authSig=${sig}` });
        return true;
      }
      return false;
    case "frigate": {
      if (seg[1] !== "events") return false;
      if (seg[2] && seg[3]) {
        if (!authorized(user, url, path, null)) return json(res, 401, { error: "unauthorized", message: "Unauthorized" }), true;
        const ev = frigateEvents.find((e) => e.id === seg[2]);
        if (!ev) return json(res, 404, { error: "not_found", message: "Event not found" }), true;
        if (seg[3] === "thumbnail.jpg") return jpeg(res, eventImage(ev, "thumbnail")), true;
        if (seg[3] === "snapshot.jpg") return jpeg(res, eventImage(ev, "snapshot")), true;
        return json(res, 404, { error: "not_found", message: "mock: no clips" }), true;
      }
      return false; // event list: `frigate.get_events` service (assistant), no HTTP list
    }
    case "services":
      if (!user || method !== "POST") return false;
      try {
        if (seg[1] === "camera") return json(res, 200, cameraService(seg[2], body)), true;
        if (seg[1] === "onvif" && seg[2] === "ptz") return json(res, 200, ptzService(body)), true;
        if (seg[1] === "onvif" && seg[2] === "scan") return await sleep(3000), json(res, 200, { changed_states: [], response: { devices: ONVIF_DEVICES } }), true;
        if (seg[1] === "frigate" && seg[2] === "get_events") {
          const camera = String(body.camera ?? "").replace(/^camera\./, "") || null;
          const limit = Math.max(1, Math.min(100, Number(body.limit ?? 20) || 20));
          const events = frigateEvents.filter((e) => (!camera || e.camera === camera) && (!body.label || e.label === body.label)).slice(0, limit);
          return json(res, 200, { changed_states: [], response: { events } }), true;
        }
      } catch (e) {
        json(res, e.status ?? 500, { error: "service_error", message: e.message });
        return true;
      }
      return false;
    default:
      return false;
  }
}

// ====================================================================================================
// WebSocket: `api/webrtc/<entity_id>` (signalling stub) and frigate_event subscriptions
// ====================================================================================================

const rtcWss = new WebSocketServer({ noServer: true });

/** Handles `api/webrtc/*` upgrades; returns true when it took the socket. */
export function camerasUpgrade(req, socket, head) {
  const url = new URL(req.url, "http://x");
  const m = /\/api\/(webrtc\/.+)$/.exec(url.pathname);
  if (!m) return false;
  const sig = signatures.get(url.searchParams.get("authSig") ?? "");
  if (!sig || sig.exp < Date.now() || sig.path !== "/api/" + decodeURI(m[1])) {
    socket.write("HTTP/1.1 401 Unauthorized\r\n\r\n");
    socket.destroy();
    return true;
  }
  rtcWss.handleUpgrade(req, socket, head, (ws) => {
    ws.on("message", () => ws.send(JSON.stringify({ type: "error", value: "mock: no webrtc" })));
  });
  return true;
}

export function camerasWs(s, msg) {
  if (msg.type === "subscribe_events") {
    if (!s.camSubs) s.camSubs = new Map();
    s.camSubs.set(msg.id, msg.event_type);
  } else if (msg.type === "unsubscribe_events") s.camSubs?.delete(msg.subscription);
}

// ====================================================================================================
// Setup
// ====================================================================================================

export function registerCamerasMock(shared) {
  ctx = shared;
  const { integrations, add } = ctx;
  if (!integrations.some((i) => i.domain === "onvif")) {
    integrations.push({
      domain: "onvif",
      name: "ONVIF",
      description: "IP cameras over ONVIF: live view, snapshots, PTZ and events.",
      kind: "builtin",
      configured: true,
      config_schema: {
        type: "object",
        required: ["host"],
        properties: {
          host: { type: "string", title: "Host" },
          port: { type: "integer", title: "Port", default: 80, minimum: 1, maximum: 65535 },
          username: { type: "string", title: "Username" },
          password: { type: "string", title: "Password", format: "password" },
        },
      },
      entries: [{ entry_id: "onvif1", domain: "onvif", title: "Garage PTZ", options: { host: "192.168.1.60", port: 8000, username: "admin" }, state: "loaded" }],
    });
  }
  if (!integrations.some((i) => i.domain === "frigate")) {
    integrations.push({
      domain: "frigate",
      name: "Frigate",
      description: "Frigate NVR: cameras, object detection events, snapshots and clips.",
      kind: "builtin",
      configured: true,
      config_schema: { type: "object", required: ["url"], properties: { url: { type: "string", title: "Frigate URL", default: "http://frigate.local:5000" } } },
      entries: [{ entry_id: "frigate1", domain: "frigate", title: "Frigate", options: { url: "http://192.168.1.30:5000" }, state: "loaded" }],
    });
  }

  addCamera(
    "camera.driveway",
    { friendly_name: "Driveway", brand: "Generic", model_name: "MJPEG camera", motion_detection: false, supported_features: 1, stream_types: ["mjpeg"], frame_interval: 0.5 },
    "garden",
    { tint: [0, 0, 0] },
  );
  addCamera(
    "camera.living_room",
    {
      friendly_name: "Living room",
      brand: "go2rtc",
      model_name: "RTSP restream",
      motion_detection: true,
      supported_features: 3,
      frontend_stream_type: "web_rtc",
      stream_types: ["web_rtc", "mse", "mjpeg"],
      frame_interval: 0.1,
    },
    "living_room",
    { tint: [30, 10, 0] },
  );
  addCamera(
    "camera.garage_ptz",
    {
      friendly_name: "Garage PTZ",
      brand: "Reolink",
      model_name: "E1 Zoom",
      motion_detection: true,
      supported_features: 3,
      frontend_stream_type: "web_rtc",
      stream_types: ["mse", "mjpeg"],
      frame_interval: 0.2,
      ptz: true,
      ptz_presets: PRESETS.map(({ token: t, name }) => ({ token: t, name })),
    },
    null,
    { tint: [0, 20, 30] },
  );
  addCamera(
    FRIGATE_ENTITY,
    {
      friendly_name: "Front door",
      brand: "Frigate",
      model_name: "1280x720",
      motion_detection: true,
      supported_features: 3,
      frontend_stream_type: "web_rtc",
      stream_types: ["web_rtc", "mse", "mjpeg"],
      frame_interval: 0.2,
      frigate_camera: FRIGATE_CAMERA,
    },
    null,
    { tint: [25, 0, 25] },
  );
  ctx.setState("camera.living_room", "streaming");
  add("sensor.front_door_person_count", "0", { friendly_name: "Front door person count", icon: "mdi:account" });
  add("binary_sensor.front_door_person_occupancy", "off", { friendly_name: "Front door person occupancy", device_class: "occupancy" });
  add("sensor.front_door_camera_fps", "5.0", { friendly_name: "Front door camera FPS", unit_of_measurement: "fps" });
  add("switch.front_door_detect", "on", { friendly_name: "Front door detect" });
  add("switch.front_door_recordings", "on", { friendly_name: "Front door recordings" });
  add("switch.front_door_snapshots", "on", { friendly_name: "Front door snapshots" });
  seedFrigate();

  // PTZ motion (integrates the continuous-move velocity).
  setInterval(() => {
    for (const c of cams.values()) {
      if (!c.ptz) continue;
      c.pos.pan += c.vel.pan * 0.02;
      c.pos.tilt += c.vel.tilt * 0.02;
      c.pos.zoom = Math.max(0, Math.min(1, c.pos.zoom + c.vel.zoom * 0.02));
    }
  }, 50);
  // Rotate access tokens every 5 minutes (the previous one stays valid for one more period).
  setInterval(() => {
    for (const [id, c] of cams) {
      c.prevToken = c.token;
      c.token = token();
      const s = ctx.states.get(id);
      if (s) ctx.setState(id, s.state, camAttrs(id));
    }
  }, 5 * 60_000);
  // New Frigate event every ~45 s; expire old signatures.
  setInterval(newFrigateEvent, 45_000);
  setInterval(() => {
    const t = Date.now();
    for (const [k, v] of signatures) if (v.exp < t) signatures.delete(k);
  }, 60_000);
}
