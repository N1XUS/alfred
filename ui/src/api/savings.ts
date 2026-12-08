// Savings report (hub `savings` services): what Alfred saved per week / 30 days / year, and tips.
import { api } from "./client.ts";

export type SavingsPeriod = "week" | "month" | "year";

export interface SavedAmount {
  value: number;
  unit: string;
  money: boolean;
}

export interface SavingsTip {
  id: string;
  kind: "heating" | "ev" | "automation" | string;
  title: string;
  why: string;
  /** Estimated money per month, when one can be made. */
  monthly: number | null;
  unit: string;
  /** One tap (`service` + `data`) or a request for Alfred (`ask`). */
  action: { label: string; service?: string; data?: Record<string, unknown>; ask?: string };
}

export interface SavingsReport {
  period: SavingsPeriod;
  from: string;
  to: string;
  days_tracked: number;
  tracked_since: string | null;
  money: number;
  unit: string;
  saved: SavedAmount[];
  text: string;
  by_domain: { domain: string; label: string; money: number; saved: SavedAmount[]; count: number; text: string }[];
  days: { date: string; money: number; has_data: boolean }[];
  tips: SavingsTip[];
  tips_monthly: number;
  /** Last AI analysis (`savings.analyze`), null before the first. */
  ai: { at: string | null };
}

export async function getSavings(period: SavingsPeriod): Promise<SavingsReport> {
  const r = await api.callService("savings", "report", { period });
  return r.response as SavingsReport;
}

/** Ask the AI for tips from a summary of the home's data (admin). */
export async function analyzeSavings(): Promise<void> {
  await api.callService("savings", "analyze", {});
}

export async function dismissTip(id: string): Promise<void> {
  await api.callService("savings", "dismiss_tip", { id });
}
