// Unit tests for the ⌘K ranking (`npm test`: Node's built-in runner, TypeScript via type stripping).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { boost, decayed, HALF_LIFE_MS, MAX_BOOST, MAX_HISTORY, parseHistory, rank, recordUse, RECENT_LIMIT, score, type SearchDoc, type UseEntry } from "./search.ts";

const NOW = Date.UTC(2026, 11, 10, 12);
const DAY = 24 * 3600 * 1000;

const doc = (id: string, label: string, group: SearchDoc["group"] = "Entities"): SearchDoc => ({
  id,
  group,
  label,
  terms: [label],
  action: { kind: "entity", entityId: id },
});

const DOCS: SearchDoc[] = [
  doc("e:light.kitchen", "Kitchen ceiling"),
  doc("e:light.kitchen_strip", "Kitchen strip"),
  doc("e:sensor.kitchen_temp", "Kitchen temperature"),
  doc("room:kitchen", "Kitchen", "Rooms"),
  { id: "cmd:new-chat", group: "Commands", label: "New chat", terms: ["new chat"], action: { kind: "command", command: "new-chat" } },
  { id: "page:home", group: "Pages", label: "Home", terms: ["home"], action: { kind: "route", path: "/" } },
  { id: "page:energy", group: "Pages", label: "Energy", terms: ["energy"], action: { kind: "route", path: "/energy" } },
];

const use = (h: UseEntry[], id: string, at: number, times = 1): UseEntry[] => {
  const d = DOCS.find((x) => x.id === id)!;
  for (let i = 0; i < times; i++) h = recordUse(h, d, at);
  return h;
};

const ids = (groups: ReturnType<typeof rank>, group: string) => groups.find((g) => g.group === group)?.hits.map((h) => h.id) ?? [];

describe("score", () => {
  it("ranks exact > prefix > word start > substring > fuzzy", () => {
    assert.equal(score("kitchen", "Kitchen"), 100);
    assert.equal(score("kit", "Kitchen ceiling"), 80);
    assert.equal(score("cei", "Kitchen ceiling"), 60);
    assert.equal(score("tche", "Kitchen ceiling"), 40);
    assert.equal(score("ktc", "Kitchen ceiling"), 10);
    assert.equal(score("zzz", "Kitchen ceiling"), 0);
  });
});

describe("history", () => {
  it("decays a use to half after one half-life", () => {
    const [e] = use([], "page:energy", NOW);
    assert.equal(decayed(e!, NOW), 1);
    assert.ok(Math.abs(decayed(e!, NOW + HALF_LIFE_MS) - 0.5) < 1e-9);
  });

  it("adds to the decayed weight and moves the pick to the front", () => {
    let h = use([], "page:energy", NOW - HALF_LIFE_MS);
    h = use(h, "page:home", NOW - DAY);
    h = use(h, "page:energy", NOW);
    assert.deepEqual(
      h.map((e) => e.id),
      ["page:energy", "page:home"],
    );
    assert.ok(Math.abs(h[0]!.weight - 1.5) < 1e-9);
    assert.equal(h[0]!.last, NOW);
  });

  it("caps the history by dropping the least valuable entry", () => {
    let h: UseEntry[] = [];
    // One stale but once-popular pick, then MAX_HISTORY fresh ones.
    h = recordUse(h, { id: "old", group: "Pages", label: "Old", action: { kind: "route", path: "/old" } }, NOW - 60 * DAY);
    for (let i = 0; i < MAX_HISTORY; i++) h = recordUse(h, { id: `p${i}`, group: "Pages", label: `P${i}`, action: { kind: "route", path: `/p${i}` } }, NOW - i * 1000);
    assert.equal(h.length, MAX_HISTORY);
    assert.ok(!h.some((e) => e.id === "old"));
    assert.ok(h.some((e) => e.id === "p0"));
  });

  it("boost grows with use, shrinks with age and is capped", () => {
    const once = use([], "page:home", NOW)[0];
    const often = use([], "page:home", NOW, 50)[0];
    const stale = use([], "page:home", NOW - 8 * HALF_LIFE_MS)[0];
    assert.equal(boost(undefined, NOW), 0);
    assert.ok(boost(once, NOW) > 0);
    assert.equal(boost(often, NOW), MAX_BOOST);
    assert.ok(boost(stale, NOW) < boost(once, NOW));
  });

  it("drops malformed stored entries", () => {
    const good = use([], "page:home", NOW);
    const raw = JSON.stringify([...good, { id: 3 }, null, { id: "x", label: "X", group: "Nope", weight: 1, last: 1, action: { kind: "route" } }]);
    assert.deepEqual(parseHistory(raw), JSON.parse(JSON.stringify(good)));
    assert.deepEqual(parseHistory("{not json"), []);
    assert.deepEqual(parseHistory(null), []);
  });
});

describe("rank", () => {
  it("without history sorts by text score, then name", () => {
    assert.deepEqual(ids(rank("kitchen", DOCS, [], NOW), "Entities"), ["e:light.kitchen", "e:light.kitchen_strip", "e:sensor.kitchen_temp"]);
  });

  it("lifts recently / often used hits within their group", () => {
    const h = use([], "e:sensor.kitchen_temp", NOW - DAY, 3);
    assert.equal(ids(rank("kitchen", DOCS, h, NOW), "Entities")[0], "e:sensor.kitchen_temp");
  });

  it("a stale pick no longer outranks better matches", () => {
    const h = use([], "e:sensor.kitchen_temp", NOW - 20 * HALF_LIFE_MS, 3);
    assert.equal(ids(rank("kitchen", DOCS, h, NOW), "Entities")[0], "e:light.kitchen");
  });

  it("orders groups by their best hit", () => {
    // "Kitchen" (room) is an exact match: Rooms before Entities.
    assert.deepEqual(
      rank("kitchen", DOCS, [], NOW).map((g) => g.group),
      ["Rooms", "Entities"],
    );
    // Heavy recent use of an entity moves its group ahead of the exact room match.
    const h = use([], "e:light.kitchen_strip", NOW, 50);
    const groups = rank("kitchen", DOCS, h, NOW);
    assert.equal(groups[0]!.group, "Entities");
    assert.equal(groups[0]!.hits[0]!.id, "e:light.kitchen_strip");
  });

  it("empty query: recent picks first (newest first), then commands and pages without duplicates", () => {
    let h = use([], "page:energy", NOW - 2 * DAY);
    h = use(h, "e:light.kitchen", NOW - DAY);
    const groups = rank("", DOCS, h, NOW);
    assert.equal(groups[0]!.group, "Recent");
    assert.deepEqual(ids(groups, "Recent"), ["e:light.kitchen", "page:energy"]);
    assert.deepEqual(ids(groups, "Pages"), ["page:home"]);
    assert.deepEqual(ids(groups, "Commands"), ["cmd:new-chat"]);
  });

  it("empty query: recent is capped and skips entries that no longer exist", () => {
    let h: UseEntry[] = recordUse([], { id: "e:light.gone", group: "Entities", label: "Gone", action: { kind: "entity", entityId: "light.gone" } }, NOW);
    for (const d of DOCS) h = recordUse(h, d, NOW - DAY);
    const recent = ids(rank("", DOCS, h, NOW), "Recent");
    assert.equal(recent.length, RECENT_LIMIT);
    assert.ok(!recent.includes("e:light.gone"));
  });

  it("remembers questions for Alfred: listed when recent, matched by text", () => {
    const h = recordUse([], { id: "ask:which lights are on?", group: "Commands", label: 'Ask Alfred: "Which lights are on?"', action: { kind: "ask", query: "Which lights are on?" } }, NOW);
    assert.deepEqual(ids(rank("", DOCS, h, NOW), "Recent"), ["ask:which lights are on?"]);
    assert.deepEqual(ids(rank("lights", DOCS, h, NOW), "Commands"), ["ask:which lights are on?"]);
  });
});
