// Setup steps of an ESPHome board (POST /api/flows, docs/api.md § Setup flows): any 44-character key ending in "=" works.
import { randomUUID } from "node:crypto";

const flows = new Map();
const NAMES = ["presence", "screen", "voice", "bluetooth", "entities"];
const field = (n, extra = {}) => ({ type: "boolean", title: n, i18n: { title: `integrations.esphome.field.${n}`, ...(n === "entities" ? {} : { description: `integrations.esphome.field.${n}_hint` }) }, description: n === "entities" ? undefined : n, ...extra });

function address(f, errors = {}, i18nErrors = {}) {
  const properties = {
    host: { type: "string", title: "Host / IP", default: f.data.host, i18n: { title: "flows.field.host" } },
    port: { type: "integer", title: "Port", default: 6053, i18n: { title: "flows.field.port" } },
    encryption_key: { type: "string", title: "Encryption key", format: "password", i18n: { title: "integrations.esphome.field.encryption_key" } },
  };
  return { type: "form", step_id: "user", step: 1, total_steps: 2, title: "Connect", description: "Key", errors, i18n: { title: "flows.esphome.connect", description: "flows.esphome.user", errors: i18nErrors }, schema: { type: "object", required: ["host"], properties } };
}

function features(f, areas, name) {
  const now = f.entry?.options;
  const properties = Object.fromEntries(NAMES.map((n) => [n, field(n, { default: now ? now[n] !== false : n !== "voice" })]));
  if (f.entry) {
    const tile = (x, y, entity) => ({ kind: "tile", x, y, w: 2, h: 2, entity });
    const automatic = {
      pages: [[{ kind: "clock", x: 0, y: 0, w: 2, h: 1 }, { kind: "weather", x: 2, y: 0, w: 2, h: 1 }, tile(0, 1, "light.floor_lamp"), tile(2, 1, "light.hallway"), tile(0, 3, "cover.living_blinds"), { kind: "temperature", x: 0, y: 5, w: 3, h: 1 }, { kind: "mic", x: 3, y: 5, w: 1, h: 1 }]],
      rest: [{ kind: "clock", x: 0, y: 0, w: 4, h: 2 }, { kind: "curve", x: 0, y: 2, w: 4, h: 2 }, { kind: "weather", x: 0, y: 4, w: 2, h: 1 }, { kind: "temperature", x: 2, y: 4, w: 2, h: 1 }, { kind: "days", x: 0, y: 5, w: 4, h: 1 }],
    };
    const own = (n, extra) => ({ title: n, "x-visible": { screen: [true] }, i18n: { title: `integrations.esphome.field.${n}`, ...(extra.description ? { description: `integrations.esphome.field.${n}_hint` } : {}) }, ...extra });
    properties.layout = own("layout", { type: "object", description: "layout", format: "panel-layout", default: now.layout ?? null, "x-automatic": automatic });
    properties.dim_after = own("dim_after", { type: "number", description: "dim", minimum: 0.2, maximum: 1440, default: now.dim_after ?? 1 });
    properties.dim_level = own("dim_level", { type: "integer", minimum: 1, maximum: 100, default: now.dim_level ?? 6 });
    properties.off_after = own("off_after", { type: "number", description: "off", minimum: 0, maximum: 1440, default: now.off_after ?? 0, "x-above": "dim_after" });
    properties.screen_wake = field("screen_wake", { default: now.screen_wake === true, "x-visible": { screen: [true] } });
  }
  // A board just added over USB (AddBoard): it has no name of its own.
  if (!f.entry && f.source === "discovery") properties.name = { type: "string", title: "Name", default: name, i18n: { title: "integrations.esphome.field.name" } };
  properties.area = { type: "string", title: "Room", enum: areas.map((a) => a.id), enumNames: areas.map((a) => a.name), default: now?.area || areas[0]?.id, i18n: { title: "integrations.esphome.field.area" } };
  const own = f.entry ? {} : { title: "What for", step: 2, total_steps: 2, can_go_back: true };
  return { type: "form", step_id: f.entry ? "options" : "features", ...own, last_step: true, description: name, i18n: { title: "flows.esphome.what_for", description: "flows.esphome.features", params: { name } }, schema: { type: "object", properties } };
}

/** Answers `/api/flows…`; null: not one of these flows. */
export function flowsApi(method, id, body, { integrations, areas }) {
  const esphome = integrations.find((i) => i.domain === "esphome");
  const view = (f, r) => ((f.shown = r), { flow_id: f.id, handler: "esphome", source: f.source, ...r });
  if (!id) {
    const entry = body.entry_id ? esphome.entries.find((e) => e.entry_id === body.entry_id) : null;
    if (!entry && body.handler !== "esphome") return null;
    const f = { id: randomUUID(), source: body.source, entry, data: { ...body.prefill } };
    flows.set(f.id, f);
    return view(f, entry ? features(f, areas, entry.title) : address(f));
  }
  const f = flows.get(id);
  if (!f) return null;
  if (method === "DELETE") return flows.delete(id), {};
  if (method === "GET") return view(f, f.shown);
  if (body.back) return view(f, address(f));
  if (f.shown.step_id === "user") {
    Object.assign(f.data, body.input);
    const key = String(body.input.encryption_key ?? "");
    const wrong = f.source === "discovery" && !key ? null : !key ? "key_needed" : /^.{43}=$/.test(key) ? null : "key_format";
    return view(f, wrong ? address(f, { encryption_key: wrong }, { encryption_key: `flows.esphome.${wrong}` }) : features(f, areas, "Hall board"));
  }
  flows.delete(id);
  const chosen = { ...Object.fromEntries(NAMES.map((n) => [n, body.input[n] === true])), area: body.input.area ?? "", ...(f.entry ? { layout: body.input.layout ?? null, dim_after: body.input.dim_after, dim_level: body.input.dim_level, off_after: body.input.off_after } : {}), screen_wake: body.input.screen_wake === true };
  let entry = f.entry;
  if (entry) Object.assign(entry.options, chosen);
  else {
    entry = { entry_id: randomUUID(), domain: "esphome", title: body.input.name || "Hall board", options: { ...f.data, ...chosen, encryption_key: "••••••••", mac: "08:3a:f2:00:00:01" }, state: "loaded", error: null };
    esphome.entries.push(entry);
    esphome.configured = true;
  }
  return view(f, { type: "create_entry", title: entry.title, data: {}, entry });
}
