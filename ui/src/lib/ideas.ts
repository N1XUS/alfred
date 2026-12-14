// i18n: strict
// Automation ideas Alfred learned from the household (learning.get_suggestions), shared by the home glance.
import { signal } from "@rivetjs/reactivity";
import { t } from "./i18n.ts";
import { api } from "../api/client.ts";

export interface Idea {
  id: string;
  title: string;
  why: string;
  confidence: number;
  kind: string;
  state: string;
}

export const ideas = signal<Idea[]>([]);

export async function refreshIdeas(): Promise<void> {
  try {
    const r = await api.callService("learning", "get_suggestions", { state: "new", limit: 5, include_draft: false });
    const list = (r.response as { suggestions?: Idea[] } | null)?.suggestions;
    ideas.set(Array.isArray(list) ? list : []);
  } catch {
    // Learning not running or not allowed: no ideas.
  }
}

/** Create the automation (admin-only on the hub: the UI offers it to admins only). Returns the new automation's alias. */
export async function acceptIdea(id: string): Promise<string> {
  const r = await api.callService("learning", "accept_suggestion", { id });
  ideas.update((v) => v.filter((i) => i.id !== id));
  return String((r.response as { alias?: string } | null)?.alias ?? t("home.ideas.automation"));
}

/** "Not now" snoozes for a week; otherwise dismissed for good (and similar ideas suppressed). Admin-only, like accepting. */
export async function dismissIdea(id: string, snooze: boolean): Promise<void> {
  await api.callService("learning", "dismiss_suggestion", snooze ? { id, snooze_days: 7 } : { id });
  ideas.update((v) => v.filter((i) => i.id !== id));
}
