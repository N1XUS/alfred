// Replace a device (docs/replace-device.md): which devices to offer, same kind first. What really moves is decided by
// the hub (`device.replace` with dry_run).
import type { Device, EntityEntry, State } from "../api/types.ts";

export interface ReplacePair {
  entity_id: string;
  name: string;
  new_entity_id: string;
  new_name: string;
}

export interface ReplaceLeft {
  entity_id: string;
  name: string;
  reason: "no_match" | "no_unique_id" | "ambiguous";
  candidates?: string[];
}

type Named = { id: string; name: string };

/** Answer of `device.replace`; the last three only after a real run. */
export interface ReplaceReport {
  dry_run: boolean;
  pairs: ReplacePair[];
  not_matched: { old: ReplaceLeft[]; new: ReplaceLeft[] };
  references: { automations: Named[]; scripts: Named[]; dashboards: Named[] };
  new_in_use: (Named & { kind: string })[];
  failed?: string[];
  undo_id?: string;
  summary?: string;
}

/** Phones are paired and removed in Settings, not replaced here. */
const PHONE = "mobile_app";

type Lookup = (entityId: string) => State | undefined;

/** What a device can do, as `domain.device_class` (or `domain`) of its entities. */
function kinds(deviceId: string, entries: readonly EntityEntry[], state: Lookup): Set<string> {
  const out = new Set<string>();
  for (const e of entries) {
    if (e.device_id !== deviceId) continue;
    const cls = state(e.entity_id)?.attributes.device_class;
    const domain = e.entity_id.split(".")[0]!;
    out.add(typeof cls === "string" ? `${domain}.${cls}` : domain);
  }
  return out;
}

export function canReplace(d: Pick<Device, "platform">): boolean {
  return d.platform !== PHONE;
}

/** Devices that could take the place of `oldId`: those sharing most of its kinds first, then by name. */
export function replacements(oldId: string, devices: readonly Device[], entries: readonly EntityEntry[], state: Lookup): Device[] {
  const want = kinds(oldId, entries, state);
  return devices
    .filter((d) => d.id !== oldId && canReplace(d))
    .map((d) => {
      const has = kinds(d.id, entries, state);
      const shared = [...want].filter((k) => has.has(k)).length;
      return { d, size: has.size, score: shared / Math.max(1, new Set([...want, ...has]).size) };
    })
    .filter((x) => x.size > 0)
    .sort((a, b) => b.score - a.score || a.d.name.localeCompare(b.d.name))
    .map((x) => x.d);
}
