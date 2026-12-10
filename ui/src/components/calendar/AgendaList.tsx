// i18n: strict
// List view (default on phones): the period's events by house day, the running one marked.
import { For } from "@rivetjs/runtime/dom";
import { CalendarDays } from "lucide";
import { agendaGroups, isLive, type CalEvent } from "../../lib/calendar.ts";
import { dayLabel, houseTimeZone, now, timeOnly } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import { Empty } from "../common.tsx";

export function AgendaList(props: { events: () => CalEvent[]; from: () => string; to: () => string; onOpen: (e: CalEvent) => void }) {
  const groups = () => agendaGroups(props.events(), props.from(), props.to(), houseTimeZone());
  return (
    <>
      {() => !groups().length && <Empty icon={CalendarDays} title={t("calendar.agenda.empty_title")} description={t("calendar.agenda.empty_description")} />}
      <div class="flex flex-col gap-5">
        <For each={groups()} by={(g) => g.day}>
          {(g) => (
            <section>
              <h3 class="mb-1.5 text-xs font-medium uppercase tracking-wide text-muted">{dayLabel(g().day, now())}</h3>
              <ul class="flex flex-col">
                {g().items.map((e) => (
                  <li>
                    <button
                      type="button"
                      class="flex w-full items-baseline gap-3 rounded-lg px-2 py-2 text-start hover:bg-default focus-visible:outline-2 focus-visible:outline-focus"
                      onClick={() => props.onOpen(e)}
                    >
                      <span class="w-12 shrink-0 text-xs tabular-nums text-muted">{e.allDay ? t("calendar.event.all_day") : timeOnly(e.start)}</span>
                      <span class="mt-1 size-2.5 shrink-0 self-start rounded-full" style={{ background: e.color }} aria-hidden="true" />
                      <span class="min-w-0 flex-1">
                        <span class={["block truncate text-sm text-foreground", isLive(e, now()) && "font-semibold"]}>{e.summary}</span>
                        <span class="block truncate text-xs text-muted">{[e.calendarName, e.location].filter(Boolean).join(" · ")}</span>
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          )}
        </For>
      </div>
    </>
  );
}
