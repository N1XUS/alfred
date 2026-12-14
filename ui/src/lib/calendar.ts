// i18n: strict
// Calendar page logic (pure, unit-tested in calendar.test.ts): periods and fetch windows, hub events → scheduler
// events on the house wall clock, colours, the agenda list, and the event form ↔ calendar service data.
// Every function that touches time takes the time zone explicitly (the page passes the house zone).
import type { SchedulerEvent } from "@rivetjs/ui/scheduler";
import type { CalendarEventWire, CalendarInfo } from "../api/types.ts";
import { formatCalendarDate, formatInstant, timeOnly } from "./format.ts";
import { t } from "./i18n.ts";

export type CalView = "month" | "week" | "day" | "agenda";
/** The views; `label` is translated when read (`calendar.view.<id>`): read it while rendering. */
export const VIEWS: { id: CalView; label: string }[] = (["month", "week", "day", "agenda"] as const).map((id) => ({
  id,
  get label() {
    return t(`calendar.view.${id}`);
  },
}));

// ------------------------------------------------------------------ days ("YYYY-MM-DD", calendar arithmetic in UTC)

export const ISO_DAY = /^\d{4}-\d{2}-\d{2}$/;
/** A hub all-day value (`YYYY-MM-DD`) rather than an instant. */
export const isDateOnly = (s: string): boolean => ISO_DAY.test(s);

const DAY_MS = 86_400_000;
const dayMs = (day: string): number => Date.parse(`${day}T00:00:00Z`);
const fromMs = (ms: number): string => new Date(ms).toISOString().slice(0, 10);
/** A `YYYY-MM-DD` day as a local calendar date (for `formatCalendarDate`, no zone shift). */
export function localDate(day: string): Date {
  const [y, m, d] = day.split("-").map(Number);
  return new Date(y, m - 1, d);
}

export function addDays(day: string, n: number): string {
  return fromMs(dayMs(day) + n * DAY_MS);
}

/** Whole days from `a` to `b`. */
export function daysBetween(a: string, b: string): number {
  return Math.round((dayMs(b) - dayMs(a)) / DAY_MS);
}

/** Weekday, 0 = Sunday. */
export function weekdayOf(day: string): number {
  return new Date(dayMs(day)).getUTCDay();
}

/** First day of the week containing `day` (`firstDay` 0 = Sunday … 6). */
export function weekStart(day: string, firstDay: number): string {
  return addDays(day, -((weekdayOf(day) - firstDay + 7) % 7));
}

/** `day` moved by `n` calendar months, day of month clamped to the target month. */
export function addMonths(day: string, n: number): string {
  const [y, m, d] = day.split("-").map(Number);
  const first = new Date(Date.UTC(y, m - 1 + n, 1));
  const last = new Date(Date.UTC(first.getUTCFullYear(), first.getUTCMonth() + 1, 0)).getUTCDate();
  first.setUTCDate(Math.min(d, last));
  return first.toISOString().slice(0, 10);
}

/** First day of the week for a locale (0 = Sunday); Monday when the runtime cannot tell. */
export function localeFirstDay(locale?: string): number {
  try {
    const loc = new Intl.Locale(locale ?? new Intl.DateTimeFormat().resolvedOptions().locale) as Intl.Locale & {
      getWeekInfo?: () => { firstDay: number };
      weekInfo?: { firstDay: number };
    };
    const first = loc.getWeekInfo?.().firstDay ?? loc.weekInfo?.firstDay;
    return first === undefined ? 1 : first % 7;
  } catch {
    return 1;
  }
}

export const DAY_NAMES = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"] as const;

/** The days a view shows around `anchor`: `[start, end)`. Month (and the list) = the 6-week grid. */
export function viewRange(view: CalView, anchor: string, firstDay: number): { start: string; end: string } {
  switch (view) {
    case "day":
      return { start: anchor, end: addDays(anchor, 1) };
    case "week": {
      const start = weekStart(anchor, firstDay);
      return { start, end: addDays(start, 7) };
    }
    default: {
      const start = weekStart(`${anchor.slice(0, 8)}01`, firstDay);
      return { start, end: addDays(start, 42) };
    }
  }
}

/** The anchor one period forward (`dir` 1) or back (-1). */
export function shiftAnchor(view: CalView, anchor: string, dir: 1 | -1): string {
  if (view === "day") return addDays(anchor, dir);
  if (view === "week") return addDays(anchor, 7 * dir);
  return addMonths(anchor, dir);
}

/** "December 2026", "Dec 7 – Dec 13, 2026", "Thursday, December 10, 2026" (active UI language). */
export function periodTitle(view: CalView, anchor: string, firstDay: number): string {
  if (view === "day") return formatCalendarDate(localDate(anchor), { weekday: "long", day: "numeric", month: "long", year: "numeric" });
  if (view === "week") {
    const { start, end } = viewRange("week", anchor, firstDay);
    const last = addDays(end, -1);
    const full: Intl.DateTimeFormatOptions = { day: "numeric", month: "short", year: "numeric" };
    const from = formatCalendarDate(localDate(start), start.slice(0, 4) === last.slice(0, 4) ? { day: "numeric", month: "short" } : full);
    return t("calendar.period.week", { start: from, end: formatCalendarDate(localDate(last), full) });
  }
  return formatCalendarDate(localDate(anchor), { month: "long", year: "numeric" });
}

// ------------------------------------------------------------------ wall clock of the house

const formatters = new Map<string, Intl.DateTimeFormat>();
function partsFormatter(tz: string | undefined): Intl.DateTimeFormat {
  const key = tz ?? "";
  let f = formatters.get(key);
  if (!f) {
    const opts: Intl.DateTimeFormatOptions = { year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hourCycle: "h23" };
    try {
      f = new Intl.DateTimeFormat("en-US", { ...opts, timeZone: tz });
    } catch {
      f = new Intl.DateTimeFormat("en-US", opts);
    }
    formatters.set(key, f);
  }
  return f;
}

/** `YYYY-MM-DDTHH:mm` of an instant on the wall clock of `tz`; a date-only value is returned as is ("" when unparsable). */
export function wallClock(value: string | number, tz: string | undefined): string {
  if (typeof value === "string" && isDateOnly(value)) return value;
  const t = typeof value === "number" ? value : Date.parse(value);
  if (Number.isNaN(t)) return "";
  const p = Object.fromEntries(partsFormatter(tz).formatToParts(t).map((x) => [x.type, x.value]));
  return `${p.year}-${p.month}-${p.day}T${p.hour === "24" ? "00" : p.hour}:${p.minute}`;
}

/** The house day a value falls on. */
export function wallDay(value: string | number, tz: string | undefined): string {
  return wallClock(value, tz).slice(0, 10);
}

// ------------------------------------------------------------------ house-zone periods (DST-safe)

const MINUTE_MS = 60_000;
const HOUR_MS = 3_600_000;

/** Offset of `tz` from UTC at instant `t` (wall clock minus UTC, ms; minute resolution). */
function zoneOffset(t: number, tz: string | undefined): number {
  return Date.parse(`${wallClock(t, tz)}:00Z`) - Math.floor(t / MINUTE_MS) * MINUTE_MS;
}

/**
 * The instant the wall clock of `tz` reads `day` 00:00. Where DST skips midnight, the first instant of that day.
 * (Never `Date.setHours(0)`: that is the viewer's midnight, and a remote viewer can be in another zone.)
 */
export function zonedMidnight(day: string, tz: string | undefined): number {
  const utc = dayMs(day);
  const a = utc - zoneOffset(utc, tz);
  const b = utc - zoneOffset(a, tz);
  const midnight = `${day}T00:00`;
  if (wallClock(b, tz) === midnight) return b;
  if (wallClock(a, tz) === midnight) return a;
  return Math.max(a, b);
}

/** Start of the house-clock hour containing `t` (an instant; the two 01:00 hours of a DST fall-back stay apart). */
export function zonedHourStart(t: number, tz: string | undefined): number {
  const minutes = Number(wallClock(t, tz).slice(14, 16)) || 0;
  return Math.floor(t / MINUTE_MS) * MINUTE_MS - minutes * MINUTE_MS;
}

export type HousePeriodKind = "hour" | "day" | "week" | "month" | "year";

export interface HousePeriod {
  /** Instants, `[start, end)`. A DST day is 23 or 25 hours long. */
  start: number;
  end: number;
  /** House days (`YYYY-MM-DD`) of `start` and `end` (end exclusive): for labels. */
  startDay: string;
  endDay: string;
}

/**
 * The period of the house clock (`tz`) containing `at`, moved `offset` periods (-1 = the one before). Weeks start on
 * `firstDay` (default Monday). Day arithmetic is on calendar days, so DST days are 23 / 25 hours, never ±24 h.
 */
export function housePeriod(kind: HousePeriodKind, at: number, tz: string | undefined, offset = 0, firstDay = 1): HousePeriod {
  if (kind === "hour") {
    const start = zonedHourStart(at, tz) + offset * HOUR_MS;
    const end = start + HOUR_MS;
    return { start, end, startDay: wallDay(start, tz), endDay: wallDay(end, tz) };
  }
  const today = wallDay(at, tz);
  let startDay: string;
  let endDay: string;
  if (kind === "day") {
    startDay = addDays(today, offset);
    endDay = addDays(startDay, 1);
  } else if (kind === "week") {
    startDay = addDays(weekStart(today, firstDay), 7 * offset);
    endDay = addDays(startDay, 7);
  } else if (kind === "month") {
    startDay = addMonths(`${today.slice(0, 8)}01`, offset);
    endDay = addMonths(startDay, 1);
  } else {
    const y = Number(today.slice(0, 4)) + offset;
    startDay = `${String(y).padStart(4, "0")}-01-01`;
    endDay = `${String(y + 1).padStart(4, "0")}-01-01`;
  }
  return { start: zonedMidnight(startDay, tz), end: zonedMidnight(endDay, tz), startDay, endDay };
}

/** In progress at `now`: a date-only event by house day (end date exclusive), a timed one by instant. */
export function inProgress(start: string, end: string, now: number, tz: string | undefined): boolean {
  if (isDateOnly(start)) {
    const today = wallDay(now, tz);
    return start <= today && today < end;
  }
  return Date.parse(start) <= now && Date.parse(end) > now;
}

// ------------------------------------------------------------------ colours

/** Automatic calendar colours (distinct hues, readable on light and dark surfaces). */
export const PALETTE = ["#3b82f6", "#16a34a", "#e11d48", "#d97706", "#7c3aed", "#0891b2", "#db2777", "#65a30d"] as const;

const ownColor = (c: Pick<CalendarInfo, "color">) => (c.color && /^#[0-9a-f]{6}$/i.test(c.color) ? c.color.toLowerCase() : null);

function hash(s: string): number {
  let h = 0;
  for (const c of s) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return h;
}

/** The calendar's own colour, else a stable pick from the palette (same calendar, same colour, every session). */
export function calendarColor(cal: Pick<CalendarInfo, "entity_id" | "color">): string {
  return ownColor(cal) ?? PALETTE[hash(cal.entity_id) % PALETTE.length];
}

/**
 * Colours of a set of calendars: own colours kept; automatic ones start at their stable pick and step along the
 * palette past colours already taken (until the palette runs out).
 */
export function calendarColors(cals: readonly Pick<CalendarInfo, "entity_id" | "color">[]): Map<string, string> {
  const out = new Map<string, string>();
  const used = new Set<string>();
  for (const c of cals) {
    const own = ownColor(c);
    if (own) {
      out.set(c.entity_id, own);
      used.add(own);
    }
  }
  for (const c of [...cals].sort((a, b) => a.entity_id.localeCompare(b.entity_id))) {
    if (out.has(c.entity_id)) continue;
    const start = hash(c.entity_id) % PALETTE.length;
    let pick: string = PALETTE[start];
    for (let i = 0; i < PALETTE.length; i++) {
      const p = PALETTE[(start + i) % PALETTE.length];
      if (!used.has(p)) {
        pick = p;
        break;
      }
    }
    out.set(c.entity_id, pick);
    used.add(pick);
  }
  return out;
}

// ------------------------------------------------------------------ events

/** One event instance as the page uses it. */
export interface CalEvent {
  /** Unique per instance (recurring events share their uid). */
  key: string;
  entityId: string;
  calendarName: string;
  color: string;
  writable: boolean;
  uid: string;
  summary: string;
  /** Hub wire values: `YYYY-MM-DD` (all-day, end exclusive) or RFC 3339. */
  start: string;
  end: string;
  allDay: boolean;
  description?: string;
  location?: string;
  rrule?: string;
  /** The hub event has no summary (`summary` holds the "(no title)" text). */
  untitled?: boolean;
}

/** Events of the shown calendars, sorted by start (all-day first on a day). */
export function collectEvents(cals: readonly CalendarInfo[], hidden: ReadonlySet<string>): CalEvent[] {
  const out: CalEvent[] = [];
  const colors = calendarColors(cals);
  for (const cal of cals) {
    if (hidden.has(cal.entity_id)) continue;
    const color = colors.get(cal.entity_id) ?? calendarColor(cal);
    for (const ev of cal.events ?? []) out.push(toCalEvent(ev, cal, color));
  }
  return out.sort((a, b) => sortKey(a).localeCompare(sortKey(b)));
}

function toCalEvent(ev: CalendarEventWire, cal: CalendarInfo, color: string): CalEvent {
  return {
    key: `${cal.entity_id}|${ev.uid}|${ev.start}`,
    entityId: cal.entity_id,
    calendarName: cal.name,
    color,
    writable: cal.writable,
    uid: ev.uid,
    summary: ev.summary || t("calendar.event.no_title"),
    untitled: !ev.summary || undefined,
    start: ev.start,
    end: ev.end,
    allDay: isDateOnly(ev.start),
    description: ev.description || undefined,
    location: ev.location || undefined,
    rrule: ev.rrule || undefined,
  };
}

/** UTC-sortable key: all-day events sort at the start of their day. */
function sortKey(e: CalEvent): string {
  return e.allDay ? `${e.start}T00:00:00.000Z` : new Date(Date.parse(e.start)).toISOString();
}

/** Scheduler events on the house wall clock (the scheduler is given the same zone, so wall values are exact). */
export function toSchedulerEvents(events: readonly CalEvent[], tz: string | undefined): SchedulerEvent<CalEvent>[] {
  return events.map((e) => ({
    id: e.key,
    title: e.summary,
    start: e.allDay ? e.start : wallClock(e.start, tz),
    end: e.allDay ? e.end : wallClock(e.end, tz),
    allDay: e.allDay,
    cssColor: e.color,
    isDraggable: false,
    isResizable: false,
    data: e,
  }));
}

/** List view: events overlapping `[from, to)` grouped by house day; an event running into the range sits on `from`. */
export function agendaGroups(events: readonly CalEvent[], from: string, to: string, tz: string | undefined): { day: string; items: CalEvent[] }[] {
  const groups = new Map<string, CalEvent[]>();
  for (const e of events) {
    const startDay = e.allDay ? e.start : wallDay(e.start, tz);
    const endDay = e.allDay ? addDays(e.end, -1) : wallDay(Date.parse(e.end) - 1, tz);
    if (endDay < from || startDay >= to) continue;
    const day = startDay < from ? from : startDay;
    const list = groups.get(day) ?? [];
    list.push(e);
    groups.set(day, list);
  }
  return [...groups.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([day, items]) => ({ day, items }));
}

/** Whether a timed event is running at `now`. */
export function isLive(e: CalEvent, now: number): boolean {
  return !e.allDay && Date.parse(e.start) <= now && Date.parse(e.end) > now;
}

const SHORT_DAY: Intl.DateTimeFormatOptions = { weekday: "short", day: "numeric", month: "short" };

/**
 * When an event happens ("Thu 10 Dec · 09:00 – 10:00", "All day · Thu 10 Dec", "Wed 9 Dec – Fri 11 Dec · all day"),
 * in the active UI language. Times are formatted in the house zone (`lib/format.ts`); `tz` decides whether a timed
 * event stays within one day (the page passes the house zone, so both agree).
 */
export function eventWhen(e: Pick<CalEvent, "start" | "end" | "allDay">, tz: string | undefined): string {
  if (e.allDay) {
    const last = addDays(e.end, -1);
    const first = formatCalendarDate(localDate(e.start), SHORT_DAY);
    if (last <= e.start) return t("calendar.when.all_day", { day: first });
    return t("calendar.when.all_day_range", { start: first, end: formatCalendarDate(localDate(last), SHORT_DAY) });
  }
  const s = Date.parse(e.start);
  const en = Date.parse(e.end);
  if (wallDay(s, tz) === wallDay(en - 1, tz)) return t("calendar.when.same_day", { day: formatInstant(s, SHORT_DAY), start: timeOnly(s), end: timeOnly(en) });
  const full: Intl.DateTimeFormatOptions = { ...SHORT_DAY, hour: "2-digit", minute: "2-digit" };
  return t("calendar.when.span", { start: formatInstant(s, full), end: formatInstant(en, full) });
}

/** "Every week" style summary of an RRULE (the common cases; else "Repeats"). */
export function repeatText(rrule: string | undefined): string {
  if (!rrule) return "";
  const f = /FREQ=(\w+)/.exec(rrule)?.[1];
  const n = Number(/INTERVAL=(\d+)/.exec(rrule)?.[1] ?? 1);
  switch (f) {
    case "DAILY":
      return t("calendar.repeat.daily", { n });
    case "WEEKLY":
      return t("calendar.repeat.weekly", { n });
    case "MONTHLY":
      return t("calendar.repeat.monthly", { n });
    case "YEARLY":
      return t("calendar.repeat.yearly", { n });
    default:
      return t("calendar.repeat.custom");
  }
}

// ------------------------------------------------------------------ event form

export interface Draft {
  entityId: string;
  /** Set when editing. */
  uid?: string;
  /** Editing a repeating event: dates stay as they are (a change would move the whole series). */
  recurring?: boolean;
  summary: string;
  allDay: boolean;
  startDate: string;
  /** `HH:mm` */
  startTime: string;
  /** Inclusive last day for all-day events. */
  endDate: string;
  endTime: string;
  location: string;
  description: string;
}

const hhmm = (minutes: number) => `${String(Math.floor(minutes / 60) % 24).padStart(2, "0")}:${String(minutes % 60).padStart(2, "0")}`;
const minutesOf = (t: string) => Number(t.slice(0, 2)) * 60 + Number(t.slice(3, 5));

/**
 * A new event from a scheduler date (`YYYY-MM-DD` or `YYYY-MM-DDTHH:mm[:ss]`, any trailing zone ignored). A month
 * cell (date only, not all-day band) starts at 09:00; a time slot at its time; both last an hour.
 */
export function newDraft(entityId: string, at: string, allDay: boolean, endAt?: string): Draft {
  const day = at.slice(0, 10);
  const time = /T(\d{2}:\d{2})/.exec(at)?.[1];
  const base = { entityId, summary: "", location: "", description: "" };
  if (allDay) {
    const endDay = endAt ? addDays(endAt.slice(0, 10), -1) : day;
    return { ...base, allDay: true, startDate: day, startTime: "09:00", endDate: endDay < day ? day : endDay, endTime: "10:00" };
  }
  const start = time ?? "09:00";
  const endTime = endAt ? (/T(\d{2}:\d{2})/.exec(endAt)?.[1] ?? hhmm(minutesOf(start) + 60)) : hhmm(minutesOf(start) + 60);
  const endDate = endAt ? endAt.slice(0, 10) : minutesOf(start) + 60 >= 1440 ? addDays(day, 1) : day;
  return { ...base, allDay: false, startDate: day, startTime: start, endDate, endTime };
}

/** The form for an existing event, times on the house wall clock. */
export function draftFromEvent(e: CalEvent, tz: string | undefined): Draft {
  const base = { entityId: e.entityId, uid: e.uid, recurring: !!e.rrule, summary: e.untitled ? "" : e.summary, location: e.location ?? "", description: e.description ?? "" };
  if (e.allDay) return { ...base, allDay: true, startDate: e.start, startTime: "09:00", endDate: addDays(e.end, -1), endTime: "10:00" };
  const s = wallClock(e.start, tz);
  const en = wallClock(e.end, tz);
  return { ...base, allDay: false, startDate: s.slice(0, 10), startTime: s.slice(11, 16), endDate: en.slice(0, 10), endTime: en.slice(11, 16) };
}

/** What is wrong with the form ("" when it can be saved). */
export function validateDraft(d: Draft): string {
  if (!d.entityId) return t("calendar.form.err_calendar");
  if (!d.summary.trim()) return t("calendar.form.err_title");
  if (d.recurring && d.uid) return "";
  if (!ISO_DAY.test(d.startDate) || !ISO_DAY.test(d.endDate)) return t("calendar.form.err_dates");
  if (d.allDay) return d.endDate < d.startDate ? t("calendar.form.err_last_day") : "";
  if (!/^\d{2}:\d{2}$/.test(d.startTime) || !/^\d{2}:\d{2}$/.test(d.endTime)) return t("calendar.form.err_times");
  if (`${d.endDate}T${d.endTime}` <= `${d.startDate}T${d.startTime}`) return t("calendar.form.err_end");
  return "";
}

/** `calendar.create_event` / `update_event` data (times are house-local: the hub reads them in its zone). */
export function draftToService(d: Draft): Record<string, unknown> {
  const out: Record<string, unknown> = { entity_id: d.entityId, summary: d.summary.trim(), location: d.location.trim(), description: d.description.trim() };
  if (d.uid) out.uid = d.uid;
  if (d.recurring && d.uid) return out;
  if (d.allDay) {
    out.start_date = d.startDate;
    out.end_date = addDays(d.endDate, 1);
  } else {
    out.start_date_time = `${d.startDate} ${d.startTime}`;
    out.end_date_time = `${d.endDate} ${d.endTime}`;
  }
  return out;
}

// ------------------------------------------------------------------ hidden calendars (persisted list)

export const HIDDEN_KEY = "alfred.calendar.hidden";

export function parseHidden(raw: string | null): string[] {
  try {
    const v: unknown = JSON.parse(raw ?? "[]");
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}
