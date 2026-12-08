// Electricity tariff shared by the energy cost, heating, smart charging and the savings report
// (hub `heating.get_tariff` / admin-only `heating.set_tariff`).
import { api } from "./client.ts";

export interface TariffWindow {
  /** "HH:MM" local */
  from: string;
  to: string;
  price: number;
}

export interface Tariff {
  kind: "flat" | "tou" | "sensor" | "select";
  /** Standard price per kWh (outside the cheaper hours). */
  price: number;
  windows: TariffWindow[];
  entity_id: string | null;
  select_prices: Record<string, number>;
  gas_price: number | null;
  unit: string;
}

export async function getTariff(): Promise<Tariff> {
  const r = await api.callService("heating", "get_tariff", {});
  return r.response as Tariff;
}

export async function setTariff(t: Tariff): Promise<void> {
  await api.callService("heating", "set_tariff", { tariff: t });
}

const SYMBOLS: Record<string, string> = { EUR: "€", GBP: "£", USD: "$", RON: "lei", SEK: "kr", NOK: "kr", DKK: "kr", PLN: "zł", CHF: "CHF", UAH: "₴" };

/** "EUR" → "€/kWh"; unknown codes stay as written. */
export function unitFor(currency: string, fallback: string): string {
  const c = currency.trim();
  if (!c) return fallback;
  return `${SYMBOLS[c.toUpperCase()] ?? c}/kWh`;
}
