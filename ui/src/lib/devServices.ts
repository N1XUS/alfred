// i18n: strict
// Developer tools › Actions: service ids, a form schema from the hub's field hints, and the call body with a target.
// Pure: unit-tested by `npm test`.
import type { Dict, JSONSchema, ServiceDesc } from "../api/types.ts";
import { parseAny } from "./devYaml.ts";

/** `light.turn_on` */
export const serviceId = (d: { domain: string; service: string }) => `${d.domain}.${d.service}`;

/** `light.turn_on` → ["light", "turn_on"]; null when it is not `domain.service`. */
export function splitService(id: string): [string, string] | null {
  const m = /^([a-z0-9_]+)\.([a-z0-9_]+)$/.exec(id.trim());
  return m ? [m[1]!, m[2]!] : null;
}

/** Picker options, sorted by id; the label is the service's name when it has one. */
export function serviceOptions(list: readonly ServiceDesc[]): { id: string; label?: string }[] {
  return list
    .map((d) => ({ id: serviceId(d), label: d.name && d.name !== d.service ? `${serviceId(d)} · ${d.name}` : undefined }))
    .sort((a, b) => a.id.localeCompare(b.id));
}

const RANGE_RE = /^(-?\d+(?:\.\d+)?)\s*-\s*(-?\d+(?:\.\d+)?)$/;
const ENUM_RE = /^[a-z0-9_]+(?:\|[a-z0-9_]+)+$/;
const NUMERIC_HINT = /^(seconds|minutes|hours|kelvin|percent|%|ms)$/i;

/**
 * A form field from the hub's hint (`description` is often a range "0-255", choices "short|long", a list shape
 * "[r,g,b]" or a unit "seconds"; `example` gives the type). `x-json` fields take JSON / YAML text.
 */
export function fieldSchema(name: string, field: { description?: string; example?: unknown; required?: boolean }): JSONSchema {
  const desc = (field.description ?? "").trim();
  const base: JSONSchema = { title: name, description: desc || undefined };
  if (field.example !== undefined) base.examples = [typeof field.example === "string" ? field.example : JSON.stringify(field.example)];
  if (name === "entity_id") return { ...base, type: "array", format: "entities" };
  const ex = field.example;
  const range = RANGE_RE.exec(desc);
  if (range) {
    const [min, max] = [Number(range[1]), Number(range[2])];
    const integer = Number.isInteger(min) && Number.isInteger(max);
    return { ...base, type: integer ? "integer" : "number", minimum: min, maximum: max };
  }
  if (ENUM_RE.test(desc)) return { ...base, type: "string", enum: desc.split("|") };
  if (typeof ex === "number" || NUMERIC_HINT.test(desc)) return { ...base, type: "number" };
  if (typeof ex === "boolean") return { ...base, type: "boolean" };
  if ((ex !== null && typeof ex === "object") || desc.startsWith("[") || desc.startsWith("{")) return { ...base, type: "string", "x-json": true };
  return { ...base, type: "string" };
}

/** The form schema of a service (fields in the hub's order). */
export function serviceSchema(desc: ServiceDesc | undefined): JSONSchema {
  const properties: Record<string, JSONSchema> = {};
  const required: string[] = [];
  for (const [k, f] of Object.entries(desc?.fields ?? {})) {
    properties[k] = fieldSchema(k, f);
    if (f.required) required.push(k);
  }
  return { type: "object", properties, required };
}

/** Form values → service data: empty fields dropped, `x-json` text parsed (kept as text when it does not parse). */
export function coerceFormData(schema: JSONSchema, values: Dict): Dict {
  const out: Dict = {};
  for (const [k, v] of Object.entries(values)) {
    if (v === undefined || v === null || v === "" || (Array.isArray(v) && !v.length)) continue;
    const p = schema.properties?.[k];
    if (p?.["x-json"] && typeof v === "string") {
      try {
        out[k] = parseAny(v);
      } catch {
        out[k] = v;
      }
    } else out[k] = v;
  }
  return out;
}

/** The form values for data (the inverse of `coerceFormData` for `x-json` fields). */
export function formValues(schema: JSONSchema, data: Dict): Dict {
  const out: Dict = {};
  for (const [k, v] of Object.entries(data)) out[k] = schema.properties?.[k]?.["x-json"] && typeof v !== "string" ? JSON.stringify(v) : v;
  return out;
}

export interface TargetPick {
  entity_id: string[];
  area_id: string[];
  device_id: string[];
}

export const emptyTarget = (): TargetPick => ({ entity_id: [], area_id: [], device_id: [] });

export const hasTarget = (pick: TargetPick) => pick.entity_id.length + pick.area_id.length + pick.device_id.length > 0;

const asList = (v: unknown): string[] => (Array.isArray(v) ? v.map(String) : typeof v === "string" && v ? [v] : []);

/**
 * The POST body of `/api/services/{domain}/{service}`: the data, plus a `target` merging the picker with any
 * `target` the data already has (union, no duplicates). No target key when nothing is targeted.
 */
export function buildCallBody(data: Dict, pick: TargetPick): Dict {
  if (!hasTarget(pick)) return data;
  const prev = data.target && typeof data.target === "object" && !Array.isArray(data.target) ? (data.target as Dict) : {};
  const target: Dict = { ...prev };
  for (const k of ["entity_id", "area_id", "device_id"] as const) {
    const merged = [...new Set([...asList(prev[k]), ...pick[k]])];
    if (merged.length) target[k] = merged;
  }
  return { ...data, target };
}

/** Entity domains the target picker suggests for a service: its own domain, any for `homeassistant.*`. */
export function targetDomains(domain: string, entityDomains: readonly string[]): string[] {
  return entityDomains.includes(domain) ? [domain] : [];
}
