// Setup flows (docs/api.md § Setup flows), plugin config entries and diagnostics downloads (docs/diagnostics.md).
import { rawRequest, request } from "./client.ts";
import type { ConfigEntry, Dict, JSONSchema } from "./types.ts";

interface FlowBase {
  flow_id: string;
  /** Integration or plugin domain. */
  handler: string;
  source: string;
  /** 1-based number of the step shown (flows in progress). */
  step?: number;
  /** A previous step can be shown again (`flowsApi.back`). */
  can_go_back?: boolean;
}

/** Multi-step forms and menus: step header and how many steps there are in all, when known. */
interface StepInfo {
  title?: string;
  total_steps?: number;
}

export type FlowStep =
  | (FlowBase & {
      type: "form";
      step_id: string;
      schema: JSONSchema;
      /** field (or `base`) → message */
      errors?: Record<string, string>;
      description?: string;
      placeholders?: Record<string, unknown>;
      last_step?: boolean;
    } & StepInfo)
  | (FlowBase & StepInfo & { type: "menu"; step_id: string; options: { id: string; label: string }[]; description?: string })
  | (FlowBase & { type: "progress"; step_id: string; progress_action: string; description?: string })
  | (FlowBase & { type: "external"; step_id: string; url: string; description?: string })
  | (FlowBase & { type: "create_entry"; title: string; data: Dict; entry?: ConfigEntry | null })
  | (FlowBase & { type: "abort"; reason: string; description?: string });

const enc = encodeURIComponent;

/** Entry flows: bound to an existing entry (same id, entities kept). */
export type EntryFlowSource = "reauth" | "reconfigure" | "options";

/**
 * This hub's OAuth callback as the browser reaches it (sign-ins run by the hub, also inside a flow).
 * Spotify apps were registered with the older Spotify-only address, which the hub still accepts:
 * keep using it so existing apps need no change at the provider.
 */
export const oauthRedirectUri = (domain?: string) =>
  new URL(domain === "spotify" ? "api/spotify/callback" : "api/oauth2/callback", location.href).toString();

export const flowsApi = {
  start: (handler: string, prefill?: Dict, source?: string) =>
    request<FlowStep>("flows", {
      method: "POST",
      body: { handler, source: source ?? (prefill ? "discovery" : "user"), prefill: prefill ?? {}, redirect_uri: oauthRedirectUri(handler) },
    }),
  /** `domain`: the entry's integration (picks the OAuth callback it was registered with). */
  startEntry: (entryId: string, source: EntryFlowSource, domain?: string) =>
    request<FlowStep>("flows", { method: "POST", body: { source, entry_id: entryId, redirect_uri: oauthRedirectUri(domain) } }),
  /** Finish a flow's sign-in with the pasted redirect URL (the provider could not reach the hub). */
  completeSignIn: (url: string) => request<{ flow?: boolean }>("oauth2/complete", { method: "POST", body: { url } }),
  get: (id: string) => request<FlowStep>(`flows/${enc(id)}`),
  step: (id: string, input: Dict | null, nextStepId?: string) =>
    request<FlowStep>(`flows/${enc(id)}`, { method: "POST", body: { input, next_step_id: nextStepId } }),
  /** Show the previous step again (values entered there kept). */
  back: (id: string) => request<FlowStep>(`flows/${enc(id)}`, { method: "POST", body: { back: true } }),
  abort: (id: string) => request<Dict>(`flows/${enc(id)}`, { method: "DELETE" }),
  updatePluginEntry: (entryId: string, body: { title?: string; options?: Dict; enabled?: boolean }) =>
    request<ConfigEntry>(`plugin_entries/${enc(entryId)}`, { method: "PUT", body }),
  deletePluginEntry: (entryId: string) => request<Dict>(`plugin_entries/${enc(entryId)}`, { method: "DELETE" }),
};

/** Download a plugin's redacted diagnostics (optionally for one entry) as a JSON file. */
export async function downloadDiagnostics(pluginId: string, entryId?: string): Promise<void> {
  const res = await rawRequest(`plugins/${enc(pluginId)}/diagnostics`, { query: entryId ? { entry_id: entryId } : undefined });
  save(await res.blob(), `${pluginId}${entryId ? `-${entryId}` : ""}-diagnostics.json`);
}

/** Download any config entry's redacted diagnostics (built-in or plugin entry; docs/diagnostics.md). */
export async function downloadEntryDiagnostics(entry: { entry_id: string; domain: string }): Promise<void> {
  const res = await rawRequest(`diagnostics/config_entry/${enc(entry.entry_id)}`);
  save(await res.blob(), attachmentName(res) ?? `alfred-diagnostics-config_entry-${entry.domain}-${entry.entry_id}.json`);
}

/** Download one device's redacted diagnostics (registry entry, entities, 24 h summary, its integration). */
export async function downloadDeviceDiagnostics(deviceId: string): Promise<void> {
  const res = await rawRequest(`diagnostics/device/${enc(deviceId)}`);
  save(await res.blob(), attachmentName(res) ?? `alfred-diagnostics-device-${deviceId}.json`);
}

/** Download the whole hub's redacted diagnostics (Settings → System). */
export async function downloadHubDiagnostics(): Promise<void> {
  const res = await rawRequest("diagnostics/hub");
  save(await res.blob(), attachmentName(res) ?? "alfred-diagnostics-hub.json");
}

/** File name from `Content-Disposition: attachment; filename="…"`. */
function attachmentName(res: Response): string | undefined {
  return /filename="([^"]+)"/.exec(res.headers.get("content-disposition") ?? "")?.[1];
}

function save(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
