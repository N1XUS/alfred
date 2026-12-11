// Typed client for the hub's MCP management endpoints (`api/mcp/*`) and the OAuth consent endpoints (`api/oauth/*`).
import { request } from "./client.ts";
import type { Dict } from "./types.ts";

export type McpScope = "read" | "control" | "admin";
const MCP_SCOPES: McpScope[] = ["read", "control", "admin"];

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

interface McpTokenCreate {
  name: string;
  scope: McpScope;
  allow_sensitive?: boolean;
  entities?: string[];
  areas?: string[];
  expires_days?: number;
}

interface McpCreatedToken {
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

interface McpApproveResult {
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

// ---------- AI result hints (rendered as chat chips) ----------

export { answerHints, chipEntities, hintsFromTools, isHint, HINT_KINDS, MAX_CARDS_PER_KIND, MAX_ENTITY_CHIPS } from "./hints.ts";
export type { AnswerHint, UiHint } from "./hints.ts";

export const aiApi = {
  undo: (undo_id: string) => request<{ ok: boolean; summary: string }>("ai/undo", { method: "POST", body: { undo_id } }),
};
