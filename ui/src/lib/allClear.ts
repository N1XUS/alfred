// House check (crates/alfred/src/all_clear.rs, docs/all-clear.md): what is not in order now, and one-tap fixes.
import { signal } from "@rivetjs/reactivity";
import { api } from "../api/client.ts";

export type CheckKind = "lock" | "cover" | "opening" | "plug" | "light" | "media" | "alarm" | "unavailable";
export const FIXABLE = ["lock", "cover", "plug", "light", "media"] as const;

export interface CheckFinding {
  kind: CheckKind;
  entity_id: string;
  name: string;
  area?: string;
  state: string;
  watts?: number;
  /** the service that puts it right; absent = nothing this user can do from here */
  fix?: string;
}
export interface CheckSettings {
  away: boolean;
  sleeping: boolean;
  exclude: string[];
  auto_fix: string[];
}
export interface HouseCheck {
  mode: "away" | "sleeping";
  all_clear: boolean;
  findings: CheckFinding[];
  /** admins only */
  settings?: CheckSettings;
}
interface FixResult {
  ok: boolean;
  fixed: CheckFinding[];
  failed: (CheckFinding & { reason: "not_allowed" | "error" | "no_effect"; error?: string })[];
}

/** The last look; null until one worked (people limited to some rooms have no house check). */
export const check = signal<HouseCheck | null>(null);

export async function refreshCheck(): Promise<void> {
  const r = await api.callService("house", "check");
  check.set(r.response as HouseCheck);
}

/** Fix these findings, then look again. Takes up to 20 s: the hub waits to see whether it worked. */
export async function fixFindings(list: CheckFinding[]): Promise<FixResult> {
  const r = await api.callService("house", "fix", { entities: list.map((f) => f.entity_id), mode: check()?.mode });
  await refreshCheck().catch(() => {});
  return r.response as FixResult;
}

export async function setCheck(patch: Partial<CheckSettings>): Promise<void> {
  await api.callService("house", "check_settings", patch);
  await refreshCheck();
}
