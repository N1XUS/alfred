// i18n: strict
// Setup journey ("Next step", docs/journey.md): the hub's answer for the signed-in user, snooze / dismiss / restore,
// and the one setup sheet (components/SetupSheet.tsx, mounted by the Shell on first use) that the Home card and the
// chat's `setup` card open.
import { signal } from "@rivetjs/reactivity";
import { request } from "../api/client.ts";
import { navigate } from "../router.ts";
import type { Journey, StepId } from "./journeySteps.ts";

export type { Journey, StepId } from "./journeySteps.ts";

export const journey = signal<Journey | null>(null);

/** Whether this page is already secure (sent so the hub counts `secure_connection` as done for it). */
export function pageSecure(): boolean {
  return typeof window !== "undefined" && window.isSecureContext;
}

export async function refreshJourney(): Promise<void> {
  try {
    journey.set(await request<Journey>("journey", { query: { secure: pageSecure() ? "1" : undefined } }));
  } catch {
    // Older hub or no access: no card.
  }
}

/** Resolves true once the hub took it (throws on failure), so `attempt(…)` can tell success from an error. */
async function act(id: StepId, what: "snooze" | "dismiss" | "restore"): Promise<true> {
  await request<Journey>(`journey/${id}/${what}`, { method: "POST" });
  await refreshJourney();
  return true;
}

/** "Not now": hidden for 3 days. */
export const snoozeStep = (id: StepId) => act(id, "snooze");
/** "Don't suggest this". */
export const dismissStep = (id: StepId) => act(id, "dismiss");
/** Undo "Don't suggest this". */
export const restoreStep = (id: StepId) => act(id, "restore");

/** The step whose sheet is open (null: closed). */
export const setupStep = signal<StepId | null>(null);
export const setupOpen = signal(false);
export const setupMounted = signal(false);

/** Start a step: its sheet, or (secure connection) Settings › System › HTTPS, which only works as a whole page. */
export function openSetup(id: StepId): void {
  if (id === "secure_connection") {
    navigate("/settings/system/https");
    return;
  }
  setupMounted.set(true);
  setupStep.set(id);
  setupOpen.set(true);
}

/** A step finished in the sheet: close it and ask the hub what comes next. */
export function setupDone(): void {
  setupOpen.set(false);
  void refreshJourney();
}
