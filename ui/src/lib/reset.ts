// Selective factory reset: presets, dependency warnings, request body and checks for Settings › System › Reset
// (pure: unit-tested by `npm test`). Rules mirror crates/alfred/src/core/reset.rs and docs/reset.md.
import type { ResetDependency, ResetPlan, ResetRequest } from "../api/types.ts";

/** What the owner ticked: category ids to erase (without `accounts`), accounts to erase, backup toggle. */
export interface ResetSelection {
  erase: string[];
  eraseUsers: string[];
  backupFirst: boolean;
}

export type PresetId = "everything" | "fresh" | "history";

export const PRESETS: { id: PresetId; label: string; description: string }[] = [
  { id: "fresh", label: "Start fresh, keep my account and AI keys", description: "Erases everything else; you stay signed in. Backups on the hub are kept." },
  { id: "history", label: "Clear history only", description: "Erases history, the logbook, statistics and automation traces." },
  { id: "everything", label: "Erase everything", description: "Back to first-time setup. Nothing is kept, not even backups." },
];

/** Category ids without the per-person accounts box. */
function boxIds(plan: ResetPlan): string[] {
  return plan.categories.map((c) => c.id).filter((id) => id !== "accounts");
}

function me(plan: ResetPlan): string | undefined {
  return plan.users.find((u) => u.is_you)?.id;
}

/** The boxes a preset ticks (presets only set the boxes). */
export function presetSelection(id: PresetId, plan: ResetPlan): ResetSelection {
  const all = boxIds(plan);
  const users = plan.users.map((u) => u.id);
  switch (id) {
    case "everything":
      return { erase: all, eraseUsers: users, backupFirst: false };
    case "fresh":
      return { erase: all.filter((c) => c !== "ai" && c !== "backups"), eraseUsers: users.filter((u) => u !== me(plan)), backupFirst: true };
    case "history":
      return { erase: ["history"], eraseUsers: [], backupFirst: true };
  }
}

/** Nothing ticked (the starting point). */
export function emptySelection(): ResetSelection {
  return { erase: [], eraseUsers: [], backupFirst: true };
}

const same = (a: readonly string[], b: readonly string[]) => a.length === b.length && [...a].sort().join("\n") === [...b].sort().join("\n");

/** The preset the boxes match right now, if any. */
export function matchingPreset(sel: ResetSelection, plan: ResetPlan): PresetId | null {
  for (const p of PRESETS) {
    const s = presetSelection(p.id, plan);
    if (same(s.erase, sel.erase) && same(s.eraseUsers, sel.eraseUsers)) return p.id;
  }
  return null;
}

/** Every erased category id, `accounts` included when any account is erased. */
export function erasedIds(sel: ResetSelection): string[] {
  return sel.eraseUsers.length ? ["accounts", ...sel.erase] : [...sel.erase];
}

/** Dependencies that apply: their `keep` box kept and their `erase` box erased (`*`: anything erased). */
export function warningsFor(deps: readonly ResetDependency[], erased: readonly string[]): ResetDependency[] {
  const set = new Set(erased);
  return deps.filter((d) => !set.has(d.keep) && (d.erase === "*" ? set.size > 0 : set.has(d.erase)));
}

/** Every box ticked and no account kept. */
export function isEverything(sel: ResetSelection, plan: ResetPlan): boolean {
  return boxIds(plan).every((id) => sel.erase.includes(id)) && plan.users.every((u) => sel.eraseUsers.includes(u.id));
}

/** No account survives: the hub starts in first-time setup. */
export function goesToOnboarding(sel: ResetSelection, plan: ResetPlan): boolean {
  return plan.users.length > 0 && plan.users.every((u) => sel.eraseUsers.includes(u.id));
}

/** You stay signed in after the restart (your account is kept). */
export function staysSignedIn(sel: ResetSelection, plan: ResetPlan): boolean {
  const id = me(plan);
  return !!id && !sel.eraseUsers.includes(id);
}

/** Bytes that go (sum of the erased boxes; accounts are tiny and not counted per person). */
export function erasedBytes(sel: ResetSelection, plan: ResetPlan): number {
  const set = new Set(sel.erase);
  return plan.categories.filter((c) => set.has(c.id)).reduce((n, c) => n + c.bytes, 0);
}

/** The typed confirmation matches the hub's name (case and surrounding spaces ignored, like the hub). */
export function nameMatches(typed: string, hubName: string): boolean {
  return typed.trim().toLowerCase() === hubName.trim().toLowerCase() && hubName.trim() !== "";
}

/** Why the reset can't start yet ("" when it can). */
export function blocker(sel: ResetSelection, plan: ResetPlan, typed: string): string {
  if (!plan.allowed_here) return "Resetting works only from your home network.";
  if (plan.staged) return "A reset is already waiting for the restart.";
  if (!erasedIds(sel).length) return "Tick what to erase.";
  const mine = me(plan);
  const keepsOthers = plan.users.some((u) => !sel.eraseUsers.includes(u.id));
  if (mine && sel.eraseUsers.includes(mine) && keepsOthers) return "To keep other people's accounts, keep yours too.";
  if (sel.backupFirst && sel.erase.includes("backups")) return "A backup made now would be erased with the other backups. Untick Backups or turn off the backup.";
  if (!nameMatches(typed, plan.hub_name)) return `Type ${plan.hub_name} to confirm.`;
  return "";
}

/** `POST /api/reset` body. */
export function requestBody(sel: ResetSelection, plan: ResetPlan, typed: string): ResetRequest {
  const accounts = sel.eraseUsers.length > 0;
  return {
    categories: erasedIds(sel),
    keep_users: accounts ? plan.users.filter((u) => !sel.eraseUsers.includes(u.id)).map((u) => u.id) : [],
    backup_first: sel.backupFirst && !sel.erase.includes("backups"),
    confirm_name: typed.trim(),
  };
}

/** Toggle one box; ticking Backups turns the backup off (it would be erased). */
export function toggleBox(sel: ResetSelection, id: string, on: boolean): ResetSelection {
  const erase = on ? [...new Set([...sel.erase, id])] : sel.erase.filter((x) => x !== id);
  return { ...sel, erase, backupFirst: id === "backups" && on ? false : sel.backupFirst };
}

/** Toggle one person's account. */
export function toggleUser(sel: ResetSelection, userId: string, erase: boolean): ResetSelection {
  const eraseUsers = erase ? [...new Set([...sel.eraseUsers, userId])] : sel.eraseUsers.filter((x) => x !== userId);
  return { ...sel, eraseUsers };
}

/** "Accounts" row: all / some / none of the people are erased. */
export function accountsState(sel: ResetSelection, plan: ResetPlan): "all" | "some" | "none" {
  const n = plan.users.filter((u) => sel.eraseUsers.includes(u.id)).length;
  return n === 0 ? "none" : n === plan.users.length ? "all" : "some";
}

/** Ticking the Accounts row erases everyone else's account (yours stays unless you untick it yourself). */
export function toggleAccounts(sel: ResetSelection, plan: ResetPlan, on: boolean): ResetSelection {
  const mine = me(plan);
  return { ...sel, eraseUsers: on ? plan.users.filter((u) => u.id !== mine || plan.users.length === 1).map((u) => u.id) : [] };
}
