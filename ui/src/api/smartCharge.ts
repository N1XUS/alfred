// Smart EV charging (hub `smart_charge` services): charge in the cheapest hours before a ready-by time.
import { api } from "./client.ts";

export interface SmartCharger {
  switch: string;
  status: string;
  name: string;
  enabled: boolean;
  /** "HH:MM" local */
  ready_by: string;
  hours: number;
  power_kw: number;
  price_entity: string | null;
}

export interface SmartChargerView {
  charger: SmartCharger;
  status: string | null;
  /** A plug-in session Alfred is handling: held until `start`, or charging in its window. */
  session: { held: boolean; start: string; end: string; now_avg: number; window_avg: number } | null;
  /** The cheapest window if the car were plugged in now; null without prices. */
  cheapest_now: { start: string; end: string; average: number; now: number | null; unit: string } | null;
}

export async function getSmartCharging(): Promise<SmartChargerView[]> {
  const r = await api.callService("smart_charge", "get", {});
  return (r.response as { chargers: SmartChargerView[] }).chargers;
}

export async function setSmartCharging(data: Partial<SmartCharger> & { switch: string }): Promise<void> {
  await api.callService("smart_charge", "set", data);
}

export async function removeSmartCharging(sw: string): Promise<void> {
  await api.callService("smart_charge", "remove", { switch: sw });
}
