// Settings → Voice: labels and formatters shared by the voice panels.
import { type ConversationEngine, type Providers } from "../../api/voice.ts";

export const ENGINE_LABEL: Record<ConversationEngine, string> = {
  assistant: "AI assistant (offline fallback)",
  intents: "Offline intents only",
};

export const pct = (v: number | null | undefined) => (v === null || v === undefined || Number.isNaN(v) ? "–" : `${(v * 100).toFixed(1)} %`);
export const ms = (v: number | null | undefined) => (v === null || v === undefined ? "–" : `${Math.round(v)} ms`);

/** Language match: "en" matches "en-US" / "en_GB" and the other way round. */
export function langMatches(a: string, b: string): boolean {
  if (!a || !b) return true;
  const x = a.toLowerCase().replace("_", "-");
  const y = b.toLowerCase().replace("_", "-");
  return x === y || x.startsWith(y + "-") || y.startsWith(x + "-") || x.split("-")[0] === y.split("-")[0];
}

export function providerName(providers: Providers | null, id: string | null): string {
  if (!id) return "None";
  const all = providers ? [...providers.stt, ...providers.tts, ...providers.wake] : [];
  return all.find((p) => p.entity_id === id)?.name ?? id;
}
