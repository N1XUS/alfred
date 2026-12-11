// Unit tests for the HA-style card helpers (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  aspectPercent,
  clampPercent,
  elementPosition,
  entityRows,
  glanceLayout,
  hoursToShow,
  iframeSandbox,
  iframeUrl,
  inLogbookScope,
  logbookScope,
  maxItems,
  moveElement,
  pictureElements,
  safeImageUrl,
  splitHistoryEntities,
  tapAction,
} from "./haCards.ts";

describe("hoursToShow / maxItems", () => {
  it("defaults, rounds and clamps", () => {
    assert.equal(hoursToShow(undefined), 24);
    assert.equal(hoursToShow("48"), 48);
    assert.equal(hoursToShow(0), 24);
    assert.equal(hoursToShow(5000), 720);
    assert.equal(hoursToShow(500, 24, 168), 168);
    assert.equal(hoursToShow(2.4), 2);
    assert.equal(maxItems(undefined), 10);
    assert.equal(maxItems(1000), 100);
    assert.equal(maxItems("3"), 3);
  });
});

describe("splitHistoryEntities", () => {
  const states: Record<string, { state: string; attributes?: Record<string, unknown> }> = {
    "sensor.temp": { state: "21.5", attributes: { unit_of_measurement: "°C" } },
    "sensor.power": { state: "unavailable", attributes: { unit_of_measurement: "W" } },
    "sensor.count": { state: "3" },
    "light.kitchen": { state: "on" },
    "binary_sensor.door": { state: "off" },
  };
  it("puts numeric entities first, state entities on the timeline", () => {
    const r = splitHistoryEntities(["light.kitchen", "sensor.temp", "binary_sensor.door", "sensor.power", "sensor.count", "sensor.missing"], (id) => states[id]);
    assert.deepEqual(r.numeric, ["sensor.temp", "sensor.power", "sensor.count"]);
    assert.deepEqual(r.timeline, ["light.kitchen", "binary_sensor.door", "sensor.missing"]);
  });
});

describe("entityRows / tapAction", () => {
  it("accepts ids and {entity} objects", () => {
    assert.deepEqual(
      entityRows(["light.a", " ", { entity: "switch.b", name: "B" }, { name: "no entity" }, 3]).map((r) => [r.entity, r.name]),
      [
        ["light.a", undefined],
        ["switch.b", "B"],
      ],
    );
    assert.deepEqual(entityRows("light.a"), []);
  });
  it("reads tap actions", () => {
    assert.deepEqual(tapAction(undefined), { action: "more-info" });
    assert.deepEqual(tapAction({ action: "toggle" }), { action: "toggle" });
    assert.deepEqual(tapAction({ action: "navigate" }, { action: "none" }), { action: "none" });
    assert.deepEqual(tapAction({ action: "call-service", service: "light.turn_on", service_data: { brightness: 10 }, target: { entity_id: "light.a" } }), {
      action: "perform-action",
      domain: "light",
      service: "turn_on",
      data: { brightness: 10, entity_id: "light.a" },
    });
    assert.deepEqual(tapAction({ action: "perform-action", perform_action: "Bad Name" }), { action: "more-info" });
  });
});

describe("logbookScope", () => {
  it("merges entities and target", () => {
    const s = logbookScope({ entities: ["light.a", { entity: "light.b" }], target: { entity_id: "light.a", area_id: ["kitchen"], device_id: "dev1" } });
    assert.deepEqual(s, { entities: ["light.a", "light.b"], areas: ["kitchen"], devices: ["dev1"] });
    assert.ok(inLogbookScope(s, "light.b", null, null));
    assert.ok(inLogbookScope(s, "sensor.x", "kitchen", null));
    assert.ok(inLogbookScope(s, "sensor.y", null, "dev1"));
    assert.ok(!inLogbookScope(s, "sensor.z", "hall", "dev2"));
    assert.ok(!inLogbookScope(s, null, null, null));
  });
  it("shows everything without a filter", () => {
    const s = logbookScope({});
    assert.ok(inLogbookScope(s, null, null, null));
    assert.ok(inLogbookScope(s, "light.a", null, null));
  });
});

describe("glanceLayout", () => {
  it("defaults to one column per entity up to 5", () => {
    assert.deepEqual(glanceLayout({}, 3), { columns: 3, showName: true, showIcon: true, showState: true });
    assert.equal(glanceLayout({}, 9).columns, 5);
    assert.equal(glanceLayout({}, 0).columns, 1);
  });
  it("honours columns (1…12) and show flags", () => {
    assert.equal(glanceLayout({ columns: 8 }, 3).columns, 8);
    assert.equal(glanceLayout({ columns: 40 }, 3).columns, 12);
    assert.equal(glanceLayout({ columns: 0 }, 2).columns, 2);
    const l = glanceLayout({ show_name: false, show_state: false }, 1);
    assert.equal(l.showName, false);
    assert.equal(l.showIcon, true);
    assert.equal(l.showState, false);
  });
});

describe("picture-elements positions", () => {
  it("clamps percentages", () => {
    assert.equal(clampPercent("40%"), 40);
    assert.equal(clampPercent(" 12.34 "), 12.3);
    assert.equal(clampPercent(140), 100);
    assert.equal(clampPercent("-5%"), 0);
    assert.equal(clampPercent("calc(10px)"), 50);
    assert.equal(clampPercent(undefined, 20), 20);
  });
  it("reads and moves an element", () => {
    assert.deepEqual(elementPosition({ style: { left: "10%", top: "90%" } }), { left: 10, top: 90 });
    assert.deepEqual(elementPosition({}), { left: 50, top: 50 });
    const moved = moveElement({ type: "icon", style: { left: "1%", color: "red" } }, 120, -3);
    assert.deepEqual(moved.style, { left: "100%", top: "0%", color: "red" });
  });
  it("keeps only drawable elements", () => {
    const els = pictureElements([
      { type: "state-badge", entity: "sensor.t" },
      { type: "state-label" },
      { type: "icon", icon: "mdi:lightbulb" },
      { type: "icon" },
      { type: "image", camera_image: "camera.door" },
      { type: "conditional", entity: "x" },
      null,
    ]);
    assert.deepEqual(
      els.map((e) => e.type),
      ["state-badge", "icon", "image"],
    );
  });
});

describe("URLs", () => {
  it("allows hub paths and http(s) only", () => {
    assert.equal(safeImageUrl("/api/image_proxy/image.plan?token=x"), "api/image_proxy/image.plan?token=x");
    assert.equal(safeImageUrl("https://example.com/plan.png"), "https://example.com/plan.png");
    assert.equal(safeImageUrl("javascript:alert(1)"), null);
    assert.equal(safeImageUrl("data:image/png;base64,AAAA"), null);
    assert.equal(safeImageUrl("//evil.example/x.png"), null);
    assert.equal(safeImageUrl("https://a.example/x y.png"), null);
    assert.equal(safeImageUrl(42), null);
    assert.equal(iframeUrl("http://192.168.1.5:3000/d/abc"), "http://192.168.1.5:3000/d/abc");
    assert.equal(iframeUrl("ftp://x"), null);
    assert.equal(iframeUrl("https://"), null);
  });
  it("never grants same-origin scripts on Alfred's origin", () => {
    const page = "http://alfred.local:8123";
    const same = iframeSandbox("api/thing", page);
    assert.ok(same.includes("allow-scripts"));
    assert.ok(!same.includes("allow-same-origin"));
    assert.ok(!iframeSandbox("http://alfred.local:8123/x", page).includes("allow-same-origin"));
    assert.ok(iframeSandbox("https://grafana.example/d/1", page).includes("allow-same-origin"));
  });
  it("reads aspect ratios", () => {
    assert.equal(aspectPercent(undefined), 50);
    assert.equal(aspectPercent("75%"), 75);
    assert.equal(aspectPercent("16:9"), 56.25);
    assert.equal(aspectPercent("16x9"), 56.25);
    assert.equal(aspectPercent("2"), 50);
    assert.equal(aspectPercent("1:100"), 300);
    assert.equal(aspectPercent("abc"), 50);
  });
});
