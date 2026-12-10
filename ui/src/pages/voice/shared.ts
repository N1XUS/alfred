// i18n: strict
// Settings → Voice: labels and formatters shared by the voice panels.
import { type ConversationEngine, type Providers } from "../../api/voice.ts";
import { formatNumber } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";

const ENGINE_KEY: Record<ConversationEngine, string> = {
  assistant: "voice.engine.assistant",
  intents: "voice.engine.intents",
};

/** The conversation engine in words (the raw id for an engine this UI does not know). */
export function engineLabel(engine: string): string {
  const key = ENGINE_KEY[engine as ConversationEngine];
  return key ? t(key) : engine;
}

export const pct = (v: number | null | undefined) => (v === null || v === undefined || Number.isNaN(v) ? "–" : t("voice.unit.pct", { n: formatNumber(v * 100, 1) }));
export const ms = (v: number | null | undefined) => (v === null || v === undefined ? "–" : t("voice.unit.ms", { n: formatNumber(Math.round(v), 0) }));

/** A phrase in the reader's quotation marks. */
export const quoted = (text: string) => t("voice.quoted", { text });

/** Language match: "en" matches "en-US" / "en_GB" and the other way round. */
export function langMatches(a: string, b: string): boolean {
  if (!a || !b) return true;
  const x = a.toLowerCase().replace("_", "-");
  const y = b.toLowerCase().replace("_", "-");
  return x === y || x.startsWith(y + "-") || y.startsWith(x + "-") || x.split("-")[0] === y.split("-")[0];
}

export function providerName(providers: Providers | null, id: string | null): string {
  if (!id) return t("voice.provider.none");
  const all = providers ? [...providers.stt, ...providers.tts, ...providers.wake] : [];
  return all.find((p) => p.entity_id === id)?.name ?? id;
}
