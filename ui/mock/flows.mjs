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
    properties.tiles = { type: "array", title: "tiles", description: "tiles", format: "entities", "x-domains": ["light", "climate", "switch", "fan", "cover", "scene", "script"], "x-visible": { screen: [true] }, default: now.tiles ?? [], i18n: { title: "integrations.esphome.field.tiles", description: "integrations.esphome.field.tiles_hint" } };
    properties.screen_wake = field("screen_wake", { default: now.screen_wake === true, "x-visible": { screen: [true] } });
  }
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
    const wrong = !key ? "key_needed" : /^.{43}=$/.test(key) ? null : "key_format";
    return view(f, wrong ? address(f, { encryption_key: wrong }, { encryption_key: `flows.esphome.${wrong}` }) : features(f, areas, "Hall board"));
  }
  flows.delete(id);
  const chosen = { ...Object.fromEntries(NAMES.map((n) => [n, body.input[n] === true])), area: body.input.area ?? "", tiles: body.input.tiles ?? [], screen_wake: body.input.screen_wake === true };
  let entry = f.entry;
  if (entry) Object.assign(entry.options, chosen);
  else {
    entry = { entry_id: randomUUID(), domain: "esphome", title: "Hall board", options: { ...f.data, ...chosen, encryption_key: "••••••••", mac: "08:3a:f2:00:00:01" }, state: "loaded", error: null };
    esphome.entries.push(entry);
    esphome.configured = true;
  }
  return view(f, { type: "create_entry", title: entry.title, data: {}, entry });
}
