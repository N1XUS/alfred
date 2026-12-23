// Pure logic of the "match heated rooms to the plan" dialog (HeatingMatch.tsx).
import type { PlanCheck } from "../../api/heating.ts";

/** The hub's guesses as the starting choice: zone id → room id ("" = none). */
export function suggestedMatches(c: PlanCheck): Record<string, string> {
  return Object.fromEntries(c.off_plan.map((z) => [z.zone, z.suggested_room ?? ""]));
}

/** Rooms `zone` can take: no zone heats them yet and no other row took them (or a room of the same area). */
export function roomOptions(c: PlanCheck, picked: Record<string, string>, zone: string): PlanCheck["rooms"] {
  const area = (room: string) => c.rooms.find((r) => r.id === room)?.area_id;
  const taken = new Set(
    Object.entries(picked)
      .filter(([z, room]) => z !== zone && room)
      .map(([, room]) => area(room)),
  );
  return c.rooms.filter((r) => r.area_id && !r.zone && !taken.has(r.area_id));
}
