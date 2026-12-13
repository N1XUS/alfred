// WebSocket connection (`api/websocket`) with auth, auto-reconnect (exponential backoff) and a reactive entity store
// fed by `subscribe_entities`. One signal per entity, so a tile only updates when its own entity changes.
import { batch, signal, type Signal } from "@rivetjs/reactivity";
import { token } from "./client.ts";
import type { EntitiesEvent, EntityDiff, State, WsResult } from "./types.ts";

type ConnectionStatus = "idle" | "connecting" | "connected" | "reconnecting" | "auth_failed";

export const connection = signal<ConnectionStatus>("idle");
/** true once the first full entity snapshot arrived. */
export const entitiesLoaded = signal(false);

// ---------- Entity store ----------

const entitySignals = new Map<string, Signal<State | undefined>>();
/** Sorted list of known entity ids (changes only when entities are added or removed). */
export const entityIds = signal<string[]>([]);

/** Reactive accessor for one entity (undefined while unknown). */
export function entity(id: string): Signal<State | undefined> {
  let s = entitySignals.get(id);
  if (!s) {
    s = signal<State | undefined>(undefined);
    entitySignals.set(id, s);
  }
  return s;
}

/** Snapshot of all current states (reactive: reads every entity signal). */
export function allStates(): State[] {
  const out: State[] = [];
  for (const id of entityIds()) {
    const st = entity(id)();
    if (st) out.push(st);
  }
  return out;
}

function syncIds(): void {
  const ids: string[] = [];
  for (const [id, s] of entitySignals) {
    // untracked read is fine here: we are outside any tracked scope (socket callbacks)
    if (s() !== undefined) ids.push(id);
  }
  ids.sort();
  const prev = entityIds();
  if (prev.length !== ids.length || prev.some((v, i) => v !== ids[i])) entityIds.set(ids);
}

function applyDiff(prev: State | undefined, diff: EntityDiff): State | undefined {
  if (!prev) return undefined;
  const add = diff["+"] ?? {};
  const attributes = { ...prev.attributes, ...(add.attributes ?? {}) };
  for (const k of diff["-"]?.a ?? []) delete attributes[k];
  return { ...prev, ...add, attributes } as State;
}

/** Apply a `subscribe_entities` event (initial `a`, changes `c`, removals `r`). */
function applyEntitiesEvent(ev: EntitiesEvent, isSnapshot: boolean): void {
  batch(() => {
    if (ev.a) {
      if (isSnapshot) {
        for (const [id, s] of entitySignals) if (!(id in ev.a)) s.set(undefined);
      }
      for (const [id, st] of Object.entries(ev.a)) entity(id).set(st);
    }
    if (ev.c) {
      for (const [id, change] of Object.entries(ev.c)) {
        const s = entity(id);
        if ("entity_id" in change && "state" in change) s.set(change as State);
        else s.set(applyDiff(s(), change as EntityDiff));
      }
    }
    if (ev.r) for (const id of ev.r) entity(id).set(undefined);
    syncIds();
  });
  if (ev.a) entitiesLoaded.set(true);
}

/** Merge states returned by a REST service call (optimistic freshness before the WS event arrives). */
export function applyStates(states: State[]): void {
  if (!states?.length) return;
  batch(() => {
    for (const st of states) entity(st.entity_id).set(st);
    syncIds();
  });
}

// ---------- Connection ----------

type Pending = { resolve: (v: unknown) => void; reject: (e: Error) => void };

let ws: WebSocket | null = null;
let nextId = 1;
let attempt = 0;
let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
let pingTimer: ReturnType<typeof setInterval> | null = null;
let stopped = true;
let entitiesSubId = -1;
let gotSnapshot = false;
const pending = new Map<number, Pending>();
const eventHandlers = new Map<number, (event: unknown) => void>();
let authFailedHandler: (() => void) | null = null;

export function onAuthFailed(fn: () => void): void {
  authFailedHandler = fn;
}

function socketUrl(): string {
  const url = new URL("api/websocket", location.href);
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  url.hash = "";
  url.search = "";
  return url.toString();
}

function send(msg: Record<string, unknown>): void {
  if (ws && ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(msg));
}

/** Send a command and await its `result` (rejects on `success: false`). */
export function command<T = unknown>(type: string, payload: Record<string, unknown> = {}): Promise<T> {
  if (!ws || ws.readyState !== WebSocket.OPEN || connection() !== "connected") return Promise.reject(new Error("Not connected to the hub"));
  const id = nextId++;
  return new Promise<T>((resolve, reject) => {
    pending.set(id, { resolve: resolve as (v: unknown) => void, reject });
    send({ id, type, ...payload });
  });
}

/** Subscribe to bus events; returns an unsubscribe function. */
// Event subscriptions are kept here and re-sent after every (re)authentication: a subscribe sent
// before the socket is authed (or one lost when the socket reconnects) would otherwise be dropped.
const eventSubs = new Map<number, string | undefined>();

function sendSubscribe(id: number, eventType: string | undefined): void {
  send({ id, type: "subscribe_events", ...(eventType ? { event_type: eventType } : {}) });
}

export function subscribeEvents(eventType: string | undefined, handler: (event: unknown) => void): () => void {
  const id = nextId++;
  eventHandlers.set(id, handler);
  eventSubs.set(id, eventType);
  if (connection() === "connected") sendSubscribe(id, eventType);
  return () => {
    eventHandlers.delete(id);
    eventSubs.delete(id);
    if (connection() === "connected") send({ id: nextId++, type: "unsubscribe_events", subscription: id });
  };
}

function onOpenAuthed(): void {
  attempt = 0;
  connection.set("connected");
  gotSnapshot = false;
  entitiesSubId = nextId++;
  send({ id: entitiesSubId, type: "subscribe_entities" });
  for (const [id, eventType] of eventSubs) sendSubscribe(id, eventType);
  if (pingTimer) clearInterval(pingTimer);
  pingTimer = setInterval(() => send({ id: nextId++, type: "ping" }), 30_000);
}

function handleMessage(raw: string): void {
  let msg: { type: string; id?: number; [k: string]: unknown };
  try {
    msg = JSON.parse(raw);
  } catch {
    return;
  }
  switch (msg.type) {
    case "auth_required":
      send({ type: "auth", access_token: token() ?? "" });
      return;
    case "auth_ok":
      onOpenAuthed();
      return;
    case "auth_invalid":
      connection.set("auth_failed");
      stop();
      authFailedHandler?.();
      return;
    case "result": {
      const r = msg as unknown as WsResult;
      const p = pending.get(r.id);
      if (p) {
        pending.delete(r.id);
        if (r.success) p.resolve(r.result);
        // The error object rides along (`detail`): codes and extras such as a template error's line / range.
        else p.reject(Object.assign(new Error(r.error?.message ?? "Command failed"), { detail: r.error }));
      }
      return;
    }
    case "event": {
      if (msg.id === entitiesSubId) {
        applyEntitiesEvent(msg.event as EntitiesEvent, !gotSnapshot);
        gotSnapshot = true;
        return;
      }
      const h = msg.id !== undefined ? eventHandlers.get(msg.id) : undefined;
      h?.(msg.event);
      return;
    }
    case "pong":
    default:
      return;
  }
}

function scheduleReconnect(): void {
  if (stopped) return;
  connection.set("reconnecting");
  const delay = Math.min(30_000, 1000 * 2 ** attempt) * (0.75 + Math.random() * 0.5);
  attempt++;
  if (reconnectTimer) clearTimeout(reconnectTimer);
  reconnectTimer = setTimeout(open, delay);
}

function open(): void {
  if (stopped) return;
  reconnectTimer = null;
  if (connection() !== "reconnecting") connection.set("connecting");
  let socket: WebSocket;
  try {
    socket = new WebSocket(socketUrl());
  } catch {
    scheduleReconnect();
    return;
  }
  ws = socket;
  socket.onmessage = (e) => handleMessage(typeof e.data === "string" ? e.data : "");
  socket.onclose = () => {
    if (ws !== socket) return;
    ws = null;
    if (pingTimer) clearInterval(pingTimer);
    pingTimer = null;
    for (const p of pending.values()) p.reject(new Error("Connection lost"));
    pending.clear();
    if (connection() !== "auth_failed") scheduleReconnect();
  };
  socket.onerror = () => {
    /* onclose follows */
  };
}

/** Start (or restart) the live connection. */
export function start(): void {
  stopped = false;
  attempt = 0;
  if (ws) return;
  open();
}

export function stop(): void {
  stopped = true;
  if (reconnectTimer) clearTimeout(reconnectTimer);
  reconnectTimer = null;
  if (pingTimer) clearInterval(pingTimer);
  pingTimer = null;
  const s = ws;
  // Clearing `ws` first makes the socket's onclose a no-op, so settle its work here.
  ws = null;
  s?.close();
  for (const p of pending.values()) p.reject(new Error("Connection closed"));
  pending.clear();
  // Keep "auth_failed" (the shell shows "Signed out"); otherwise the socket is simply off.
  if (connection() !== "auth_failed") connection.set("idle");
}

/** Reconnect right away (e.g. the tab became visible again or the network came back). */
function reconnectNow(): void {
  if (stopped || ws) return;
  if (reconnectTimer) clearTimeout(reconnectTimer);
  attempt = 0;
  open();
}

if (typeof window !== "undefined") {
  window.addEventListener("online", reconnectNow);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") reconnectNow();
  });
}
