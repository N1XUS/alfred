// i18n: strict
// Calendar (#/calendar): month / week / day / list over every calendar the user can see (the hub filters by
// permission), one colour per calendar, toggles to hide some, event details, and create / edit / delete on calendars
// that take writes (local, Google, CalDAV). Times are the house's (config.time_zone), not the browser's.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { ButtonGroup } from "@rivetjs/ui/button-group";
import { Scheduler, type SchedulerRangeSelectEvent, type SchedulerSlotEvent } from "@rivetjs/ui/scheduler";
import { Segment } from "@rivetjs/ui/segment";
import { CalendarDays, CalendarPlus, ChevronLeft, ChevronRight, CircleAlert, Sparkles } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { entity, entityIds } from "../api/ws.ts";
import type { CalendarInfo } from "../api/types.ts";
import { Empty, LoadError, Loading, PageHeader, Panel } from "../components/common.tsx";
import { AgendaList } from "../components/calendar/AgendaList.tsx";
import { EventDetails } from "../components/calendar/EventDetails.tsx";
import { EventForm } from "../components/calendar/EventForm.tsx";
import {
  calendarColor,
  calendarColors,
  collectEvents,
  DAY_NAMES,
  draftFromEvent,
  HIDDEN_KEY,
  localeFirstDay,
  newDraft,
  parseHidden,
  periodTitle,
  shiftAnchor,
  toSchedulerEvents,
  viewRange,
  VIEWS,
  type CalEvent,
  type CalView,
  type Draft,
} from "../lib/calendar.ts";
import { houseDay, houseTimeZone } from "../lib/format.ts";
import { locale, t } from "../lib/i18n.ts";
import { draft as chatDraft } from "../lib/chat.ts";
import { navigate } from "../router.ts";

export function Calendar() {
  // Week start follows the browser's region (en-GB → Monday), not the UI language.
  const firstDay = localeFirstDay();
  const view = signal<CalView>("month");
  /** Anchor day (`YYYY-MM-DD`, house zone); "" until the browser sets today. */
  const anchor = signal("");
  const cals = signal<CalendarInfo[] | null>(null);
  const error = signal("");
  const hidden = signal<string[]>([]);

  const range = computed(() => (anchor() ? viewRange(view(), anchor(), firstDay) : null));
  const hiddenSet = computed(() => new Set(hidden()));
  const colors = computed(() => calendarColors(cals() ?? []));
  const events = computed(() => collectEvents(cals() ?? [], hiddenSet()));
  const schedEvents = computed(() => toSchedulerEvents(events(), houseTimeZone()));
  const writable = computed(() => (cals() ?? []).filter((c) => c.writable));
  const failed = computed(() => (cals() ?? []).filter((c) => c.error && !hiddenSet().has(c.entity_id)));
  /** Changes when a calendar entity republishes (event started / ended, edited elsewhere, feed refreshed). */
  const calendarsTick = computed(() =>
    entityIds()
      .filter((id) => id.startsWith("calendar."))
      .map((id) => `${id}@${entity(id)()?.last_updated ?? ""}`)
      .join(","),
  );

  let seq = 0;
  const load = async () => {
    const r = untrack(range);
    if (!r) return;
    const mine = ++seq;
    try {
      const list = await api.calendars(`${r.start} 00:00`, `${r.end} 00:00`);
      if (mine !== seq) return;
      cals.set(list);
      error.set("");
    } catch (err) {
      if (mine === seq) error.set(errorMessage(err));
    }
  };

  clientEffect(() => {
    anchor.set(houseDay(Date.now()));
    hidden.set(parseHidden(localStorage.getItem(HIDDEN_KEY)));
    if (window.matchMedia("(max-width: 639px)").matches) view.set("agenda");
  });
  clientEffect(() => {
    range();
    calendarsTick();
    houseTimeZone();
    void load();
  });

  const toggle = (id: string) => {
    hidden.update((h) => (h.includes(id) ? h.filter((x) => x !== id) : [...h, id]));
    try {
      localStorage.setItem(HIDDEN_KEY, JSON.stringify(hidden()));
    } catch {
      /* private mode: the choice lasts for this visit */
    }
  };

  // Details + form.
  const detailsOpen = signal(false);
  const selected = signal<CalEvent | null>(null);
  const formOpen = signal(false);
  const draft = signal<Draft>(newDraft("", "2000-01-01", false));
  const defaultCalendar = () => {
    const w = writable();
    return (w.find((c) => !hiddenSet().has(c.entity_id)) ?? w[0])?.entity_id ?? "";
  };
  const create = (at: string, allDay: boolean, endAt?: string) => {
    if (!writable().length) return;
    draft.set(newDraft(defaultCalendar(), at, allDay, endAt));
    formOpen.set(true);
  };
  const open = (e: CalEvent) => {
    selected.set(e);
    detailsOpen.set(true);
  };
  const edit = (e: CalEvent) => {
    detailsOpen.set(false);
    draft.set(draftFromEvent(e, houseTimeZone()));
    formOpen.set(true);
  };
  const askAlfred = () => {
    const first = writable()[0]?.name;
    chatDraft.set(`${first ? t("calendar.chat.add_to", { name: first }) : t("calendar.chat.add_event")} `);
    navigate("/");
  };

  const go = (dir: 1 | -1) => anchor.update((a) => (a ? shiftAnchor(view(), a, dir) : a));
  const asDay = (d: unknown) => String(d).slice(0, 10);

  return (
    <div>
      <PageHeader
        title={t("calendar.page.title")}
        subtitle={t("calendar.page.subtitle")}
        actions={
          <>
            <Button variant="tertiary" onPress={askAlfred}>
              <Icon icon={Sparkles} size={14} />
              {t("calendar.page.ask_alfred")}
            </Button>
            {() =>
              writable().length > 0 && (
                <Button variant="primary" onPress={() => create(anchor() || houseDay(Date.now()), false)}>
                  <Icon icon={CalendarPlus} size={14} />
                  {t("calendar.page.new_event")}
                </Button>
              )
            }
          </>
        }
      />

      {() => {
        if (error() && !cals()) return <LoadError message={error()} onRetry={() => void load()} />;
        if (!cals()) return <Loading label={t("calendar.page.loading")} />;
        if (!cals()!.length)
          return (
            <Empty
              icon={CalendarDays}
              title={t("calendar.empty.title")}
              description={t("calendar.empty.description")}
              action={
                <Button variant="secondary" onPress={() => navigate("/integrations")}>
                  {t("calendar.empty.open_integrations")}
                </Button>
              }
            />
          );
        return untrack(() => (
          <Panel class="flex flex-col gap-4">
            <div class="flex flex-wrap items-center gap-x-3 gap-y-2">
              <ButtonGroup size="sm" variant="tertiary">
                <Button isIconOnly aria-label={t("calendar.nav.previous")} onPress={() => go(-1)}>
                  <Icon icon={ChevronLeft} class="rtl:-scale-x-100" />
                </Button>
                <Button isIconOnly aria-label={t("calendar.nav.next")} onPress={() => go(1)}>
                  <Icon icon={ChevronRight} class="rtl:-scale-x-100" />
                </Button>
              </ButtonGroup>
              <Button size="sm" variant="secondary" onPress={() => anchor.set(houseDay(Date.now()))}>
                {t("common.time.today")}
              </Button>
              <h2 class="min-w-0 flex-1 truncate text-lg font-semibold text-foreground" aria-live="polite">
                {anchor() ? periodTitle(view(), anchor(), firstDay) : ""}
              </h2>
              <Segment aria-label={t("calendar.nav.view")} size="sm" selectedKey={view()} onSelectionChange={(k: string | number | null) => k && view.set(k as CalView)}>
                {VIEWS.map((v) => (
                  <Segment.Item id={v.id}>{v.label}</Segment.Item>
                ))}
              </Segment>
            </div>

            <div class="flex flex-wrap gap-2" role="group" aria-label={t("calendar.chips.label")}>
              <For each={cals() ?? []} by={(c) => c.entity_id}>
                {(c) => (
                  <button
                    type="button"
                    aria-pressed={!hiddenSet().has(c().entity_id)}
                    title={c().error ? t("calendar.chips.load_failed", { error: c().error }) : c().writable ? undefined : t("calendar.chips.read_only")}
                    class={[
                      "inline-flex items-center gap-2 rounded-full border px-3 py-1 text-sm transition-colors focus-visible:outline-2 focus-visible:outline-focus",
                      hiddenSet().has(c().entity_id) ? "border-separator text-muted" : "border-transparent bg-default text-foreground",
                    ]}
                    onClick={() => toggle(c().entity_id)}
                  >
                    <span
                      class="size-2.5 rounded-full border-2"
                      style={{ "border-color": colors().get(c().entity_id) ?? calendarColor(c()), background: hiddenSet().has(c().entity_id) ? "transparent" : colors().get(c().entity_id) ?? calendarColor(c()) }}
                      aria-hidden="true"
                    />
                    {c().name}
                    {c().error && <Icon icon={CircleAlert} size={14} class="text-warning" />}
                  </button>
                )}
              </For>
            </div>

            {() =>
              failed().length > 0 && (
                <p class="flex items-center gap-2 text-sm text-warning">
                  <Icon icon={CircleAlert} size={14} />
                  {t("calendar.chips.failed", { names: failed().map((c) => c.name).join(", ") })}
                </p>
              )
            }

            <Show
              when={() => view() !== "agenda"}
              fallback={() => <AgendaList events={events} from={() => range()?.start ?? ""} to={() => range()?.end ?? ""} onOpen={open} />}
            >
              {() =>
                anchor() &&
                untrack(() => (
                  <div class="max-h-[calc(100dvh-16rem)] min-h-[28rem] overflow-auto">
                    <Scheduler<CalEvent>
                      aria-label={t("calendar.page.title")}
                      toolbar={false}
                      view={() => (view() === "agenda" ? "month" : (view() as "month" | "week" | "day"))}
                      date={() => anchor()}
                      onDateChange={(d) => anchor.set(asDay(d))}
                      onViewChange={(v) => view.set(v)}
                      events={() => schedEvents()}
                      timeZone={() => houseTimeZone()}
                      locale={() => locale()}
                      firstDayOfWeek={DAY_NAMES[firstDay]}
                      isReadOnly
                      allowsRangeSelection={() => writable().length > 0}
                      scrollToCurrentTime
                      onEventAction={(i) => i.event.data && open(i.event.data)}
                      onSlotAction={(s: SchedulerSlotEvent) => create(String(s.date), s.allDay && view() !== "month")}
                      onRangeSelect={(r: SchedulerRangeSelectEvent) => create(String(r.start), r.allDay, String(r.end))}
                    />
                  </div>
                ))
              }
            </Show>

            {() =>
              !writable().length && (
                <p class="text-xs text-muted">{t("calendar.page.read_only_hint")}</p>
              )
            }
          </Panel>
        ));
      }}

      <EventDetails open={detailsOpen} event={selected} onEdit={edit} onDeleted={() => void load()} />
      <EventForm open={formOpen} draft={draft} calendars={writable} onSaved={() => void load()} />
    </div>
  );
}
