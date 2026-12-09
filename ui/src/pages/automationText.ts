// Plain-language summaries of automation triggers, conditions and actions.
import type { Action, Condition, Trigger } from "../api/types.ts";

/** Labels of device steps seen in a device's catalog, by `entity_id|domain|type|subtype` (filled by DeviceStep). */
export const deviceStepLabels = new Map<string, string>();

function deviceText(x: Record<string, unknown>): string {
  const known = deviceStepLabels.get([x.entity_id ?? "", x.domain ?? "", x.type ?? "", x.subtype ?? ""].join("|"));
  if (known) return known;
  if (!x.type) return x.device_id ? "Pick what the device does" : "Pick a device";
  const what = String(x.subtype ?? x.type).replace(/_/g, " ");
  return x.entity_id ? `${String(x.entity_id)}: ${what}` : `Device: ${what}`;
}

const list = (v: unknown) => (Array.isArray(v) ? v.join(", ") : String(v ?? "?"));

/** Trigger type: HA 2024.10+ writes `trigger:`, older configs `platform:`. */
export function triggerPlatform(t: Record<string, unknown>): string {
  return String(t.trigger ?? t.platform ?? "state");
}

export function describeTrigger(t: Trigger): string {
  const x = t as Record<string, unknown>;
  const platform = triggerPlatform(x);
  switch (platform) {
    case "device":
      return deviceText(x);
    case "state":
      return `${list(x.entity_id)}${x.from ? ` from ${x.from}` : ""}${x.to ? ` to ${x.to}` : " changes"}${x.for ? ` for ${x.for}` : ""}`;
    case "numeric_state":
      return `${list(x.entity_id)}${x.above !== undefined ? ` above ${x.above}` : ""}${x.below !== undefined ? ` below ${x.below}` : ""}`;
    case "time":
      return `At ${x.at ?? "?"}`;
    case "time_pattern":
      return `Every ${[x.hours && `h ${x.hours}`, x.minutes && `m ${x.minutes}`, x.seconds && `s ${x.seconds}`].filter(Boolean).join(" ") || "…"}`;
    case "sun":
      return `${x.event === "sunrise" ? "Sunrise" : "Sunset"}${x.offset ? ` ${x.offset}` : ""}`;
    case "event":
      return `Event ${x.event_type ?? "?"}`;
    case "webhook":
      return `Webhook ${x.webhook_id ?? "?"}`;
    case "start":
    case "homeassistant":
      return "Hub start";
    case "template":
      return "Template";
    case "mqtt":
      return `MQTT ${x.topic ?? "?"}`;
    case "zone":
      return `${list(x.entity_id)} ${x.event === "leave" ? "leaves" : "enters"} ${x.zone ?? "?"}`;
    case "tag":
      return `Tag ${list(x.tag_id)} scanned`;
    case "conversation": {
      const c = Array.isArray(x.command) ? x.command : [x.command ?? "?"];
      return `Sentence “${c[0]}”${c.length > 1 ? ` (+${c.length - 1})` : ""}`;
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
      return `${list(x.entity_id)} is ${list(x.state)}`;
    case "numeric_state":
      return `${list(x.entity_id)}${x.above !== undefined ? ` > ${x.above}` : ""}${x.below !== undefined ? ` < ${x.below}` : ""}`;
    case "time":
      return `Time${x.after ? ` after ${x.after}` : ""}${x.before ? ` before ${x.before}` : ""}${Array.isArray(x.weekday) && x.weekday.length ? ` on ${x.weekday.join(", ")}` : ""}`;
    case "sun":
      return `Sun${x.after ? ` after ${x.after}` : ""}${x.before ? ` before ${x.before}` : ""}`;
    case "template":
      return "Template";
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

const count = (x: unknown, word: string) => {
  const n = Array.isArray(x) ? x.length : 0;
  return `${n} ${word}${n === 1 ? "" : "s"}`;
};

export function describeAction(a: Action): string {
  const x = a as Record<string, unknown>;
  switch (actionType(a)) {
    case "device":
      return deviceText(x);
    case "service": {
      const target = (x.target as Record<string, unknown> | undefined)?.entity_id;
      return `Call ${x.service}${target ? ` on ${list(target)}` : ""}`;
    }
    case "delay":
      return `Wait ${typeof x.delay === "object" ? JSON.stringify(x.delay) : x.delay}`;
    case "notify":
      return `Notify “${x.notify}”`;
    case "scene":
      return `Activate ${x.scene}`;
    case "event":
      return `Fire event ${x.event}`;
    case "ai":
      return "Ask the assistant";
    case "condition":
      return `Continue if ${describeCondition(a as Condition)}`;
    case "if":
      return `If ${count(x.if, "condition")} → ${count(x.then, "step")}${Array.isArray(x.else) && x.else.length ? `, else ${count(x.else, "step")}` : ""}`;
    case "choose":
      return `Choose between ${count(x.choose, "option")}`;
    case "repeat": {
      const r = (x.repeat ?? {}) as Record<string, unknown>;
      const how = "count" in r ? `${r.count} times` : "while" in r ? "while…" : "until" in r ? "until…" : "for each item";
      return `Repeat ${how} (${count(r.sequence, "step")})`;
    }
    case "parallel":
      return `Run ${count(x.parallel, "step")} in parallel`;
    case "sequence":
      return `Run ${count(x.sequence, "step")} in order`;
    case "wait_template":
      return "Wait for template";
    case "wait_for_trigger":
      return `Wait for ${count(x.wait_for_trigger, "trigger")}${x.timeout ? ` (timeout ${x.timeout})` : ""}`;
    case "variables":
      return `Set ${Object.keys((x.variables as object) ?? {}).join(", ") || "variables"}`;
    case "stop":
      return `Stop${x.stop ? `: ${x.stop}` : ""}`;
    case "set_conversation_response":
      return `Answer “${x.set_conversation_response}”`;
    default:
      return Object.keys(a)[0] ?? "Action";
  }
}
