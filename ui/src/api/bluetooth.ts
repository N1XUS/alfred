// Bluetooth LE (admin only): scanners (local adapters + ESPHome Bluetooth proxies) and the devices they hear.
// The Bluetooth page polls GET /api/bluetooth every few seconds while it is visible.
import { request } from "./client.ts";

export type BtScannerKind = "local" | "esphome_proxy";
export type BtScannerState = "scanning" | "starting" | "idle" | "failed" | "disconnected" | "unsupported";
export type BtScanMode = "passive" | "active";

export interface BtScanner {
  /** "hci0" or "esphome:<mac>" */
  id: string;
  name: string;
  kind: BtScannerKind;
  state: BtScannerState;
  mode: BtScanMode | null;
  error: string | null;
  connectable: boolean;
  /** Total advertisements received. */
  advertisements: number;
  /** Devices currently seen by this scanner. */
  devices: number;
  last_seen: string | null;
  slots: { free: number; limit: number } | null;
  /** e.g. passive_scan, active_connections, raw_advertisements, state_and_mode */
  features: string[];
  /** The scanner's own Bluetooth MAC. */
  address: string | null;
}

export interface BtDeviceSource {
  source: string;
  name: string;
  rssi: number;
  last_seen: string;
}

export interface BtDevice {
  address: string;
  name: string | null;
  rssi: number;
  /** Scanner id with the best signal. */
  source: string;
  source_name: string;
  sources: BtDeviceSource[];
  first_seen: string;
  last_seen: string;
  connectable: boolean;
  tx_power: number | null;
  /** Company id (decimal string) → hex payload. */
  manufacturer_data: Record<string, string>;
  /** 128-bit service UUID → hex payload. */
  service_data: Record<string, string>;
  service_uuids: string[];
  /** Last raw advertisement (when the source provides raw advertisements). */
  raw: string | null;
  /** Integration domains whose matchers match. */
  matched: string[];
  /** Domain of the config entry handling it, if any. */
  configured: string | null;
  /** Usable with /api/discovery/{id}/flow. */
  discovery_id: string | null;
}

export interface BtAdvertisement {
  time: string;
  source: string;
  rssi: number;
  manufacturer_data: Record<string, string>;
  service_data: Record<string, string>;
  raw: string | null;
}

export interface BtDeviceDetail extends BtDevice {
  /** Newest first, at most 20. */
  history: BtAdvertisement[];
}

export interface BluetoothStatus {
  scanners: BtScanner[];
  devices: BtDevice[];
}

const enc = encodeURIComponent;

export const bluetoothApi = {
  status: () => request<BluetoothStatus>("bluetooth"),
  device: (address: string) => request<BtDeviceDetail>(`bluetooth/devices/${enc(address)}`),
};

// ---------- display helpers ----------

/** Bluetooth SIG company identifiers commonly seen in homes (decimal id → name). */
export const COMPANY_NAMES: Record<number, string> = {
  0x0006: "Microsoft",
  0x004c: "Apple",
  0x0075: "Samsung",
  0x00e0: "Google",
  0x0157: "Huami",
  0x038f: "Xiaomi",
  0x0499: "Ruuvi Innovations",
  0x0969: "Woan Technology (SwitchBot)",
  0x0a12: "Qingping",
  0xec88: "Govee",
};

/** Well-known 16-bit service UUIDs (lowercase, 4 hex digits). */
export const SERVICE_NAMES: Record<string, string> = {
  "180f": "Battery",
  "180a": "Device Information",
  "181a": "Environmental Sensing (ATC / pvvx)",
  fcd2: "BTHome v2",
  "181c": "BTHome v1 (unencrypted)",
  "181e": "BTHome v1 (encrypted)",
  fe95: "Xiaomi MiBeacon",
  fd3d: "SwitchBot",
  fef3: "Google",
  fe9f: "Google",
  fd6f: "Exposure Notification",
};

const BASE_UUID_TAIL = "-0000-1000-8000-00805f9b34fb";

/** "0000fcd2-0000-1000-8000-00805f9b34fb" → "fcd2"; other UUIDs unchanged (lowercase). */
export function shortUuid(uuid: string): string {
  const u = uuid.toLowerCase();
  return u.length === 36 && u.startsWith("0000") && u.endsWith(BASE_UUID_TAIL) ? u.slice(4, 8) : u;
}

export function uuidLabel(uuid: string): string {
  const s = shortUuid(uuid);
  const name = SERVICE_NAMES[s];
  return s.length === 4 ? `0x${s.toUpperCase()}${name ? ` · ${name}` : ""}` : s;
}

export function companyLabel(id: string | number): string {
  const n = typeof id === "number" ? id : Number(id);
  if (!Number.isFinite(n)) return String(id);
  const name = COMPANY_NAMES[n];
  return `0x${n.toString(16).padStart(4, "0").toUpperCase()}${name ? ` · ${name}` : ""}`;
}

/** "a4c1388d" → "a4 c1 38 8d", with a double space every 8 bytes. */
export function groupHex(hex: string | null | undefined): string {
  const clean = (hex ?? "").replace(/[^0-9a-f]/gi, "").toLowerCase();
  const bytes = clean.match(/.{1,2}/g) ?? [];
  const groups: string[] = [];
  for (let i = 0; i < bytes.length; i += 8) groups.push(bytes.slice(i, i + 8).join(" "));
  return groups.join("  ");
}

export function byteCount(hex: string | null | undefined): number {
  return Math.ceil((hex ?? "").replace(/[^0-9a-f]/gi, "").length / 2);
}
