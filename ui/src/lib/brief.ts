// Daily brief (crates/alfred/src/brief.rs): what Alfred did in the last 24 h (on its own or when asked in chat / over
// MCP), why, and one-tap undo.
import { signal } from "@rivetjs/reactivity";
import { request } from "../api/client.ts";
import type { SavedAmount } from "../api/savings.ts";
import type { HubI18n } from "./i18n.ts";

/** Message keys of hub texts (render with `hubDeep`, lib/hubDeep.ts). */
type I18n = HubI18n | Record<string, unknown>;

interface BriefChange {
  entity_id: string;
  name: string;
  from: string;
  to: string;
  text: string;
}
export interface BriefItem {
  id: string;
  at: string;
  automation: string;
  name: string;
  /** what changed, in words */
  text: string;
  why: string;
  learned: boolean;
  /** who acted: an automation, Alfred's chat assistant, or an MCP client */
  by: "automation" | "assistant" | "mcp";
  /** the viewer asked for it */
  mine: boolean;
  changes: BriefChange[];
  undone: string | null;
  /** changed back by hand soon after */
  reverted: string | null;
  can_undo: boolean;
  /** after the user's last look */
  new: boolean;
  /** `text`, `why` */
  i18n?: I18n;
}
export interface BriefAttention {
  automation: string;
  name: string;
  overrides: number;
  runs: number;
  text: string;
  i18n?: I18n;
}
export interface BriefEvening {
  settings: { enabled: boolean; at: string; service: string; last_sent: string | null };
  /** notify.notify first, then each notification target */
  targets: { service: string; name: string; i18n?: I18n }[];
  /** what would go out now; null = nothing to say (nothing is sent) */
  preview: { title: string; message: string; i18n?: I18n } | null;
}
interface SmartMove {
  domain: string;
  subject: string;
  from: string;
  to: string;
  /** the why */
  text: string;
  saved: SavedAmount[];
  /** "≈0.12 €, ≈40 L" */
  saved_text: string;
  /** "Garage 01:00–04:00, ≈1.80 € saved" */
  summary: string;
  /** `summary`, `text` (when the feature gave keys) */
  i18n?: I18n;
}
interface Brief {
  headline: string;
  i18n?: I18n;
  total: number;
  /** of total, done on someone's request (chat or MCP) */
  asked: number;
  new: number;
  items: BriefItem[];
  heating: { text: string; i18n?: I18n; saved: number; cost: number; unit: string; adjustments: number; plan: string | null } | null;
  /** Smart moves: things Alfred timed for a better price (heating, EV charging, …), last 24 h. */
  moves: { moves: SmartMove[]; saved: SavedAmount[]; best: string | null };
  attention: BriefAttention[];
  evening: BriefEvening;
}

export const brief = signal<Brief | null>(null);

export async function refreshBrief(): Promise<void> {
  try {
    brief.set(await request<Brief>("brief"));
  } catch {
    // older hub or not signed in: no brief
  }
}

/** The user opened the brief: nothing in it is new any more. */
export async function markBriefSeen(): Promise<void> {
  const b = brief();
  if (!b?.new) return;
  brief.set({ ...b, new: 0, items: b.items.map((i) => ({ ...i, new: false })) });
  await request("brief/seen", { method: "POST" }).catch(() => {});
}

export async function undoBrief(id: string): Promise<void> {
  await request("brief/undo", { method: "POST", body: { id } });
  await refreshBrief();
}

export async function pauseFromBrief(automation: string): Promise<void> {
  await request("brief/pause", { method: "POST", body: { automation } });
  await refreshBrief();
}

export async function keepFromBrief(automation: string): Promise<void> {
  await request("brief/keep", { method: "POST", body: { automation } });
  await refreshBrief();
}

/** Evening summary settings (admin): only the fields given change. */
export async function setEvening(patch: { enabled?: boolean; at?: string; service?: string }): Promise<void> {
  await request("brief/evening", { method: "PUT", body: patch });
  await refreshBrief();
}

/** Send today's summary now; `sent: false` when there is nothing new. */
export async function sendEveningNow(): Promise<{ sent: boolean; message?: string }> {
  return request("brief/evening/send", { method: "POST" });
}
