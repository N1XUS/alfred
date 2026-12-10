// Glanceable home metrics, derived from websocket entity state (deltas) and the shared heating status. No timers here.
import { computed } from "@rivetjs/reactivity";
import { heating } from "../../api/heating.ts";
import { domainOf, entityName } from "../../api/store.ts";
import { entity, entityIds } from "../../api/ws.ts";
import { brief } from "../../lib/brief.ts";
import { ideas } from "../../lib/ideas.ts";
import { repairs } from "../../lib/repairs.ts";
import { unreadMessages } from "../../lib/inbox.ts";
import { money } from "../../lib/format.ts";

const OPENING = new Set(["door", "window", "garage_door", "opening"]);
const ALERT = new Set(["problem", "smoke", "gas", "moisture", "safety", "carbon_monoxide", "tamper"]);

// Id lists only change when entities are added / removed; the counts below read just the relevant entity signals.
const lightIds = computed(() => entityIds().filter((id) => domainOf(id) === "light"));
const binaryIds = computed(() => entityIds().filter((id) => domainOf(id) === "binary_sensor"));

export const lightsOn = computed(() => lightIds().filter((id) => entity(id)()?.state === "on"));

export const openings = computed(() =>
  binaryIds().filter((id) => {
    const st = entity(id)();
    return st?.state === "on" && OPENING.has(String(st.attributes.device_class ?? ""));
  }),
);

/** Safety / problem sensors that are on (entity ids). */
export const alerts = computed(() =>
  binaryIds().filter((id) => {
    const st = entity(id)();
    return st?.state === "on" && ALERT.has(String(st.attributes.device_class ?? ""));
  }),
);
/** Everything the alerts glance counts: alert sensors + unread inbox messages (the hub's notification store). */
export const alertCount = computed(() => alerts().length + unreadMessages().length);

export const today = computed(() => {
  const h = heating();
  return h?.configured ? h.today : null;
});


/** Heating zones running right now (from the shared heating status). */
const heatingZones = computed(() => (heating()?.zones ?? []).filter((z) => z.hvac_action === "heating"));

type SummaryPart = { key: string; text: string; tone?: "danger" | "warn" | "heat" };

/**
 * The home in one calm line, most important first (narrow screens truncate the tail): alerts, open doors / windows,
 * heating, occupancy, lights, what Alfred did on its own since you last looked, today's heating cost. Every part comes from live data; nothing is shown when unknown.
 */
export function summaryParts(occupiedRooms: number | null): SummaryPart[] {
  const out: SummaryPart[] = [];
  // Hub problems only make the calm line when something is broken (errors), not for nudges.
  const broken = (repairs()?.issues ?? []).filter((i) => i.severity === "error");
  if (broken.length === 1) out.push({ key: "hub", text: broken[0]!.title, tone: "danger" });
  else if (broken.length > 1) out.push({ key: "hub", text: `${broken.length} hub problems`, tone: "danger" });
  const al = alerts();
  const msgs = unreadMessages();
  if (al.length === 1 && !msgs.length) out.push({ key: "alerts", text: `${entityName(al[0]!)} needs attention`, tone: "danger" });
  else if (al.length > 0) out.push({ key: "alerts", text: `${al.length + msgs.length} alerts`, tone: "danger" });
  else if (msgs.length === 1) out.push({ key: "alerts", text: msgs[0]!.title, tone: "warn" });
  else if (msgs.length > 1) out.push({ key: "alerts", text: `${msgs.length} messages`, tone: "warn" });
  const op = openings();
  if (op.length === 1) out.push({ key: "openings", text: `${entityName(op[0]!)} open`, tone: "warn" });
  else if (op.length > 1) out.push({ key: "openings", text: `${op.length} doors & windows open`, tone: "warn" });
  const b = brief();
  if (b?.attention.length) out.push({ key: "brief-ask", text: "Alfred has a question", tone: "warn" });
  const h = heating();
  if (h?.configured) {
    const zs = heatingZones();
    const targets = [...new Set(zs.map((z) => z.target))];
    if (h.effective_mode === "away" || h.effective_mode === "vacation") out.push({ key: "heating", text: h.effective_mode === "away" ? "Away mode" : "Vacation mode" });
    else if (h.effective_mode === "off") out.push({ key: "heating", text: "Heating off" });
    else if (zs.length === 1) out.push({ key: "heating", text: `Heating ${zs[0]!.name} to ${Number(zs[0]!.target.toFixed(1))}°`, tone: "heat" });
    else if (zs.length > 1 && targets.length === 1) out.push({ key: "heating", text: `Heating ${zs.length} rooms to ${Number(targets[0]!.toFixed(1))}°`, tone: "heat" });
    else if (zs.length > 1) out.push({ key: "heating", text: `Heating ${zs.length} rooms`, tone: "heat" });
    else out.push({ key: "heating", text: "All rooms comfortable" });
  }
  if (occupiedRooms !== null && occupiedRooms > 0) out.push({ key: "occupancy", text: `${occupiedRooms} room${occupiedRooms === 1 ? "" : "s"} occupied` });
  const lo = lightsOn().length;
  if (lo > 0) out.push({ key: "lights", text: `${lo} light${lo === 1 ? "" : "s"} on` });
  if (b?.new) out.push({ key: "brief", text: b.new === 1 ? "Alfred did 1 thing" : `Alfred did ${b.new} things` });
  const n = ideas().length;
  if (n > 0) out.push({ key: "ideas", text: n === 1 ? "1 idea" : `${n} ideas` });
  if (h?.configured && h.today.kwh > 0) out.push({ key: "cost", text: `${money(h.today.cost, h.price.unit)} today` });
  return out;
}
