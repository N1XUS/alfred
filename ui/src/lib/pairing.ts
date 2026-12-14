// Phone pairing helpers (Settings › Phones › Add phone): noticing that the open pairing code was used.
import type { Phone } from "../api/mobile.ts";

/**
 * The phone in `now` that was not in `before` and belongs to `userId`: the one that registered with the open
 * pairing code (codes are bound to their user). Null while there is none.
 */
export function newPhone(before: readonly Pick<Phone, "id">[], now: readonly Phone[], userId: string): Phone | null {
  const seen = new Set(before.map((p) => p.id));
  return now.find((p) => !seen.has(p.id) && p.user_id === userId) ?? null;
}
