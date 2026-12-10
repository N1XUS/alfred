// Z-Wave JS and Matter admin panels (per config entry): network status, inclusion / commissioning, node actions.
// Backend: GET /api/{zwave_js|matter}/{entry_id}, POST /api/{zwave_js|matter}/{entry_id}/{action}.
// i18n: strict
import { t } from "../lib/i18n.ts";
import { request } from "./client.ts";

// ---------------------------------------------------------------- Z-Wave

type ZwaveNodeStatus = "unknown" | "asleep" | "awake" | "dead" | "alive";

export interface ZwaveNode {
  node_id: number;
  name: string;
  user_name: string;
  location: string;
  manufacturer: string;
  product: string;
  product_label: string;
  firmware_version: string;
  status: ZwaveNodeStatus;
  ready: boolean;
  interview_stage: string;
  security: string | null;
  is_controller: boolean;
  is_listening: boolean | null;
  is_routing: boolean | null;
  device_class: string | null;
  device_id: string | null;
  entities: string[];
}

export type ZwaveInclusion =
  | { state: "idle" }
  | { state: "including"; strategy: string }
  | { state: "node_found"; node_id: number | null }
  | { state: "grant_security_classes"; requested: number[]; client_side_auth: boolean }
  | { state: "validate_dsk"; dsk: string }
  | { state: "securing" }
  | { state: "added"; node_id: number; low_security: boolean; low_security_reason: string | null }
  | { state: "failed"; reason: string }
  | { state: "excluding" }
  | { state: "removed"; node_id: number };

export interface ZwaveStatus {
  entry_id: string;
  url: string;
  connected: boolean;
  error: string | null;
  server: { server_version: string | null; driver_version: string | null; schema: number | null };
  controller: {
    home_id: string | null;
    own_node_id: number | null;
    sdk_version: string | null;
    firmware_version: string | null;
    rf_region: number | null;
    supports_smart_start: boolean;
  };
  inclusion: ZwaveInclusion;
  heal: { active: boolean; progress: Record<string, string> };
  nodes: ZwaveNode[];
}

export interface ZwaveConfigParam {
  key: string;
  parameter: number | string;
  bitmask: number | string | null;
  label: string;
  description: string | null;
  type: string;
  value: unknown;
  min: number | null;
  max: number | null;
  default: unknown;
  unit: string | null;
  writeable: boolean;
  readable: boolean;
  states: { value: number; label: string }[];
  allow_manual_entry: boolean;
}

export type ZwaveStrategy = "default" | "s2" | "s0" | "insecure";

/** Z-Wave security classes; `label` / `description` are getters (`devices.zwave.security.<key>[_hint]`), read them while rendering. */
const securityClass = (id: number, key: string) => ({
  id,
  get label() {
    return t(`devices.zwave.security.${key}`);
  },
  get description() {
    return t(`devices.zwave.security.${key}_hint`);
  },
});
export const SECURITY_CLASSES: { id: number; readonly label: string; readonly description: string }[] = [
  securityClass(2, "s2_access"),
  securityClass(1, "s2_auth"),
  securityClass(0, "s2_unauth"),
  securityClass(7, "s0"),
];

const zpath = (entry: string, action = "") => `zwave_js/${encodeURIComponent(entry)}${action ? `/${action}` : ""}`;
const zpost = <T = unknown>(entry: string, action: string, body: object = {}) => request<T>(zpath(entry, action), { method: "POST", body });

export const zwaveApi = {
  status: (entry: string) => request<ZwaveStatus>(zpath(entry)),
  beginInclusion: (entry: string, strategy: ZwaveStrategy) => zpost<ZwaveInclusion>(entry, "begin_inclusion", { strategy }),
  stopInclusion: (entry: string) => zpost<ZwaveInclusion>(entry, "stop_inclusion"),
  grant: (entry: string, classes: number[], clientSideAuth: boolean) =>
    zpost<ZwaveInclusion>(entry, "grant_security_classes", { security_classes: classes, client_side_auth: clientSideAuth }),
  validateDsk: (entry: string, pin: string) => zpost<ZwaveInclusion>(entry, "validate_dsk", { pin }),
  provisionSmartStart: (entry: string, qr: string) => zpost(entry, "provision_smart_start", { qr }),
  resetInclusion: (entry: string) => zpost<ZwaveInclusion>(entry, "reset_inclusion"),
  beginExclusion: (entry: string) => zpost<ZwaveInclusion>(entry, "begin_exclusion"),
  stopExclusion: (entry: string) => zpost<ZwaveInclusion>(entry, "stop_exclusion"),
  heal: (entry: string) => zpost(entry, "heal_network"),
  stopHeal: (entry: string) => zpost(entry, "stop_heal_network"),
  healNode: (entry: string, node_id: number) => zpost<{ success: boolean }>(entry, "heal_node", { node_id }),
  removeFailed: (entry: string, node_id: number) => zpost(entry, "remove_failed_node", { node_id }),
  refreshNode: (entry: string, node_id: number) => zpost(entry, "refresh_node", { node_id }),
  pingNode: (entry: string, node_id: number) => zpost<{ responded: boolean }>(entry, "ping_node", { node_id }),
  renameNode: (entry: string, node_id: number, name: string, location: string) => zpost(entry, "rename_node", { node_id, name, location }),
  getConfig: (entry: string, node_id: number) => zpost<{ node_id: number; status: ZwaveNodeStatus; params: ZwaveConfigParam[] }>(entry, "get_config", { node_id }),
  setConfig: (entry: string, node_id: number, parameter: number | string, bitmask: number | string | null, value: unknown) =>
    zpost(entry, "set_config", { node_id, parameter, bitmask, value }),
  reconnect: (entry: string) => zpost(entry, "reconnect"),
};

// ---------------------------------------------------------------- Matter

interface MatterThreadInfo {
  role: string | null;
  network_name: string | null;
  channel: number | null;
  pan_id: number | null;
  ext_pan_id: string | null;
}

export interface MatterNode {
  node_id: number;
  name: string;
  vendor: string | null;
  product: string | null;
  sw_version: string | null;
  serial: string | null;
  available: boolean;
  is_bridge: boolean;
  bridged: { endpoint: number; name: string; reachable: boolean | null }[];
  date_commissioned: string | null;
  last_interview: string | null;
  device_types: string[];
  network_type: string | null;
  thread: MatterThreadInfo | null;
  device_id: string | null;
  entities: string[];
}

export interface MatterShare {
  node_id: number;
  setup_pin_code: number | string | null;
  setup_manual_code: string | null;
  setup_qr_code: string | null;
}

export interface MatterStatus {
  entry_id: string;
  url: string;
  connected: boolean;
  error: string | null;
  server: {
    sdk_version: string | null;
    schema_version: number | null;
    fabric_id: number | null;
    compressed_fabric_id: string | null;
    wifi_credentials_set: boolean | null;
    thread_credentials_set: boolean | null;
    bluetooth_enabled: boolean | null;
  };
  thread: {
    credentials_set: boolean | null;
    networks: { network_name: string | null; ext_pan_id: string | null; channel: number | null; pan_id: number | null; nodes: number; routers: number }[];
  };
  last_share: MatterShare | null;
  nodes: MatterNode[];
}

const mpath = (entry: string, action = "") => `matter/${encodeURIComponent(entry)}${action ? `/${action}` : ""}`;
const mpost = <T = unknown>(entry: string, action: string, body: object = {}) => request<T>(mpath(entry, action), { method: "POST", body });

export const matterApi = {
  status: (entry: string) => request<MatterStatus>(mpath(entry)),
  commission: (entry: string, code: string, networkOnly: boolean) => mpost<{ node_id: number | null }>(entry, "commission", { code, network_only: networkOnly }),
  share: (entry: string, node_id: number) => mpost<MatterShare>(entry, "open_commissioning_window", { node_id }),
  remove: (entry: string, node_id: number) => mpost(entry, "remove_node", { node_id }),
  interview: (entry: string, node_id: number) => mpost(entry, "interview_node", { node_id }),
  ping: (entry: string, node_id: number) => mpost<Record<string, boolean>>(entry, "ping_node", { node_id }),
  setWifi: (entry: string, ssid: string, credentials: string) => mpost(entry, "set_wifi_credentials", { ssid, credentials }),
  setThreadDataset: (entry: string, dataset: string) => mpost(entry, "set_thread_dataset", { dataset }),
  reconnect: (entry: string) => mpost(entry, "reconnect"),
};

/** Decode a Matter QR code ("MT:…") from an image with the browser's BarcodeDetector (Chromium, Safari 17+). */
export async function decodeQrImage(file: File): Promise<string | null> {
  const Detector = (globalThis as { BarcodeDetector?: new (o: { formats: string[] }) => { detect(src: ImageBitmapSource): Promise<{ rawValue: string }[]> } })
    .BarcodeDetector;
  if (!Detector) throw new Error(t("devices.matter.qr_unsupported"));
  const bitmap = await createImageBitmap(file);
  try {
    const found = await new Detector({ formats: ["qr_code"] }).detect(bitmap);
    return found.map((f) => f.rawValue).find((v) => v.startsWith("MT:")) ?? found[0]?.rawValue ?? null;
  } finally {
    bitmap.close();
  }
}
