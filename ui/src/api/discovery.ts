// Discovered-devices inbox (admin only): REST calls plus one shared list that the Integrations page and the nav
// badge both read. Kept fresh by DiscoveryLive (the `discovery_updated` WebSocket event).
import { computed, signal } from "@rivetjs/reactivity";
import { request } from "./client.ts";
import type { Dict, Plugin } from "./types.ts";

export type DiscoverySource = "mdns" | "ssdp" | "tuya" | "mqtt" | "bluetooth";

export interface Discovered {
  /** `domain:unique_id` */
  id: string;
  domain: string;
  /** Integration / plugin display name. */
  integration: string;
  kind: "builtin" | "plugin";
  name: string;
  host: string | null;
  port: number | null;
  unique_id: string;
  sources: DiscoverySource[];
  properties: Record<string, string>;
  first_seen: string;
  last_seen: string | null;
  ignored: boolean;
}

/** Pre-filled config flow; submitted through the normal entry (or plugin options) endpoints. */
export interface DiscoveryFlow {
  discovery_id: string;
  domain: string;
  kind: "builtin" | "plugin";
  title: string;
  options: Dict;
  /** Set when the flow edits an existing entry (single-instance integrations such as Tuya). */
  entry_id: string | null;
}

const enc = encodeURIComponent;

export const discoveryApi = {
  list: () => request<Discovered[]>("discovery"),
  scan: () => request<Dict>("discovery/scan", { method: "POST" }),
  ignore: (id: string) => request<Dict>(`discovery/${enc(id)}/ignore`, { method: "POST" }),
  unignore: (id: string) => request<Dict>(`discovery/${enc(id)}/ignore`, { method: "DELETE" }),
  flow: (id: string) => request<DiscoveryFlow>(`discovery/${enc(id)}/flow`, { method: "POST" }),
  setPluginOptions: (id: string, options: Dict) => request<Plugin>(`plugins/${enc(id)}/options`, { method: "PUT", body: options }),
};

/** null until first loaded (or for non-admins). */
export const discovered = signal<Discovered[] | null>(null);
/** Unconfigured, not ignored: the nav badge. */
export const discoveredCount = computed(() => (discovered() ?? []).filter((d) => !d.ignored).length);

let inflight: Promise<void> | null = null;

export function refreshDiscovered(): Promise<void> {
  if (inflight) return inflight;
  const p: Promise<void> = discoveryApi
    .list()
    .then((l) => {
      discovered.set(l);
    })
    .catch(() => undefined)
    .finally(() => {
      inflight = null;
    });
  inflight = p;
  return p;
}
