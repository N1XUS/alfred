// i18n: strict
// calendar.agenda: the next 7 days of a calendar (calendar.get_events), grouped by day,
// the event in progress marked. Adding and changing events goes through the assistant.
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Spinner } from "@rivetjs/ui/spinner";
import { Status } from "@rivetjs/ui/status";
import { api } from "../../api/client.ts";
import { entity } from "../../api/ws.ts";
import { dayLabel, houseDay, houseTimeZone, timeOnly } from "../../lib/format.ts";
import { inProgress } from "../../lib/calendar.ts";
import { EntityTitle, WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { t } from "../../lib/i18n.ts";

interface CalendarEvent {
  uid: string;
  summary: string;
  start: string;
  end: string;
  description?: string;
  location?: string;
}

const isDate = (s: string) => s.length === 10;
/** `YYYY-MM-DD` the event belongs to: all-day dates as given, timed events in the house time zone. */
const dayOf = (s: string) => (isDate(s) ? s : houseDay(s));

/** Agenda of a calendar: the next 7 days, or `start`..`end` (ISO / local date-time, e.g. from an assistant answer). */
export function Agenda(props: { entityId: string; preview?: boolean; maxHeight?: string; start?: string | null; end?: string | null }) {
  const st = entity(props.entityId);
  const events = signal<CalendarEvent[] | null>(null);
  const load = async () => {
    try {
      const range = props.start || props.end ? { start_date_time: props.start ?? undefined, end_date_time: props.end ?? undefined, ...(props.end ? {} : { duration: { days: 7 } }) } : { duration: { days: 7 } };
      const r = await api.callService("calendar", "get_events", { entity_id: props.entityId, ...range });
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
    const now = Date.now();
    const today = houseDay(now);
    const out: { key: string; label: string; items: CalendarEvent[] }[] = [];
    for (const ev of events() ?? []) {
      const day = dayOf(ev.start);
      const key = day < today ? today : day; // in-progress events sit under today
      let g = out.find((x) => x.key === key);
      if (!g) out.push((g = { key, label: dayLabel(key, now), items: [] }));
      g.items.push(ev);
    }
    return out;
  });
  const live = (ev: CalendarEvent) => inProgress(ev.start, ev.end, Date.now(), houseTimeZone());
  return (
    <div class={["min-h-0 flex-1 overflow-y-auto", props.maxHeight]}>
      {() =>
        events() === null ? (
          <p class="flex items-center gap-2 py-2 text-xs text-muted">
            <Spinner size="sm" />
            {t("common.status.loading")}
          </p>
        ) : !groups().length ? (
          <p class="py-2 text-xs text-muted">{props.start || props.end ? t("chat.cards.agenda_empty") : t("dashboards.widget.calendar.empty", { days: 7 })}</p>
        ) : null
      }
      <For each={groups()} by={(g) => g.key}>
        {(g) => (
          <section class="mb-2 last:mb-0">
            <h4 class="mb-1 text-[0.6875rem] font-medium uppercase tracking-wide text-muted">{g().label}</h4>
            <ul class="flex flex-col gap-1">
              {g().items.map((ev) => (
                <li class="flex items-baseline gap-2.5">
                  <span class="w-12 shrink-0 text-xs tabular-nums text-muted">{isDate(ev.start) ? t("dashboards.widget.calendar.all_day") : timeOnly(ev.start)}</span>
                  <Status size="sm" color={live(ev) ? "accent" : "default"} class="mt-1 self-start" aria-hidden="true" />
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
