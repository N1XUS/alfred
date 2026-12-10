// Unit tests for dashboard visibility conditions (`npm test`).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import type { Dashboard, DashboardCard, Role } from "../api/types.ts";
import { setCatalog } from "./i18n.ts";
import {
  badgeIds,
  badgesFromIds,
  checkCondition,
  dashboardViews,
  describeVisibility,
  hasVisibility,
  isVisible,
  normalizeBadge,
  normalizeCard,
  screenQuery,
  visibleIds,
  type VisibilityContext,
} from "./visibility.ts";

// describeVisibility renders `dashboards.visibility.*` messages: load the English catalog.
const dashboardsEn = JSON.parse(readFileSync(new URL("../locales/en/dashboards.json", import.meta.url), "utf8")) as Record<string, string>;
setCatalog("en", Object.fromEntries(Object.entries(dashboardsEn).map(([k, v]) => [`dashboards.${k}`, v])));

const STATES: Record<string, string> = {
  "binary_sensor.doorbell": "on",
  "sensor.temp": "21.5",
  "sensor.broken": "unavailable",
  "light.kitchen": "off",
};

function ctx(opts: { user?: string | null; role?: Role | null; width?: number | null } = {}): VisibilityContext {
  const width = opts.width === undefined ? 1024 : opts.width;
  return {
    state: (id) => STATES[id],
    userId: () => (opts.user === undefined ? "u1" : opts.user),
    role: () => (opts.role === undefined ? "member" : opts.role),
    media: (q) => {
      if (width === null) return undefined;
      const min = /min-width:\s*(\d+)px/.exec(q);
      const max = /max-width:\s*(\d+)px/.exec(q);
      return (!min || width >= Number(min[1])) && (!max || width <= Number(max[1]));
    },
  };
}

describe("state", () => {
  it("matches one or a list of states", () => {
    assert.equal(checkCondition({ condition: "state", entity: "binary_sensor.doorbell", state: "on" }, ctx()), true);
    assert.equal(checkCondition({ condition: "state", entity: "binary_sensor.doorbell", state: "off" }, ctx()), false);
    assert.equal(checkCondition({ condition: "state", entity: "light.kitchen", state: ["on", "off"] }, ctx()), true);
  });
  it("state_not", () => {
    assert.equal(checkCondition({ condition: "state", entity: "sensor.broken", state_not: ["unavailable", "unknown"] }, ctx()), false);
    assert.equal(checkCondition({ condition: "state", entity: "light.kitchen", state_not: "unavailable" }, ctx()), true);
  });
  it("an entity the user cannot see (no state) never matches, not even state_not", () => {
    assert.equal(checkCondition({ condition: "state", entity: "lock.front", state_not: "locked" }, ctx()), false);
  });
  it("no state given fails", () => {
    assert.equal(checkCondition({ condition: "state", entity: "light.kitchen" }, ctx()), false);
  });
  it("HA legacy shape without `condition`", () => {
    assert.equal(checkCondition({ entity: "binary_sensor.doorbell", state: "on" }, ctx()), true);
    assert.equal(checkCondition({ entity: "sensor.temp", above: 20 }, ctx()), true);
  });
});

describe("numeric_state", () => {
  it("above / below are exclusive", () => {
    assert.equal(checkCondition({ condition: "numeric_state", entity: "sensor.temp", above: 21 }, ctx()), true);
    assert.equal(checkCondition({ condition: "numeric_state", entity: "sensor.temp", above: 21.5 }, ctx()), false);
    assert.equal(checkCondition({ condition: "numeric_state", entity: "sensor.temp", below: "22" }, ctx()), true);
    assert.equal(checkCondition({ condition: "numeric_state", entity: "sensor.temp", above: 18, below: 21 }, ctx()), false);
  });
  it("non-numeric states and missing limits fail", () => {
    assert.equal(checkCondition({ condition: "numeric_state", entity: "sensor.broken", above: 0 }, ctx()), false);
    assert.equal(checkCondition({ condition: "numeric_state", entity: "sensor.temp" }, ctx()), false);
    assert.equal(checkCondition({ condition: "numeric_state", entity: "sensor.nope", below: 100 }, ctx()), false);
  });
});

describe("screen", () => {
  it("media query and width shorthands", () => {
    assert.equal(checkCondition({ condition: "screen", media_query: "(min-width: 768px)" }, ctx({ width: 1024 })), true);
    assert.equal(checkCondition({ condition: "screen", media_query: "(min-width: 768px)" }, ctx({ width: 400 })), false);
    assert.equal(checkCondition({ condition: "screen", max_width: 600 }, ctx({ width: 400 })), true);
    assert.equal(checkCondition({ condition: "screen", min_width: 600, max_width: 900 }, ctx({ width: 1000 })), false);
  });
  it("passes while the screen cannot be measured", () => {
    assert.equal(checkCondition({ condition: "screen", min_width: 5000 }, ctx({ width: null })), true);
  });
  it("needs a query", () => {
    assert.equal(checkCondition({ condition: "screen" }, ctx()), false);
  });
  it("screenQuery", () => {
    assert.equal(screenQuery({ min_width: 768 }), "(min-width: 768px)");
    assert.equal(screenQuery({ min_width: 1, max_width: 2 }), "(min-width: 1px) and (max-width: 2px)");
    assert.equal(screenQuery({ media_query: " (orientation: portrait) ", min_width: 3 }), "(orientation: portrait)");
  });
});

describe("user / role", () => {
  it("user ids", () => {
    assert.equal(checkCondition({ condition: "user", users: ["u1", "u2"] }, ctx()), true);
    assert.equal(checkCondition({ condition: "user", users: ["u2"] }, ctx()), false);
    assert.equal(checkCondition({ condition: "user", users: ["u1"] }, ctx({ user: null })), false);
    assert.equal(checkCondition({ condition: "user", users: [] }, ctx()), false);
  });
  it("roles (own condition or on `user`)", () => {
    assert.equal(checkCondition({ condition: "role", roles: ["owner", "admin"] }, ctx({ role: "admin" })), true);
    assert.equal(checkCondition({ condition: "role", roles: ["owner", "admin"] }, ctx({ role: "guest" })), false);
    assert.equal(checkCondition({ condition: "user", users: ["x"], roles: ["guest"] }, ctx({ role: "guest" })), true);
    assert.equal(checkCondition({ condition: "role", roles: ["member"] }, ctx({ role: null })), false);
  });
});

describe("and / or / lists", () => {
  const door = { condition: "state", entity: "binary_sensor.doorbell", state: "on" } as const;
  const wide = { condition: "screen", min_width: 768 } as const;
  it("and / or", () => {
    assert.equal(checkCondition({ condition: "and", conditions: [door, wide] }, ctx({ width: 400 })), false);
    assert.equal(checkCondition({ condition: "or", conditions: [door, wide] }, ctx({ width: 400 })), true);
    assert.equal(checkCondition({ condition: "or", conditions: [] }, ctx()), false);
    assert.equal(checkCondition({ condition: "and" }, ctx()), false);
  });
  it("lists need every condition; none = always", () => {
    assert.equal(isVisible(undefined, ctx()), true);
    assert.equal(isVisible([], ctx()), true);
    assert.equal(isVisible([door, wide], ctx({ width: 1200 })), true);
    assert.equal(isVisible([door, wide], ctx({ width: 300 })), false);
    assert.equal(isVisible("nope", ctx()), false);
  });
  it("unknown conditions fail closed", () => {
    assert.equal(checkCondition({ condition: "sun", after: "sunset" }, ctx()), false);
    assert.equal(checkCondition(null, ctx()), false);
    assert.equal(checkCondition({ foo: 1 }, ctx()), false);
  });
});

describe("cards, views, badges", () => {
  it("HA conditional card unwraps to its card with visibility", () => {
    const c = normalizeCard({
      type: "conditional" as DashboardCard["type"],
      conditions: [{ entity: "binary_sensor.doorbell", state: "on" }],
      card: { type: "widget", entity: "camera.door", visibility: [{ condition: "screen", min_width: 600 }] },
    });
    assert.equal(c.type, "widget");
    assert.equal(c.entity, "camera.door");
    assert.deepEqual(c.visibility, [
      { condition: "state", entity: "binary_sensor.doorbell", state: "on" },
      { condition: "screen", min_width: 600 },
    ]);
    const plain: DashboardCard = { type: "tile", entities: ["light.a"] };
    assert.equal(normalizeCard(plain), plain);
  });
  it("top-level cards read as one view", () => {
    const d = { id: "x", title: "AI board", icon: null, cards: [{ type: "tile", entities: [] }] } as unknown as Dashboard;
    const v = dashboardViews(d);
    assert.equal(v.length, 1);
    assert.equal(v[0].title, "AI board");
    assert.equal(v[0].cards.length, 1);
  });
  it("badges: strings and objects; overrides survive edits", () => {
    assert.deepEqual(normalizeBadge("light.a"), { entity: "light.a" });
    assert.equal(normalizeBadge({ name: "x" }), null);
    assert.equal(normalizeBadge(""), null);
    const prev = ["light.a", { entity: "lock.front", name: "Front", icon: "lock" }];
    assert.deepEqual(badgeIds(prev), ["light.a", "lock.front"]);
    assert.deepEqual(badgesFromIds(["lock.front", "sensor.t"], prev), [{ entity: "lock.front", name: "Front", icon: "lock" }, "sensor.t"]);
  });
  it("visibleIds respects the hub's scope for non-admins", () => {
    const has = (id: string) => id in STATES;
    assert.deepEqual(visibleIds(["light.kitchen", "lock.front"], has, false), ["light.kitchen"]);
    assert.deepEqual(visibleIds(["light.kitchen", "lock.front"], has, true), ["light.kitchen", "lock.front"]);
  });
  it("hasVisibility", () => {
    assert.equal(hasVisibility({}), false);
    assert.equal(hasVisibility({ visibility: [] }), false);
    assert.equal(hasVisibility({ visibility: [{ condition: "role", roles: ["guest"] }] }), true);
  });
});

describe("describeVisibility", () => {
  const names = { entity: (id: string) => (id === "binary_sensor.doorbell" ? "Doorbell" : id), user: (id: string) => (id === "u1" ? "Anna" : id) };
  it("plain words", () => {
    assert.equal(describeVisibility(undefined, names), "Always shown");
    assert.equal(
      describeVisibility(
        [
          { condition: "state", entity: "binary_sensor.doorbell", state: "on" },
          { condition: "screen", media_query: "(min-width: 768px)" },
        ],
        names,
      ),
      "Shown when Doorbell is on and the screen is at least 768 px wide",
    );
    assert.equal(describeVisibility([{ condition: "user", users: ["u1", "u2"], roles: ["admin"] }], names), "Shown when the viewer is Anna, u2 or an admin");
    assert.equal(describeVisibility([{ condition: "numeric_state", entity: "sensor.t", above: 5, below: 9 }], names), "Shown when sensor.t is between 5 and 9");
    assert.equal(
      describeVisibility([{ condition: "or", conditions: [{ condition: "role", roles: ["guest"] }, { condition: "screen", max_width: 600 }] }], names),
      "Shown when (the viewer is a guest or the screen is at most 600 px wide)",
    );
    assert.match(describeVisibility([{ condition: "sun" }], names), /unknown condition "sun" \(hidden\)/);
  });
});
