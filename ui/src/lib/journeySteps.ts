// Setup journey ("Next step", docs/journey.md): step ids and the pure rules the UI adds on top of the hub's answer.
// No imports, so it is unit-tested under Node (journeySteps.test.ts).

/** Steps in the hub's suggestion order (`crates/alfred/src/journey.rs` `STEPS`). */
export const STEP_IDS = ["house", "home_location", "zones", "ai", "secure_connection", "phone"] as const;
export type StepId = (typeof STEP_IDS)[number];

export function isStepId(v: unknown): v is StepId {
  return typeof v === "string" && (STEP_IDS as readonly string[]).includes(v);
}

export interface JourneyStep {
  id: StepId;
  done: boolean;
  snoozed_until: string | null;
  dismissed: boolean;
}

/** `GET /api/journey`. */
export interface Journey {
  next: { id: StepId } | null;
  steps: JourneyStep[];
}

/** Where the card shows. */
export interface CardContext {
  /** The page is already secure (`window.isSecureContext`): no point suggesting HTTPS. */
  secure: boolean;
  /** Home has no plan yet: its own welcome already asks for the house. */
  noPlan: boolean;
}

/** The step the Home card shows, or null. Unknown ids from a newer hub are skipped. */
export function cardStep(j: Journey | null, ctx: CardContext): StepId | null {
  const id = j?.next?.id;
  if (!isStepId(id)) return null;
  if (id === "secure_connection" && ctx.secure) return null;
  if (id === "house" && ctx.noPlan) return null;
  if (j!.steps.find((s) => s.id === id)?.done) return null;
  return id;
}
