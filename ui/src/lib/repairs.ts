// Shared repairs report (Settings → System and the home glance read the same signal).
import { signal } from "@rivetjs/reactivity";
import { api } from "../api/client.ts";
import type { RepairsReport } from "../api/types.ts";

export const repairs = signal<RepairsReport | null>(null);
let inflight: Promise<void> | null = null;

/** Reload from the hub (admins only; errors leave the last report). */
export function refreshRepairs(): Promise<void> {
  if (!inflight) {
    inflight = (async () => {
      try {
        repairs.set(await api.repairs());
      } catch {
        // Keep the last report.
      } finally {
        inflight = null;
      }
    })();
  }
  return inflight;
}
