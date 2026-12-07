// Typed client for the hub's MCP management endpoints (`api/mcp/*`) and the OAuth consent endpoints (`api/oauth/*`).
import { request } from "./client.ts";
import type { Dict } from "./types.ts";

export type McpScope = "read" | "control" | "admin";
export const MCP_SCOPES: McpScope[] = ["read", "control", "admin"];

export interface McpInfo {
  endpoint_lan: string;
  endpoint_remote: string | null;
  base_url_lan: string;
  base_url_remote: string | null;
  protocol_versions: string[];
  tool_count: number;
  scopes: McpScope[];
}

export interface McpToken {
  id: string;
  name: string;
  scope: McpScope;
  allow_sensitive: boolean;
  entities: string[];
  areas: string[];
  created_at: string;
  last_used_at: string | null;
  expires_at: string | null;
  kind: "long_lived" | "oauth_access";
  client: string | null;
}

export interface McpTokenCreate {
  name: string;
  scope: McpScope;
  allow_sensitive?: boolean;
  entities?: string[];
  areas?: string[];
  expires_days?: number;
}

export interface McpCreatedToken {
  id: string;
  name: string;
  scope: McpScope;
  token: string;
}

export type McpAuditStatus = "ok" | "error" | "denied" | "confirmation_required" | "rate_limited";

export interface McpAuditRow {
  id: string;
  at: string;
  source: "mcp" | "assistant" | "ui";
  user_id: string;
  user: string | null;
  token_name: string | null;
  client: string | null;
  tool: string;
  args: Dict;
  status: McpAuditStatus;
  error: string | null;
  duration_ms: number;
}

export interface McpConfirmation {
  id: string;
  created_at: string;
  expires_at: string;
  source: string;
  user: string | null;
  token_name: string | null;
  client: string | null;
  tool: string;
  summary: string;
  args: Dict;
}

export interface McpApproveResult {
  ok: boolean;
  result?: unknown;
  error?: string;
}

export interface OAuthRequest {
  id: string;
  client_name: string;
  client_id: string;
  redirect_host: string;
  scope: McpScope;
  max_scope: McpScope;
}

const enc = encodeURIComponent;

export const mcpApi = {
  info: () => request<McpInfo>("mcp/info"),
  tokens: () => request<McpToken[]>("mcp/tokens"),
  createToken: (body: McpTokenCreate) => request<McpCreatedToken>("mcp/tokens", { method: "POST", body }),
  deleteToken: (id: string) => request<Dict>(`mcp/tokens/${enc(id)}`, { method: "DELETE" }),
  audit: (limit = 100) => request<McpAuditRow[]>("mcp/audit", { query: { limit: String(limit) } }),
  confirmations: () => request<McpConfirmation[]>("mcp/confirmations"),
  approve: (id: string) => request<McpApproveResult>(`mcp/confirmations/${enc(id)}/approve`, { method: "POST" }),
  deny: (id: string) => request<Dict>(`mcp/confirmations/${enc(id)}/deny`, { method: "POST" }),
  oauthRequest: (id: string) => request<OAuthRequest>(`oauth/requests/${enc(id)}`),
  oauthDecide: (id: string, body: { approve: boolean; scope?: McpScope; allow_sensitive?: boolean }) =>
    request<{ redirect_to: string }>(`oauth/requests/${enc(id)}`, { method: "POST", body }),
};

/** Scopes up to and including `max` (scopes are ordered read < control < admin). */
export function scopesUpTo(max: McpScope): McpScope[] {
  return MCP_SCOPES.slice(0, MCP_SCOPES.indexOf(max) + 1);
}

export function scopeLabel(s: McpScope): string {
  return s === "read" ? "Read only" : s === "control" ? "Control devices" : "Admin";
}

/** Copy text to the clipboard; false when the browser refuses. */
export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

// ---------- AI result hints (rendered as chat chips) ----------

/** Rich hint attached to a tool result (`tool` stream events' `output.ui_hint`, `Reply.hints`, MCP `structuredContent.ui_hint`). */
export type UiHint =
  | { kind: "entities_changed"; entities: { entity_id: string; name: string; state: string }[] }
  | { kind: "automation_saved"; id: string; alias: string; created: boolean; undo_id: string | null }
  | { kind: "config_changed"; summary: string; undo_id: string | null }
  | { kind: "confirmation_required"; confirmation_id: string; summary: string; expires_at: string }
  | { kind: "undone"; summary: string }
  /** Assistant drafted (draft_id) or changed (draft_id null = stored plan) the house plan: show a preview card. */
  | { kind: "house_plan"; draft_id: string | null; floors?: number; rooms?: number };

export const aiApi = {
  undo: (undo_id: string) => request<{ ok: boolean; summary: string }>("ai/undo", { method: "POST", body: { undo_id } }),
};

const HINT_KINDS = new Set(["entities_changed", "automation_saved", "config_changed", "confirmation_required", "undone", "house_plan"]);

function isHint(v: unknown): v is UiHint {
  return !!v && typeof v === "object" && HINT_KINDS.has((v as { kind?: unknown }).kind as string);
}

/** Hints from tool calls (`output.ui_hint`, or `output.structuredContent.ui_hint`); unknown shapes are skipped. */
export function hintsFromTools(tools: readonly { output: unknown }[]): UiHint[] {
  const out: UiHint[] = [];
  for (const t of tools) {
    const o = t.output as { ui_hint?: unknown; structuredContent?: { ui_hint?: unknown } } | null | undefined;
    const h = o?.ui_hint ?? o?.structuredContent?.ui_hint;
    if (isHint(h)) out.push(h);
  }
  // Several plan edits in one answer: one preview of the latest state is enough.
  const lastPlan = out.findLastIndex((h) => h.kind === "house_plan");
  return out.filter((h, i) => h.kind !== "house_plan" || i === lastPlan);
}
