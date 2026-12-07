// Zigbee2MQTT (admin only): bridge + device list, network map and the `zigbee2mqtt.*` services.
// Kept fresh by the Zigbee page (`zigbee2mqtt_updated` WebSocket event → refreshZigbee()).
// Service helpers go through the REST client directly (not store.callService) so callers get Z2M's error text.
import { signal } from "@rivetjs/reactivity";
import { request } from "./client.ts";
import type { Dict, ServiceCallResult } from "./types.ts";

export type Z2mBridgeState = "online" | "offline" | "unknown";
export type Z2mDeviceType = "Coordinator" | "Router" | "EndDevice";
export type Z2mInterviewState = "PENDING" | "IN_PROGRESS" | "SUCCESSFUL" | "FAILED";

export interface Z2mBridge {
  base_topic: string;
  state: Z2mBridgeState;
  version: string | null;
  commit: string | null;
  coordinator: { type: string | null; ieee_address: string | null; revision: string | null } | null;
  network: { channel: number | null; pan_id: number | null; extended_pan_id: string | number | null } | null;
  log_level: string | null;
  permit_join: boolean;
  /** Epoch milliseconds when pairing closes, or null. */
  permit_join_end: number | null;
  restart_required: boolean;
  frontend_url: string | null;
}

export interface Z2mUpdate {
  state: "idle" | "available" | "updating" | string;
  installed_version: number | null;
  latest_version: number | null;
  /** 0-100 while updating. */
  progress: number | null;
  /** Seconds left while updating. */
  remaining: number | null;
}

export interface Z2mDevice {
  ieee_address: string;
  friendly_name: string;
  type: Z2mDeviceType;
  network_address: number | null;
  model: string | null;
  vendor: string | null;
  description: string | null;
  model_id: string | null;
  manufacturer: string | null;
  power_source: string | null;
  software_build_id: string | null;
  date_code: string | null;
  supported: boolean;
  disabled: boolean;
  interview_state: Z2mInterviewState | string;
  lqi: number | null;
  battery: number | null;
  last_seen: string | null;
  availability: "online" | "offline" | null;
  update: Z2mUpdate | null;
  device_id: string | null;
  frontend_url: string | null;
  triggers: { type: string; subtype: string }[];
}

export interface Z2mEventData {
  friendly_name?: string;
  ieee_address?: string;
  status?: "started" | "successful" | "failed" | string;
  supported?: boolean;
  definition?: { model?: string; vendor?: string; description?: string } | null;
  [k: string]: unknown;
}

export type Z2mEventType = "device_joined" | "device_interview" | "device_announce" | "device_leave";

export interface Z2mEvent {
  time: string;
  type: Z2mEventType | string;
  data: Z2mEventData;
}

export interface Z2mStatus {
  configured: boolean;
  mqtt_connected?: boolean;
  bridge: Z2mBridge | null;
  devices: Z2mDevice[];
  events: Z2mEvent[];
}

/** Payload of the `zigbee2mqtt_event` bus event. */
export interface Z2mLiveEvent {
  type: Z2mEventType | string;
  data: Z2mEventData;
}

export interface Z2mMapEndpoint {
  ieeeAddr: string;
  networkAddress?: number;
}

export interface Z2mMapNode {
  ieeeAddr: string;
  friendlyName: string;
  type: Z2mDeviceType | string;
  networkAddress: number;
  lastSeen: number | string | null;
  [k: string]: unknown;
}

export interface Z2mMapLink {
  source: Z2mMapEndpoint;
  target: Z2mMapEndpoint;
  /** Z2M 1.x also sends these. */
  sourceIeeeAddr?: string;
  targetIeeeAddr?: string;
  lqi: number;
  depth: number;
  relationship: number;
  [k: string]: unknown;
}

export interface Z2mNetworkMap {
  nodes: Z2mMapNode[];
  links: Z2mMapLink[];
}

/** Source / target IEEE of a map link (new shape first, Z2M 1.x fallback). */
export function linkEnds(l: Z2mMapLink): [string, string] {
  return [l.source?.ieeeAddr ?? l.sourceIeeeAddr ?? "", l.target?.ieeeAddr ?? l.targetIeeeAddr ?? ""];
}

/** Seconds; 254 is Z2M's maximum. */
export const PERMIT_JOIN_MAX = 254;

const svc = (service: string, data: Dict = {}) =>
  request<ServiceCallResult>(`services/zigbee2mqtt/${encodeURIComponent(service)}`, { method: "POST", body: data });

export const zigbeeApi = {
  status: () => request<Z2mStatus>("zigbee2mqtt"),
  networkMap: (routes = false) => request<Z2mNetworkMap>("zigbee2mqtt/networkmap", { method: "POST", body: { routes } }),
  /** 0 closes pairing. `device`: a router to join through. */
  permitJoin: (duration = PERMIT_JOIN_MAX, device?: string) => svc("permit_join", { duration, ...(device ? { device } : {}) }),
  rename: (device: string, name: string, homeassistantRename = true) => svc("rename", { device, name, homeassistant_rename: homeassistantRename }),
  remove: (device: string, force = false, block = false) => svc("remove", { device, force, block }),
  reconfigure: (device: string) => svc("reconfigure", { device }),
  interview: (device: string) => svc("interview", { device }),
  otaCheck: async (device: string) => {
    const r = await svc("ota_check", { device });
    const res = (r?.response ?? {}) as { update_available?: boolean };
    return { updateAvailable: !!res.update_available };
  },
  otaUpdate: (device: string) => svc("ota_update", { device }),
  setOptions: (options: Dict) => svc("set_options", { options }),
  deviceOptions: (device: string, options: Dict) => svc("device_options", { device, options }),
  healthCheck: () => svc("health_check"),
  restart: () => svc("restart"),
};

/** null until first loaded. */
export const zigbeeStatus = signal<Z2mStatus | null>(null);
/** Last load error (null when the last load succeeded). */
export const zigbeeError = signal<string | null>(null);

let inflight: Promise<void> | null = null;
let again = false;

/** Re-fetch `GET api/zigbee2mqtt`; concurrent calls coalesce (one extra fetch if asked again mid-flight). */
export function refreshZigbee(): Promise<void> {
  if (inflight) {
    again = true;
    return inflight;
  }
  const p: Promise<void> = zigbeeApi
    .status()
    .then((s) => {
      zigbeeStatus.set(s);
      zigbeeError.set(null);
    })
    .catch((err: unknown) => {
      zigbeeError.set(err instanceof Error ? err.message : String(err));
    })
    .finally(() => {
      inflight = null;
      if (again) {
        again = false;
        void refreshZigbee();
      }
    });
  inflight = p;
  return p;
}
