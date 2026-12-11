// Unit tests for the calendar page logic (`npm test`).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { beforeEach, describe, it } from "node:test";
import type { CalendarInfo } from "../api/types.ts";
import { setTimeZoneSource } from "./format.ts";
import { locale, setCatalog } from "./i18n.ts";
import {
  inProgress,
  addDays,
  addMonths,
  agendaGroups,
  calendarColor,
  calendarColors,
  collectEvents,
  draftFromEvent,
  draftToService,
  eventWhen,
  isLive,
  newDraft,
  PALETTE,
  parseHidden,
  periodTitle,
  repeatText,
  shiftAnchor,
  toSchedulerEvents,
  validateDraft,
  viewRange,
  wallClock,
  weekStart,
} from "./calendar.ts";

const TZ = "Europe/Berlin";

// Texts come from the English catalog (`calendar.*`), dates follow the active language ("en") in the house zone.
const en = JSON.parse(readFileSync(new URL("../locales/en/calendar.json", import.meta.url), "utf8")) as Record<string, string>;
setCatalog("en", Object.fromEntries(Object.entries(en).map(([k, v]) => [`calendar.${k}`, v])));
beforeEach(() => {
  locale.set("en");
  setTimeZoneSource(() => TZ);
});

const cals: CalendarInfo[] = [
  {
    entity_id: "calendar.family",
    name: "Family",
    color: "#e11d48",
    writable: true,
    events: [
      { uid: "a", summary: "Dentist", start: "2026-12-10T09:00:00+01:00", end: "2026-12-10T10:00:00+01:00", location: "Main St" },
      { uid: "b", summary: "Holiday", start: "2026-12-09", end: "2026-12-12" },
      { uid: "w", summary: "Swim", start: "2026-12-11T17:00:00+01:00", end: "2026-12-11T18:00:00+01:00", rrule: "FREQ=WEEKLY;BYDAY=FR" },
    ],
  },
  { entity_id: "calendar.work", name: "Work", writable: false, events: [{ uid: "c", summary: "", start: "2026-12-10T07:30:00Z", end: "2026-12-10T08:00:00Z" }] },
];

describe("days and periods", () => {
  it("does calendar arithmetic", () => {
    assert.equal(addDays("2026-12-31", 1), "2027-01-01");
    assert.equal(addMonths("2026-01-31", 1), "2026-02-28");
    assert.equal(addMonths("2026-12-15", -12), "2025-12-15");
    assert.equal(weekStart("2026-12-10", 1), "2026-12-07", "Monday weeks");
    assert.equal(weekStart("2026-12-10", 0), "2026-12-06", "Sunday weeks");
    assert.equal(weekStart("2026-12-07", 1), "2026-12-07");
  });

  it("gives each view its range", () => {
    assert.deepEqual(viewRange("day", "2026-12-10", 1), { start: "2026-12-10", end: "2026-12-11" });
    assert.deepEqual(viewRange("week", "2026-12-10", 1), { start: "2026-12-07", end: "2026-12-14" });
    assert.deepEqual(viewRange("month", "2026-12-10", 1), { start: "2026-11-30", end: "2027-01-11" }, "6 weeks from the week of the 1st");
    assert.deepEqual(viewRange("agenda", "2026-12-10", 1), viewRange("month", "2026-12-10", 1));
  });

  it("navigates", () => {
    assert.equal(shiftAnchor("month", "2026-03-31", -1), "2026-02-28");
    assert.equal(shiftAnchor("week", "2026-12-10", 1), "2026-12-17");
    assert.equal(shiftAnchor("day", "2026-12-31", 1), "2027-01-01");
  });

  it("titles the period", () => {
    assert.equal(periodTitle("month", "2026-12-10", 1), "December 2026");
    assert.equal(periodTitle("day", "2026-12-10", 1), "Thursday, December 10, 2026");
    assert.equal(periodTitle("week", "2026-12-10", 1), "Dec 7 – Dec 13, 2026");
    assert.equal(periodTitle("week", "2026-12-31", 1), "Dec 28, 2026 – Jan 3, 2027", "year on both ends across new year");
  });
});

describe("wall clock", () => {
  it("shows instants in the house zone", () => {
    assert.equal(wallClock("2026-12-10T07:30:00Z", TZ), "2026-12-10T08:30");
    assert.equal(wallClock("2026-12-10T23:30:00Z", TZ), "2026-12-11T00:30", "crosses midnight");
    assert.equal(wallClock("2026-07-01T12:00:00Z", TZ), "2026-07-01T14:00", "summer time");
    assert.equal(wallClock("2026-12-10", TZ), "2026-12-10", "dates pass through");
    assert.equal(wallClock("nope", TZ), "");
  });
});

describe("events", () => {
  it("colours calendars", () => {
    assert.equal(calendarColor({ entity_id: "calendar.x", color: "#123abc" }), "#123abc");
    const auto = calendarColor({ entity_id: "calendar.work" });
    assert.ok((PALETTE as readonly string[]).includes(auto));
    assert.equal(calendarColor({ entity_id: "calendar.work", color: "red" }), auto, "invalid colour → automatic, stable");
    // Automatic colours avoid ones taken (own colours first, then by entity id).
    const many = [{ entity_id: "calendar.a", color: auto }, { entity_id: "calendar.work" }, { entity_id: "calendar.b" }];
    const m = calendarColors(many);
    assert.equal(m.get("calendar.a"), auto);
    assert.notEqual(m.get("calendar.work"), auto);
    assert.equal(new Set(m.values()).size, 3);
    const ten = Array.from({ length: 10 }, (_, i) => ({ entity_id: `calendar.c${i}` }));
    assert.equal(new Set(calendarColors(ten).values()).size, PALETTE.length, "palette exhausted: repeats");
  });

  it("collects visible events sorted, all-day first", () => {
    const evs = collectEvents(cals, new Set());
    assert.deepEqual(
      evs.map((e) => e.summary),
      ["Holiday", "(no title)", "Dentist", "Swim"],
    );
    assert.equal(evs[0].allDay, true);
    assert.equal(evs[1].writable, false);
    assert.deepEqual(
      collectEvents(cals, new Set(["calendar.family"])).map((e) => e.entityId),
      ["calendar.work"],
    );
    assert.equal(new Set(evs.map((e) => e.key)).size, evs.length, "unique keys");
  });

  it("maps to scheduler events on the wall clock", () => {
    const [hol, work] = toSchedulerEvents(collectEvents(cals, new Set()), TZ);
    assert.deepEqual([hol.start, hol.end, hol.allDay], ["2026-12-09", "2026-12-12", true]);
    assert.deepEqual([work.start, work.end, work.allDay, work.cssColor], ["2026-12-10T08:30", "2026-12-10T09:00", false, calendarColor(cals[1])]);
    assert.equal(work.isDraggable, false);
  });

  it("groups the list by day", () => {
    const evs = collectEvents(cals, new Set());
    const g = agendaGroups(evs, "2026-12-10", "2026-12-12", TZ);
    assert.deepEqual(
      g.map((x) => [x.day, x.items.map((i) => i.summary)]),
      [
        ["2026-12-10", ["Holiday", "(no title)", "Dentist"]],
        ["2026-12-11", ["Swim"]],
      ],
    );
    assert.deepEqual(agendaGroups(evs, "2026-12-12", "2026-12-20", TZ), [], "holiday ended (exclusive end)");
  });

  it("says when", () => {
    const [hol, , dentist] = collectEvents(cals, new Set());
    assert.equal(eventWhen(dentist, TZ), "Thu, Dec 10 · 09:00 AM – 10:00 AM");
    assert.equal(eventWhen(hol, TZ), "Wed, Dec 9 – Fri, Dec 11 · all day");
    assert.equal(eventWhen({ start: "2026-12-10", end: "2026-12-11", allDay: true }, TZ), "All day · Thu, Dec 10");
    assert.equal(eventWhen({ start: "2026-12-10T21:00:00Z", end: "2026-12-11T01:00:00Z", allDay: false }, TZ), "Thu, Dec 10, 10:00 PM – Fri, Dec 11, 02:00 AM");
    assert.equal(isLive(dentist, Date.parse("2026-12-10T08:30:00Z")), true);
    assert.equal(isLive(hol, Date.parse("2026-12-10T08:30:00Z")), false);
    assert.equal(repeatText("FREQ=WEEKLY;BYDAY=FR"), "Every week");
    assert.equal(repeatText("FREQ=MONTHLY;INTERVAL=2"), "Every 2 months");
    assert.equal(repeatText("FREQ=DAILY;INTERVAL=1"), "Every day");
    assert.equal(repeatText("FREQ=SECONDLY"), "Repeats");
    assert.equal(repeatText(undefined), "");
  });
});

describe("event form", () => {
  it("drafts new events from cells and slots", () => {
    const cell = newDraft("calendar.family", "2026-12-10", false);
    assert.deepEqual([cell.startDate, cell.startTime, cell.endDate, cell.endTime], ["2026-12-10", "09:00", "2026-12-10", "10:00"]);
    const slot = newDraft("calendar.family", "2026-12-10T23:30:00", false);
    assert.deepEqual([slot.startTime, slot.endDate, slot.endTime], ["23:30", "2026-12-11", "00:30"]);
    const range = newDraft("calendar.family", "2026-12-10T14:00", false, "2026-12-10T15:30");
    assert.deepEqual([range.startTime, range.endTime], ["14:00", "15:30"]);
    const days = newDraft("calendar.family", "2026-12-10", true, "2026-12-13");
    assert.deepEqual([days.allDay, days.startDate, days.endDate], [true, "2026-12-10", "2026-12-12"], "inclusive last day");
  });

  it("validates", () => {
    const d = newDraft("calendar.family", "2026-12-10", false);
    assert.equal(validateDraft(d), "Give the event a title.");
    d.summary = "Bins";
    assert.equal(validateDraft(d), "");
    assert.equal(validateDraft({ ...d, endTime: "08:00" }), "The end must be after the start.");
    assert.equal(validateDraft({ ...d, entityId: "" }), "Choose a calendar.");
    assert.equal(validateDraft({ ...d, allDay: true, endDate: "2026-12-09" }), "The last day can't be before the first.");
    assert.equal(validateDraft({ ...d, startDate: "" }), "Pick the dates.");
  });

  it("round-trips events to service data in house time", () => {
    const [hol, , dentist, swim] = collectEvents(cals, new Set());
    const d = draftFromEvent(dentist, TZ);
    assert.deepEqual([d.startDate, d.startTime, d.endTime, d.uid, d.location], ["2026-12-10", "09:00", "10:00", "a", "Main St"]);
    assert.deepEqual(draftToService(d), {
      entity_id: "calendar.family",
      uid: "a",
      summary: "Dentist",
      location: "Main St",
      description: "",
      start_date_time: "2026-12-10 09:00",
      end_date_time: "2026-12-10 10:00",
    });
    const h = draftFromEvent(hol, TZ);
    assert.deepEqual([h.allDay, h.startDate, h.endDate], [true, "2026-12-09", "2026-12-11"]);
    const hs = draftToService(h);
    assert.deepEqual([hs.start_date, hs.end_date], ["2026-12-09", "2026-12-12"], "exclusive end again");
    const s = draftFromEvent(swim, TZ);
    assert.equal(s.recurring, true);
    const ss = draftToService({ ...s, summary: "Swimming" });
    assert.equal(ss.summary, "Swimming");
    assert.ok(!("start_date_time" in ss) && !("start_date" in ss), "a series keeps its dates");
    assert.equal(validateDraft({ ...s, startDate: "" }), "", "dates not checked for a series");
  });

  it("parses the hidden list defensively", () => {
    assert.deepEqual(parseHidden('["calendar.a", 3]'), ["calendar.a"]);
    assert.deepEqual(parseHidden("{"), []);
    assert.deepEqual(parseHidden(null), []);
  });
});

describe("inProgress", () => {
  it("all-day events follow the house day, not the browser's midnight", () => {
    // 23:30 on 1 Mar in Los Angeles is already 2 Mar in UTC.
    const now = Date.parse("2026-03-02T07:30:00Z");
    assert.equal(inProgress("2026-03-01", "2026-03-02", now, "America/Los_Angeles"), true);
    assert.equal(inProgress("2026-03-02", "2026-03-03", now, "America/Los_Angeles"), false);
    assert.equal(inProgress("2026-03-02", "2026-03-03", now, "Europe/Kyiv"), true);
  });
  it("timed events compare instants", () => {
    const now = Date.parse("2026-03-02T10:00:00Z");
    assert.equal(inProgress("2026-03-02T09:00:00Z", "2026-03-02T11:00:00Z", now, "UTC"), true);
    assert.equal(inProgress("2026-03-02T10:00:00Z", "2026-03-02T10:00:00Z", now, "UTC"), false);
  });
});
