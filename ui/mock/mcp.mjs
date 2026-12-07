// Dev-only mock of the hub's MCP management + OAuth consent endpoints (Settings → AI & MCP, confirmations sheet,
// `#/oauth?request=demo`, chat chips' Undo). In-memory; a pending confirmation re-appears every ~40 s.
// Hook: `mcpHttp({ seg, method, body, user, res, url })` in the HTTP handler after auth.
import { randomBytes, randomUUID } from "node:crypto";

const json = (res, status, body) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(body));
};
const fail = (res, status, message, code = "error") => json(res, status, { error: { code, message } });
const iso = (offsetMs = 0) => new Date(Date.now() + offsetMs).toISOString();
const SCOPES = ["read", "control", "admin"];

const tokens = [
  {
    id: "mt1",
    name: "Claude Code (laptop)",
    scope: "control",
    allow_sensitive: false,
    entities: [],
    areas: [],
    created_at: iso(-12 * 86400_000),
    last_used_at: iso(-25 * 60_000),
    expires_at: null,
    kind: "long_lived",
    client: null,
  },
  {
    id: "mt2",
    name: "claude.ai",
    scope: "read",
    allow_sensitive: false,
    entities: [],
    areas: [],
    created_at: iso(-3 * 86400_000),
    last_used_at: iso(-2 * 3600_000),
    expires_at: iso(27 * 86400_000),
    kind: "oauth_access",
    client: "Claude",
  },
];

const TOOLS = [
  ["get_state", { entity_id: "light.living_room" }],
  ["list_entities", { domain: "light" }],
  ["call_service", { domain: "light", service: "turn_on", entity_id: "light.kitchen" }],
  ["get_history", { entity_id: "sensor.outdoor_temperature", hours: 24 }],
  ["call_service", { domain: "lock", service: "unlock", entity_id: "lock.front_door" }],
  ["search_entities", { query: "bedroom" }],
];
const STATUSES = ["ok", "ok", "ok", "ok", "error", "confirmation_required", "denied", "ok", "rate_limited"];
const audit = Array.from({ length: 24 }, (_, i) => {
  const [tool, args] = TOOLS[i % TOOLS.length];
  const status = tool === "call_service" && args.domain === "lock" ? "confirmation_required" : STATUSES[i % STATUSES.length];
  const viaClaude = i % 3 !== 0;
  return {
    id: `a${i}`,
    at: iso(-i * 7 * 60_000 - 30_000),
    source: i % 7 === 6 ? "assistant" : "mcp",
    user_id: "u1",
    user: "Alex Morgan",
    token_name: viaClaude ? "Claude Code (laptop)" : "claude.ai",
    client: viaClaude ? null : "Claude",
    tool,
    args,
    status,
    error: status === "error" ? "entity not found" : status === "denied" ? "scope read does not allow call_service" : null,
    duration_ms: 3 + ((i * 37) % 180),
  };
});

let confirmations = [];
let nextConfirmationAt = Date.now() + 4000;
function tickConfirmations() {
  const now = Date.now();
  confirmations = confirmations.filter((c) => Date.parse(c.expires_at) > now);
  if (!confirmations.length && now >= nextConfirmationAt) {
    confirmations.push({
      id: randomUUID(),
      created_at: iso(),
      expires_at: iso(120_000),
      source: "mcp",
      user: "Alex Morgan",
      token_name: "Claude Code (laptop)",
      client: "Claude Code",
      tool: "call_service",
      summary: "Unlock Front door",
      args: { domain: "lock", service: "unlock", entity_id: "lock.front_door" },
    });
  }
}
function settle(id) {
  const c = confirmations.find((x) => x.id === id);
  confirmations = confirmations.filter((x) => x.id !== id);
  nextConfirmationAt = Date.now() + 40_000;
  return c;
}
function logAudit(c, status, user) {
  audit.unshift({
    id: randomUUID(),
    at: iso(),
    source: c.source,
    user_id: user.id,
    user: user.name,
    token_name: c.token_name,
    client: c.client,
    tool: c.tool,
    args: c.args,
    status,
    error: null,
    duration_ms: 12,
  });
  audit.length = Math.min(audit.length, 200);
}

const oauthRequests = new Map();
const undone = new Set();
function oauthDemo() {
  return { id: "demo", client_name: "Claude", client_id: "claude-ai", redirect_host: "claude.ai", scope: "control", max_scope: "control" };
}

/** Returns true when the request was handled. `user` is the authenticated user (handler runs after auth). */
export async function mcpHttp({ seg, method, body, user, res, url }) {
  if (seg[0] === "oauth" && seg[1] === "requests" && seg[2]) {
    const id = seg[2];
    const r = oauthRequests.get(id) ?? (id === "demo" ? oauthDemo() : null);
    if (!r) return (fail(res, 404, "Unknown or expired authorization request", "not_found"), true);
    if (method === "GET") return (json(res, 200, r), true);
    if (method === "POST") {
      const base = "https://claude.ai/api/mcp/auth_callback";
      if (!body.approve) return (json(res, 200, { redirect_to: `${base}?error=access_denied&state=mock` }), true);
      const scope = SCOPES.includes(body.scope) && SCOPES.indexOf(body.scope) <= SCOPES.indexOf(r.max_scope) ? body.scope : r.scope;
      tokens.push({
        id: randomUUID(),
        name: r.client_name,
        scope,
        allow_sensitive: !!body.allow_sensitive,
        entities: [],
        areas: [],
        created_at: iso(),
        last_used_at: null,
        expires_at: iso(30 * 86400_000),
        kind: "oauth_access",
        client: r.client_name,
      });
      return (json(res, 200, { redirect_to: `${base}?code=mock-${randomBytes(6).toString("hex")}&state=mock` }), true);
    }
    return false;
  }
  // POST /api/ai/undo { undo_id } → { ok, summary } (chat chips' Undo)
  if (seg[0] === "ai" && seg[1] === "undo" && method === "POST") {
    const id = String(body.undo_id ?? "");
    if (!id) return (fail(res, 400, "undo_id is required", "invalid"), true);
    if (undone.has(id)) return (json(res, 200, { ok: false, summary: "Already undone" }), true);
    undone.add(id);
    return (json(res, 200, { ok: true, summary: id.startsWith("auto") ? "Automation change reverted" : "Change reverted" }), true);
  }
  if (seg[0] !== "mcp") return false;

  // GET /api/mcp/info
  if (seg[1] === "info" && method === "GET") {
    return (
      json(res, 200, {
        endpoint_lan: "http://alfred.local:8123/api/mcp",
        endpoint_remote: "https://relay.alfred.example/h/demo-hub/api/mcp",
        base_url_lan: "http://alfred.local:8123",
        base_url_remote: "https://relay.alfred.example/h/demo-hub",
        protocol_versions: ["2025-06-18", "2025-03-26"],
        tool_count: 23,
        scopes: SCOPES,
      }),
      true
    );
  }

  if (seg[1] === "tokens") {
    if (!seg[2] && method === "GET") return (json(res, 200, tokens), true);
    if (!seg[2] && method === "POST") {
      const name = String(body.name ?? "").trim();
      if (!name) return (fail(res, 400, "name is required", "invalid"), true);
      if (!SCOPES.includes(body.scope)) return (fail(res, 400, "invalid scope", "invalid"), true);
      if (body.scope === "admin" && !user.is_admin) return (fail(res, 403, "Only admins can create admin tokens", "forbidden"), true);
      const days = Number(body.expires_days);
      const t = {
        id: randomUUID(),
        name,
        scope: body.scope,
        allow_sensitive: !!body.allow_sensitive,
        entities: body.entities ?? [],
        areas: body.areas ?? [],
        created_at: iso(),
        last_used_at: null,
        expires_at: days > 0 ? iso(days * 86400_000) : null,
        kind: "long_lived",
        client: null,
      };
      tokens.push(t);
      return (json(res, 200, { id: t.id, name: t.name, scope: t.scope, token: `alfred_mcp_${randomBytes(18).toString("base64url")}` }), true);
    }
    if (seg[2] && method === "DELETE") {
      const i = tokens.findIndex((t) => t.id === seg[2]);
      if (i < 0) return (fail(res, 404, "Token not found", "not_found"), true);
      tokens.splice(i, 1);
      return (json(res, 200, {}), true);
    }
    return false;
  }

  if (seg[1] === "audit" && method === "GET") {
    if (!user.is_admin) return (fail(res, 403, "Admin only", "forbidden"), true);
    const limit = Math.max(1, Math.min(500, Number(url?.searchParams?.get("limit")) || 100));
    return (json(res, 200, audit.slice(0, limit)), true);
  }

  if (seg[1] === "confirmations") {
    tickConfirmations();
    if (!seg[2] && method === "GET") return (json(res, 200, confirmations), true);
    if (seg[2] && method === "POST" && (seg[3] === "approve" || seg[3] === "deny")) {
      const c = settle(seg[2]);
      if (!c) return (fail(res, 404, "Confirmation not found or expired", "not_found"), true);
      logAudit(c, seg[3] === "approve" ? "ok" : "denied", user);
      return (json(res, 200, seg[3] === "approve" ? { ok: true, result: { changed_states: [] } } : {}), true);
    }
    return false;
  }
  return false;
}

// ---- WebSocket push (mcp_confirmation_created / _resolved), like the hub's bus events
const wsSubs = new Set(); // { s, id, type }
let lastIds = "";
setInterval(() => {
  tickConfirmations();
  const ids = confirmations.map((c) => c.id).join(",");
  if (ids === lastIds) return;
  const type = confirmations.length && !lastIds.split(",").includes(confirmations[0].id) ? "mcp_confirmation_created" : "mcp_confirmation_resolved";
  lastIds = ids;
  for (const sub of wsSubs) {
    if (sub.type !== type) continue;
    try {
      sub.s.ws.send(JSON.stringify({ id: sub.id, type: "event", event: { event_type: type, data: { id: confirmations[0]?.id ?? null } } }));
    } catch {
      wsSubs.delete(sub);
    }
  }
}, 2000).unref();

/** Track `subscribe_events` for the confirmation events (call from the mock's WS handler). */
export function mcpWs(s, msg) {
  if (msg.type === "subscribe_events" && String(msg.event_type).startsWith("mcp_confirmation_")) wsSubs.add({ s, id: msg.id, type: msg.event_type });
  else if (msg.type === "unsubscribe_events") for (const sub of wsSubs) if (sub.s === s && sub.id === msg.subscription) wsSubs.delete(sub);
}
