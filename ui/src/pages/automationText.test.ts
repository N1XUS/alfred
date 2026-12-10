// Plain-language step summaries follow the active language (`npm test`).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { beforeEach, describe, it } from "node:test";
import { locale, setCatalog } from "../lib/i18n.ts";
import type { Action, Condition, Trigger } from "../api/types.ts";
import { describeAction, describeCondition, describeTrigger } from "./automationText.ts";

function catalog(code: string): Record<string, string> {
  const raw = JSON.parse(readFileSync(new URL(`../locales/${code}/automations.json`, import.meta.url), "utf8")) as Record<string, string>;
  return Object.fromEntries(Object.entries(raw).map(([k, v]) => [`automations.${k}`, v]));
}
setCatalog("en", catalog("en"));
setCatalog("uk", catalog("uk"));
setCatalog("he", catalog("he"));

beforeEach(() => locale.set("en"));

describe("describeTrigger", () => {
  it("renders optional parts of a state trigger", () => {
    assert.equal(describeTrigger({ trigger: "state", entity_id: "light.hall" } as Trigger), "light.hall changes");
    assert.equal(describeTrigger({ platform: "state", entity_id: ["a", "b"], to: "on" } as Trigger), "a, b to on");
    assert.equal(describeTrigger({ trigger: "state", entity_id: "x", from: "off", to: "on", for: "00:05:00" } as Trigger), "x from off to on for 00:05:00");
  });

  it("handles sun, zone and sentences", () => {
    assert.equal(describeTrigger({ trigger: "sun", event: "sunrise", offset: "-00:10:00" } as Trigger), "Sunrise -00:10:00");
    assert.equal(describeTrigger({ trigger: "zone", entity_id: "person.a", event: "leave", zone: "zone.home" } as Trigger), "person.a leaves zone.home");
    assert.equal(describeTrigger({ trigger: "conversation", command: ["hi", "hello"] } as Trigger), "Sentence “hi” (+1)");
    assert.equal(describeTrigger({ trigger: "conversation", command: "hi" } as Trigger), "Sentence “hi”");
  });

  it("follows the language", () => {
    locale.set("uk");
    assert.equal(describeTrigger({ trigger: "time", at: "07:00" } as Trigger), "О 07:00");
    locale.set("he");
    assert.equal(describeTrigger({ trigger: "homeassistant" } as Trigger), "הפעלת הרכזת");
  });
});

describe("describeCondition", () => {
  it("renders numeric and time conditions", () => {
    assert.equal(describeCondition({ condition: "numeric_state", entity_id: "sensor.t", above: 20 } as Condition), "sensor.t > 20");
    assert.equal(describeCondition({ condition: "time", after: "08:00", weekday: ["mon", "tue"] } as Condition), "Time after 08:00 on mon, tue");
  });
});

describe("describeAction", () => {
  it("pluralizes step counts per language", () => {
    const a = { if: [{}], then: [{}, {}], else: [] } as unknown as Action;
    assert.equal(describeAction(a), "If 1 condition → 2 steps");
    locale.set("uk");
    assert.equal(describeAction({ parallel: [{}, {}, {}, {}, {}] } as unknown as Action), "Виконати 5 кроків паралельно");
    assert.equal(describeAction({ repeat: { count: 3, sequence: [{}] } } as unknown as Action), "Повторити 3 рази (1 крок)");
    locale.set("he");
    assert.equal(describeAction({ choose: [{}, {}] } as unknown as Action), "בחירה מתוך שתי אפשרויות");
  });

  it("renders service calls, stops and variables", () => {
    assert.equal(describeAction({ service: "light.turn_on", target: { entity_id: "light.a" } } as Action), "Call light.turn_on on light.a");
    assert.equal(describeAction({ stop: "" } as unknown as Action), "Stop");
    assert.equal(describeAction({ variables: {} } as unknown as Action), "Set variables");
  });
});
