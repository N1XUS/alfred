// Setup flows (docs/api.md § Setup flows), plugin config entries and plugin diagnostics.
import { rawRequest, request } from "./client.ts";
import type { ConfigEntry, Dict, JSONSchema } from "./types.ts";

interface FlowBase {
  flow_id: string;
  /** Integration or plugin domain. */
  handler: string;
  source: string;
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
    })
  | (FlowBase & { type: "menu"; step_id: string; options: { id: string; label: string }[]; description?: string })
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

/** Download any config entry's redacted diagnostics (built-in or plugin entry). */
export async function downloadEntryDiagnostics(entry: { entry_id: string; domain: string }): Promise<void> {
  const res = await rawRequest(`integrations/entries/${enc(entry.entry_id)}/diagnostics`);
  save(await res.blob(), `${entry.domain}-${entry.entry_id}-diagnostics.json`);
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

/** Human text for common abort reasons. */
export function abortText(reason: string, description?: string): string {
  if (description) return description;
  const known: Record<string, string> = {
    already_configured: "This is already set up.",
    single_instance_allowed: "Only one of these can be set up.",
    no_devices_found: "No devices found on the network.",
    plugin_not_ready: "The plugin is not running. Start it under Plugins and try again.",
    use_oauth_connect: "Sign in with the account button instead.",
    create_failed: "The entry could not be created.",
    update_failed: "The changes could not be saved.",
    flow_error: "The setup failed. Check the logs for details.",
    timeout: "The setup timed out.",
  };
  return known[reason] ?? reason.replace(/_/g, " ");
}
