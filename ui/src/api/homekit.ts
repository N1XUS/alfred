// HomeKit Bridge entry status and actions. Setup code, QR payload and controller ids are only sent to admins.
import { request } from "./client.ts";
import type { ConfigEntry } from "./types.ts";

interface HomeKitAccessory {
  aid: number;
  entity_id: string;
  name: string;
  kind: string;
  /** Lock, alarm, garage door, valve, script or scene: explicit opt-in, needs the "acts as" user. */
  sensitive?: boolean;
}

export interface HomeKitStatus {
  entry_id: string;
  name: string;
  port: number;
  mode: "bridge" | "accessory";
  entity_id: string | null;
  paired: boolean;
  pairing_id: string;
  config_num: number;
  category: number;
  connections: number;
  accessories: HomeKitAccessory[];
  /** TVs matched by the bridge filter that need their own accessory-mode entry. */
  needs_accessory_mode: string[];
  /** Entities left out by the 150-accessory limit. */
  truncated: number;
  /** Admin only. */
  setup_code?: string;
  /** Admin only: `X-HM://…` payload for the pairing QR code. */
  setup_uri?: string;
  /** Admin only. */
  controllers?: { id: string; admin: boolean }[];
  /** Admin only: sensitive entities the filter matches but that are not opted in. */
  withheld?: string[];
  /** Admin only: the user controller writes act as (`found: false`: deleted / expired), null = none. */
  act_as?: { id: string; name: string | null; found: boolean } | null;
}

const enc = encodeURIComponent;

export const homekitApi = {
  status: (entryId: string) => request<HomeKitStatus>(`homekit/${enc(entryId)}`),
  reset: (entryId: string) => request<HomeKitStatus>(`homekit/${enc(entryId)}/reset`, { method: "POST", body: {} }),
  createAccessory: (entityId: string) => request<ConfigEntry>("homekit/accessory", { method: "POST", body: { entity_id: entityId } }),
};
