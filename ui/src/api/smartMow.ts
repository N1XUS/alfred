// Smart mowing (hub `smart_mow` services): mow in dry hours, skip wet days, send the mower home in rain.
import { api } from "./client.ts";

export interface SmartMower {
  entity_id: string;
  name: string;
  enabled: boolean;
  /** Alfred starts the mower; false = only sends it home in rain. */
  schedule: boolean;
  /** ISO weekdays, 1 = Monday. */
  days: number[];
  /** "HH:MM" local */
  start: string;
  until: string;
  hours: number;
  rain_mm: number;
  dry_hours: number;
  frost_c: number;
  weather_entity: string | null;
}

export interface SmartMowerView {
  mower: SmartMower;
  state: string | null;
  today: {
    date: string | null;
    status: "waiting" | "held" | "started" | "skipped";
    /** Local ISO time of the planned (or actual) start. */
    planned: string | null;
    reason: string;
    /** `reason` as a hub text (render with `hubDeep`) */
    i18n?: { reason?: unknown } | null;
    docked_at: string | null;
    overridden: boolean;
  };
}

export async function getSmartMowing(): Promise<SmartMowerView[]> {
  const r = await api.callService("smart_mow", "get", {});
  return (r.response as { mowers: SmartMowerView[] }).mowers;
}

export async function setSmartMowing(data: Partial<SmartMower> & { entity_id: string }): Promise<void> {
  await api.callService("smart_mow", "set", data);
}

export async function removeSmartMowing(entityId: string): Promise<void> {
  await api.callService("smart_mow", "remove", { entity_id: entityId });
}
