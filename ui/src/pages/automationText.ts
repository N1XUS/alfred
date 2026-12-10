// i18n: strict
// Plain-language summaries of automation triggers, conditions and actions (`automations.describe.*`).
// Call while rendering (computed / JSX): the text follows the active language.
import type { Action, Condition, Trigger } from "../api/types.ts";
import { t } from "../lib/i18n.ts";

/** Labels of device steps seen in a device's catalog, by `entity_id|domain|type|subtype` (filled by DeviceStep). */
export const deviceStepLabels = new Map<string, string>();

function deviceText(x: Record<string, unknown>): string {
  const known = deviceStepLabels.get([x.entity_id ?? "", x.domain ?? "", x.type ?? "", x.subtype ?? ""].join("|"));
  if (known) return known;
  if (!x.type) return x.device_id ? t("automations.describe.device.pick_action") : t("automations.describe.device.pick_device");
  const what = String(x.subtype ?? x.type).replace(/_/g, " ");
  return x.entity_id ? t("automations.describe.device.with_entity", { entity: String(x.entity_id), what }) : t("automations.describe.device.generic", { what });
}

/** A config value as text (objects as JSON, "?" when missing). */
const str = (v: unknown) => (v === undefined || v === null ? "?" : typeof v === "object" ? JSON.stringify(v) : String(v));
/** Entity ids / values as one text. */
const list = (v: unknown) => (Array.isArray(v) ? v.join(", ") : str(v));
/** `select` flag for an optional part of a message. */
const has = (v: unknown) => (v === undefined || v === null || v === "" || v === false ? "no" : "yes");
/** Length of a step list (0 when not a list). */
const len = (v: unknown) => (Array.isArray(v) ? v.length : 0);

/** Trigger type: HA 2024.10+ writes `trigger:`, older configs `platform:`. */
export function triggerPlatform(t: Record<string, unknown>): string {
  return String(t.trigger ?? t.platform ?? "state");
}

export function describeTrigger(trigger: Trigger): string {
  const x = trigger as Record<string, unknown>;
  const platform = triggerPlatform(x);
  switch (platform) {
    case "device":
      return deviceText(x);
    case "state":
      return t("automations.describe.trigger.state", {
        entity: list(x.entity_id),
        from_set: has(x.from),
        from: str(x.from),
        to_set: has(x.to),
        to: str(x.to),
        for_set: has(x.for),
        for: str(x.for),
      });
    case "numeric_state":
      return t("automations.describe.trigger.numeric_state", {
        entity: list(x.entity_id),
        above_set: has(x.above),
        above: str(x.above),
        below_set: has(x.below),
        below: str(x.below),
      });
    case "time":
      return t("automations.describe.trigger.time", { at: str(x.at) });
    case "time_pattern": {
      const parts = [
        x.hours ? t("automations.describe.trigger.pattern_hours", { v: str(x.hours) }) : "",
        x.minutes ? t("automations.describe.trigger.pattern_minutes", { v: str(x.minutes) }) : "",
        x.seconds ? t("automations.describe.trigger.pattern_seconds", { v: str(x.seconds) }) : "",
      ].filter(Boolean);
      return t("automations.describe.trigger.time_pattern", { pattern: parts.join(" ") || "…" });
    }
    case "sun":
      return t("automations.describe.trigger.sun", { event: x.event === "sunrise" ? "sunrise" : "sunset", offset_set: has(x.offset), offset: str(x.offset) });
    case "event":
      return t("automations.describe.trigger.event", { type: str(x.event_type) });
    case "webhook":
      return t("automations.describe.trigger.webhook", { id: str(x.webhook_id) });
    case "start":
    case "homeassistant":
      return t("automations.describe.trigger.hub_start");
    case "template":
      return t("automations.describe.template");
    case "mqtt":
      return t("automations.describe.trigger.mqtt", { topic: str(x.topic) });
    case "zone":
      return t("automations.describe.trigger.zone", { entity: list(x.entity_id), event: x.event === "leave" ? "leave" : "enter", zone: str(x.zone) });
    case "tag":
      return t("automations.describe.trigger.tag", { tag: list(x.tag_id) });
    case "conversation": {
      const c = Array.isArray(x.command) ? x.command : [x.command ?? "?"];
      return t("automations.describe.trigger.conversation", { text: str(c[0]), more: c.length - 1 });
    }
    default:
      return platform;
  }
}

export function describeCondition(c: Condition): string {
  const x = c as Record<string, unknown>;
  switch (c.condition) {
    case "device":
      return deviceText(x);
    case "state":
      return t("automations.describe.condition.state", { entity: list(x.entity_id), state: list(x.state) });
    case "numeric_state":
      return t("automations.describe.condition.numeric_state", {
        entity: list(x.entity_id),
        above_set: has(x.above),
        above: str(x.above),
        below_set: has(x.below),
        below: str(x.below),
      });
    case "time":
      return t("automations.describe.condition.time", {
        after_set: has(x.after),
        after: str(x.after),
        before_set: has(x.before),
        before: str(x.before),
        days_set: Array.isArray(x.weekday) && x.weekday.length ? "yes" : "no",
        days: Array.isArray(x.weekday) ? x.weekday.join(", ") : "",
      });
    case "sun":
      return t("automations.describe.condition.sun", { after_set: has(x.after), after: str(x.after), before_set: has(x.before), before: str(x.before) });
    case "template":
      return t("automations.describe.template");
    default:
      return String(c.condition);
  }
}

/** Which form an action uses. Structural keys win over leaf keys (`if` also has `then`). */
export function actionType(a: Action): string {
  const r = a as Record<string, unknown>;
  // A device is picked before what it should do, so `type` may be missing yet.
  if ("device_id" in r && !("service" in r) && !("action" in r) && !("condition" in r)) return "device";
  for (const k of [
    "choose",
    "if",
    "repeat",
    "parallel",
    "sequence",
    "wait_for_trigger",
    "wait_template",
    "variables",
    "stop",
    "set_conversation_response",
    "service",
    "delay",
    "notify",
    "scene",
    "event",
    "ai",
    "condition",
  ]) {
    if (k in a) return k;
  }
  return "other";
}

function repeatHow(r: Record<string, unknown>): string {
  if ("count" in r) {
    return typeof r.count === "number"
      ? t("automations.describe.action.repeat_count", { n: r.count })
      : t("automations.describe.action.repeat_count_text", { n: str(r.count) });
  }
  if ("while" in r) return t("automations.describe.action.repeat_while");
  if ("until" in r) return t("automations.describe.action.repeat_until");
  return t("automations.describe.action.repeat_for_each");
}

export function describeAction(a: Action): string {
  const x = a as Record<string, unknown>;
  switch (actionType(a)) {
    case "device":
      return deviceText(x);
    case "service": {
      const target = (x.target as Record<string, unknown> | undefined)?.entity_id;
      return t("automations.describe.action.call", { service: str(x.service), target_set: has(target), target: list(target) });
    }
    case "delay":
      return t("automations.describe.action.wait", { delay: str(x.delay) });
    case "notify":
      return t("automations.describe.action.notify", { text: str(x.notify) });
    case "scene":
      return t("automations.describe.action.scene", { scene: str(x.scene) });
    case "event":
      return t("automations.describe.action.fire_event", { event: str(x.event) });
    case "ai":
      return t("automations.describe.action.ai");
    case "condition":
      return t("automations.describe.action.condition", { condition: describeCondition(a as Condition) });
    case "if":
      return t("automations.describe.action.if", { conditions: len(x.if), then: len(x.then), else: len(x.else) });
    case "choose":
      return t("automations.describe.action.choose", { n: len(x.choose) });
    case "repeat": {
      const r = (x.repeat ?? {}) as Record<string, unknown>;
      return t("automations.describe.action.repeat", { how: repeatHow(r), n: len(r.sequence) });
    }
    case "parallel":
      return t("automations.describe.action.parallel", { n: len(x.parallel) });
    case "sequence":
      return t("automations.describe.action.sequence", { n: len(x.sequence) });
    case "wait_template":
      return t("automations.describe.action.wait_template");
    case "wait_for_trigger":
      return t("automations.describe.action.wait_for_trigger", { n: len(x.wait_for_trigger), timeout_set: has(x.timeout), timeout: str(x.timeout) });
    case "variables": {
      const names = Object.keys((x.variables as object) ?? {}).join(", ");
      return names ? t("automations.describe.action.set_variables", { names }) : t("automations.describe.action.set_variables_none");
    }
    case "stop":
      return t("automations.describe.action.stop", { reason_set: has(x.stop), reason: str(x.stop) });
    case "set_conversation_response":
      return t("automations.describe.action.answer", { text: str(x.set_conversation_response) });
    default:
      return Object.keys(a)[0] ?? t("automations.describe.action.generic");
  }
}
