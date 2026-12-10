// Unit tests for the developer tools' services / states / events / explain helpers (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { ServiceDesc, State } from "../api/types.ts";
import { readFileSync } from "node:fs";
import { setCatalog } from "./i18n.ts";
import { asHubEvent, eventMatches, eventSummary, pushEvent, validEventType, type LoggedEvent } from "./devEvents.ts";
import { clippedJson, explainPrompt, templateResultType } from "./devExplain.ts";
import { buildCallBody, coerceFormData, emptyTarget, fieldSchema, formValues, serviceOptions, serviceSchema, splitService, targetDomains } from "./devServices.ts";
import { attributesLine, filterStates, stateDomains, stateMatches } from "./devStates.ts";

// The English developer catalog, so texts read as in the UI (without it t() returns the keys).
const en = JSON.parse(readFileSync(new URL("../locales/en/developer.json", import.meta.url), "utf8")) as Record<string, string>;
setCatalog("en", Object.fromEntries(Object.entries(en).map(([k, v]) => [`developer.${k}`, v])));

const svc = (domain: string, service: string, name = "", fields: ServiceDesc["fields"] = {}): ServiceDesc => ({ domain, service, name, description: "", fields });

describe("services", () => {
  it("splits ids", () => {
    assert.deepEqual(splitService(" light.turn_on "), ["light", "turn_on"]);
    assert.equal(splitService("light"), null);
    assert.equal(splitService("Light.on"), null);
  });

  it("lists options sorted, labelled by name", () => {
    assert.deepEqual(serviceOptions([svc("switch", "toggle", "Toggle"), svc("light", "turn_on", "turn_on")]), [
      { id: "light.turn_on", label: undefined },
      { id: "switch.toggle", label: "switch.toggle · Toggle" },
    ]);
  });

  it("infers field types from the hub's hints", () => {
    assert.deepEqual(fieldSchema("brightness", { description: "0-255" }), { title: "brightness", description: "0-255", type: "integer", minimum: 0, maximum: 255 });
    assert.deepEqual(fieldSchema("flash", { description: "short|long" }).enum, ["short", "long"]);
    assert.equal(fieldSchema("transition", { description: "seconds" }).type, "number");
    assert.equal(fieldSchema("rgb_color", { description: "[r,g,b]" })["x-json"], true);
    assert.equal(fieldSchema("x", { example: true }).type, "boolean");
    assert.equal(fieldSchema("x", { example: 3 }).type, "number");
    assert.equal(fieldSchema("entity_id", {}).format, "entities");
    assert.equal(fieldSchema("message", { description: "text to speak" }).type, "string");
  });

  it("builds the form schema with required fields", () => {
    const s = serviceSchema(svc("notify", "send", "", { message: { required: true }, title: {} }));
    assert.deepEqual(Object.keys(s.properties ?? {}), ["message", "title"]);
    assert.deepEqual(s.required, ["message"]);
    assert.deepEqual(serviceSchema(undefined).properties, {});
  });

  it("coerces form values and back", () => {
    const schema = serviceSchema(svc("light", "turn_on", "", { rgb_color: { description: "[r,g,b]" }, effect: {} }));
    assert.deepEqual(coerceFormData(schema, { rgb_color: "[255, 0, 0]", effect: "", other: undefined, list: [] }), { rgb_color: [255, 0, 0] });
    assert.deepEqual(coerceFormData(schema, { rgb_color: "[oops" }), { rgb_color: "[oops" });
    assert.deepEqual(formValues(schema, { rgb_color: [1, 2, 3], effect: "x" }), { rgb_color: "[1,2,3]", effect: "x" });
  });

  it("adds the picked target, merging one already in the data", () => {
    assert.deepEqual(buildCallBody({ a: 1 }, emptyTarget()), { a: 1 });
    assert.deepEqual(buildCallBody({ a: 1, target: { entity_id: "light.x" } }, { entity_id: ["light.x", "light.y"], area_id: ["kitchen"], device_id: [] }), {
      a: 1,
      target: { entity_id: ["light.x", "light.y"], area_id: ["kitchen"] },
    });
  });

  it("suggests target domains", () => {
    assert.deepEqual(targetDomains("light", ["light", "switch"]), ["light"]);
    assert.deepEqual(targetDomains("homeassistant", ["light"]), []);
  });
});

const st = (entity_id: string, state: string, attributes: Record<string, unknown> = {}): State => ({ entity_id, state, attributes, last_changed: "", last_updated: "" }) as State;

describe("states", () => {
  const list = [
    st("sensor.temp", "21.5", { friendly_name: "Kitchen temperature", device_class: "temperature", unit_of_measurement: "°C" }),
    st("light.kitchen", "on", { friendly_name: "Kitchen ceiling", brightness: 200 }),
    st("light.hall", "off", { friendly_name: "Hall" }),
  ];

  it("matches id, name and state tokens", () => {
    assert.ok(stateMatches(list[0]!, "KITCHEN temp"));
    assert.ok(!stateMatches(list[2]!, "kitchen"));
    assert.ok(stateMatches(list[1]!, "on"));
  });

  it("matches attribute and state filters", () => {
    assert.ok(stateMatches(list[0]!, "device_class=temp"));
    assert.ok(stateMatches(list[1]!, "brightness="));
    assert.ok(!stateMatches(list[2]!, "brightness="));
    assert.ok(stateMatches(list[2]!, "state=off"));
  });

  it("filters by domain and sorts by id", () => {
    assert.deepEqual(
      filterStates(list, "", "light").map((s) => s.entity_id),
      ["light.hall", "light.kitchen"],
    );
    assert.deepEqual(stateDomains(list), ["light", "sensor"]);
  });

  it("summarises attributes on one line", () => {
    assert.equal(attributesLine(list[1]!.attributes), "brightness: 200");
    assert.equal(attributesLine({ a: "x".repeat(50) }, 20).length, 20);
  });
});

describe("events", () => {
  const ev = (seq: number): LoggedEvent => ({ seq, event: { event_type: "x", data: {} } });

  it("keeps the newest events, newest first", () => {
    let l: LoggedEvent[] = [];
    for (let i = 0; i < 5; i++) l = pushEvent(l, ev(i), 3);
    assert.deepEqual(
      l.map((e) => e.seq),
      [4, 3, 2],
    );
  });

  it("validates websocket payloads", () => {
    assert.equal(asHubEvent(null), null);
    assert.equal(asHubEvent({ data: {} }), null);
    assert.deepEqual(asHubEvent({ event_type: "a", origin: "LOCAL" }), { event_type: "a", data: {}, origin: "LOCAL", time_fired: undefined, context: undefined });
  });

  it("filters on type and data", () => {
    const e = { event_type: "call_service", data: { domain: "light", service: "turn_on" } };
    assert.ok(eventMatches(e, ""));
    assert.ok(eventMatches(e, "CALL"));
    assert.ok(eventMatches(e, "turn_on"));
    assert.ok(!eventMatches(e, "switch"));
  });

  it("summarises events", () => {
    assert.equal(eventSummary({ event_type: "state_changed", data: { entity_id: "light.a", old_state: { state: "off" }, new_state: { state: "on" } } }), "light.a: off → on");
    assert.equal(eventSummary({ event_type: "state_changed", data: { entity_id: "light.a", old_state: null, new_state: { state: "on" } } }), "light.a: – → on");
    assert.equal(eventSummary({ event_type: "call_service", data: { domain: "light", service: "turn_on" } }), "light.turn_on");
    assert.equal(eventSummary({ event_type: "x", data: { entity_id: "a.b" } }), "a.b");
    assert.equal(eventSummary({ event_type: "x", data: [] }), "");
  });

  it("validates event types", () => {
    assert.ok(validEventType("my_event"));
    assert.ok(!validEventType(""));
    assert.ok(!validEventType("has space"));
  });
});

describe("explain", () => {
  it("builds a chat question with the payload", () => {
    const p = explainPrompt("state", "light.a", { state: "on" });
    assert.match(p, /^Explain this entity state/);
    assert.match(p, /```json\n\{\n {2}"state": "on"\n\}\n```$/);
    assert.match(explainPrompt("template", "x", "{{ 1 }}"), /```\n\{\{ 1 \}\}\n```$/);
  });

  it("cuts long payloads", () => {
    const s = clippedJson("x".repeat(30), 10);
    assert.ok(s.startsWith("x".repeat(10) + "\n… (cut, 20 more"));
  });

  it("reads template result types", () => {
    assert.equal(templateResultType("42"), "number");
    assert.equal(templateResultType("True"), "boolean");
    assert.equal(templateResultType('["a"]'), "list");
    assert.equal(templateResultType('{"a": 1}'), "mapping");
    assert.equal(templateResultType("{not json}"), "text");
    assert.equal(templateResultType("None"), "none");
    assert.equal(templateResultType("hello"), "text");
  });
});
