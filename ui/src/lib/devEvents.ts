// i18n: strict
// Developer tools › Events: the listener's ring buffer and row texts. Pure: unit-tested by `npm test`.

/** A bus event as `subscribe_events` delivers it. */
export interface HubEvent {
  event_type: string;
  data: unknown;
  origin?: string;
  time_fired?: string;
  context?: { id?: string; user_id?: string | null; parent_id?: string | null };
}

export interface LoggedEvent {
  /** Arrival number (unique, increasing). */
  seq: number;
  event: HubEvent;
}

/** Events the listener keeps (newest first). */
export const EVENT_BUFFER = 200;

/** A raw websocket payload as an event, or null when it is not one. */
export function asHubEvent(raw: unknown): HubEvent | null {
  if (!raw || typeof raw !== "object") return null;
  const r = raw as Record<string, unknown>;
  if (typeof r.event_type !== "string") return null;
  return {
    event_type: r.event_type,
    data: r.data ?? {},
    origin: typeof r.origin === "string" ? r.origin : undefined,
    time_fired: typeof r.time_fired === "string" ? r.time_fired : undefined,
    context: r.context && typeof r.context === "object" ? (r.context as HubEvent["context"]) : undefined,
  };
}

/** Add `ev` in front, keeping at most `max`. */
export function pushEvent(list: readonly LoggedEvent[], ev: LoggedEvent, max = EVENT_BUFFER): LoggedEvent[] {
  const next = [ev, ...list];
  return next.length > max ? next.slice(0, max) : next;
}

/** Case-insensitive substring over the type and the JSON data ("" matches all). */
export function eventMatches(e: HubEvent, filter: string): boolean {
  const f = filter.trim().toLowerCase();
  if (!f) return true;
  return e.event_type.toLowerCase().includes(f) || (JSON.stringify(e.data) ?? "").toLowerCase().includes(f);
}

const str = (v: unknown) => (v === null || v === undefined ? "–" : typeof v === "string" ? v : JSON.stringify(v));

/** A short description of an event for its row: what changed / which service / which entity. */
export function eventSummary(e: HubEvent): string {
  const d = (e.data && typeof e.data === "object" ? e.data : {}) as Record<string, unknown>;
  if (e.event_type === "state_changed") {
    const from = (d.old_state as { state?: unknown } | null | undefined)?.state;
    const to = (d.new_state as { state?: unknown } | null | undefined)?.state;
    return `${str(d.entity_id)}: ${str(from)} → ${str(to)}`;
  }
  if (e.event_type === "call_service" && typeof d.domain === "string") return `${d.domain}.${str(d.service)}`;
  if (typeof d.entity_id === "string") return d.entity_id;
  return "";
}

/** Event types the hub accepts to fire: letters, digits, `_`, `.`, `-`, `:`; 1–64 characters. */
export function validEventType(type: string): boolean {
  return /^[A-Za-z0-9_.:-]{1,64}$/.test(type);
}
