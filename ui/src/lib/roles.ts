// i18n: strict
// A user's role, with the fallback for hubs from before roles (only `is_admin`). Pure: unit-tested by `npm test`;
// `api/store.ts` re-exports it for the UI.
import type { Role, User } from "../api/types.ts";

/** The user's role; older hubs send only `is_admin` (admin, else member). No user: member. */
export function roleOf(u: Pick<User, "role" | "is_admin"> | null | undefined): Role {
  return u?.role ?? (u?.is_admin ? "admin" : "member");
}
