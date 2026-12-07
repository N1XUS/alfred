// calendar.agenda: the next 7 days of a calendar (calendar.get_events), grouped by day,
// the event in progress marked. Adding and changing events goes through the assistant.
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { api } from "../../api/client.ts";
import { entity } from "../../api/ws.ts";
import { EntityTitle, WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";

export interface CalendarEvent {
  uid: string;
  summary: string;
  start: string;
  end: string;
  description?: string;
  location?: string;
}

const isDate = (s: string) => s.length === 10;
/** Local Date of a wire value (dates are local midnight). */
const toDate = (s: string) => (isDate(s) ? new Date(`${s}T00:00:00`) : new Date(s));
const dayKey = (d: Date) => `${d.getFullYear()}-${d.getMonth()}-${d.getDate()}`;

function dayLabel(d: Date, now: Date): string {
  const diff = Math.round((new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime() - new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime()) / 86_400_000);
  if (diff <= 0) return "Today";
  if (diff === 1) return "Tomorrow";
  return d.toLocaleDateString(undefined, { weekday: "long", day: "numeric", month: "short" });
}

const timeOf = (d: Date) => d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });

export function Agenda(props: { entityId: string; preview?: boolean; maxHeight?: string }) {
  const st = entity(props.entityId);
  const events = signal<CalendarEvent[] | null>(null);
  const load = async () => {
    try {
      const r = await api.callService("calendar", "get_events", { entity_id: props.entityId, duration: { days: 7 } });
      const resp = r?.response as Record<string, { events?: CalendarEvent[] }> | null;
      events.set(resp?.[props.entityId]?.events ?? []);
    } catch {
      events.set([]);
    }
  };
  clientEffect(() => {
    // Reload when the calendar entity changes (an event started/ended or was edited).
    if (!st() || props.preview) return;
    void load();
  });
  const groups = computed(() => {
    const now = new Date();
    const out: { key: string; label: string; items: CalendarEvent[] }[] = [];
    for (const ev of events() ?? []) {
      const s = toDate(ev.start);
      const d = s < now ? now : s; // in-progress events sit under today
      const key = dayKey(d);
      let g = out.find((x) => x.key === key);
      if (!g) out.push((g = { key, label: dayLabel(d, now), items: [] }));
      g.items.push(ev);
    }
    return out;
  });
  const live = (ev: CalendarEvent) => {
    const now = new Date();
    return toDate(ev.start) <= now && toDate(ev.end) > now;
  };
  return (
    <div class={["min-h-0 flex-1 overflow-y-auto", props.maxHeight]}>
      {() =>
        events() === null ? (
          <p class="py-2 text-xs text-muted">Loading…</p>
        ) : !groups().length ? (
          <p class="py-2 text-xs text-muted">Nothing in the next 7 days.</p>
        ) : null
      }
      <For each={groups()} by={(g) => g.key}>
        {(g) => (
          <section class="mb-2 last:mb-0">
            <h4 class="mb-1 text-[0.6875rem] font-medium uppercase tracking-wide text-muted">{g().label}</h4>
            <ul class="flex flex-col gap-1">
              {g().items.map((ev) => (
                <li class="flex items-baseline gap-2.5">
                  <span class="w-12 shrink-0 text-xs tabular-nums text-muted">{isDate(ev.start) ? "All day" : timeOf(toDate(ev.start))}</span>
                  <span class={["mt-1 size-1.5 shrink-0 self-start rounded-full", live(ev) ? "bg-accent" : "bg-separator"]} aria-hidden="true" />
                  <span class="min-w-0 flex-1">
                    <span class={["block truncate text-sm", live(ev) ? "font-medium text-foreground" : "text-foreground"]}>{ev.summary}</span>
                    {ev.location && <span class="block truncate text-xs text-muted">{ev.location}</span>}
                  </span>
                </li>
              ))}
            </ul>
          </section>
        )}
      </For>
    </div>
  );
}

export function CalendarWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="calendar.agenda">
      <EntityTitle entityId={props.entityId} />
      <Agenda entityId={props.entityId} preview={props.preview} maxHeight={props.size === "large" ? "max-h-[14rem]" : "max-h-[7rem]"} />
    </WidgetFrame>
  );
}
