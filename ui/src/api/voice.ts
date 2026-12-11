// Voice assistant REST API (Settings → Voice, Assistant mic): pipelines, Wyoming providers, setup wizard,
// TTS, benchmark and the closed-vocabulary grammar. Paths are relative (`api/voice/...`) like the rest of the client.
import { request } from "./client.ts";
import type { HubI18n } from "../lib/i18n.ts";
import type { Dict, HubText } from "./types.ts";

export type ConversationEngine = "assistant" | "intents";
export type PresetId = "local" | "remote" | "both";

export interface Pipeline {
  id: string;
  name: string;
  language: string;
  /** Ordered fallback chain of STT provider entity ids; empty = auto. */
  stt_engines: string[];
  /** 0..1, 0 = off. */
  stt_min_confidence: number;
  conversation_engine: ConversationEngine;
  tts_engine: string | null;
  tts_voice: string | null;
  tts_speaker: string | null;
  wake_word_engine: string | null;
  wake_word_id: string | null;
}
export type PipelineInput = Omit<Pipeline, "id">;

interface ProviderModel {
  name: string;
  languages: string[];
  phrase?: string | null;
}
interface ProviderVoice {
  name: string;
  languages: string[];
  speakers: string[];
}
export interface Provider {
  entity_id: string;
  kind: "stt" | "tts" | "wake_word";
  name: string;
  program: string;
  host: string;
  port: number;
  entry_id: string;
  available: boolean;
  closed_vocabulary: boolean;
  languages: string[];
  models: ProviderModel[];
  voices: ProviderVoice[];
}
export interface Providers {
  stt: Provider[];
  tts: Provider[];
  wake: Provider[];
}

interface TtsResult {
  url: string;
  /** Relative (`api/tts_proxy/<token>.wav`): works under a path prefix. */
  path: string;
  token: string;
  media_id: string;
  mime_type: string;
}

export interface VoicePreset {
  id: PresetId;
  title: string;
  summary: string;
  requirements: string[];
  docs: string;
  recommended: boolean;
  reasons: string[];
  ready: boolean;
  missing: string[];
  /** Message keys of title / summary; `*_items`: the lists with keys (render with `hubText`). */
  i18n?: HubI18n;
  requirement_items?: HubText[];
  reason_items?: HubText[];
  missing_items?: HubText[];
}
export interface VoiceDiscovered {
  id: string;
  name: string;
  host: string;
  port: number | null;
  properties: Record<string, string>;
}
export interface Recommendation {
  hardware: { arch: string; os: string; cpu_model: string; cores: number; ram_mb: number };
  discovered: VoiceDiscovered[];
  configured: { stt: string[]; tts: string[]; wake: string[]; closed_vocabulary_stt: string[] };
  recommended: PresetId;
  presets: VoicePreset[];
}

interface BenchClipResult {
  name: string;
  label: string;
  transcript: string;
  latency_ms: number;
  wer: number;
  intent_match: boolean;
  confidence: number | null;
}
export interface BenchProvider {
  engine: string;
  latency_ms_p50: number;
  latency_ms_p95: number;
  wer: number;
  intent_match_rate: number;
  /** Non-command clips heard as a command; null when the corpus has none. */
  false_command_rate?: number | null;
  no_match_rate: number;
  cpu_ms_hub: number;
  cpu_ms_service: number | null;
  results: BenchClipResult[];
}
export interface BenchReport {
  pipeline: string;
  clips: number;
  generated: boolean;
  providers: BenchProvider[];
  chain?: { latency_ms_p50: number; latency_ms_p95: number; wer: number; intent_match_rate: number; false_command_rate?: number | null };
  note: string;
}
interface BenchClip {
  name: string;
  text: string;
  wav_b64: string;
}

export interface GrammarInfo {
  language: string;
  path: string;
  sentences: number;
  updated_at: string | null;
  preview: string;
}

const enc = encodeURIComponent;

export const voiceApi = {
  providers: () => request<Providers>("voice/providers"),
  pipelines: () => request<{ pipelines: Pipeline[]; preferred: string | null }>("voice/pipelines"),
  createPipeline: (p: PipelineInput) => request<Pipeline>("voice/pipelines", { method: "POST", body: p }),
  savePipeline: (p: Pipeline) => request<Pipeline>(`voice/pipelines/${enc(p.id)}`, { method: "PUT", body: p }),
  deletePipeline: (id: string) => request<Dict>(`voice/pipelines/${enc(id)}`, { method: "DELETE" }),
  setPreferred: (id: string) => request<Dict>(`voice/pipelines/${enc(id)}/preferred`, { method: "POST" }),
  tts: (body: { text: string; pipeline?: string; engine?: string; voice?: string; language?: string }) =>
    request<TtsResult>("voice/tts", { method: "POST", body }),
  recommendation: () => request<Recommendation>("voice/recommendation"),
  setup: (body: { preset: PresetId; name?: string; language?: string }) => request<Pipeline>("voice/setup", { method: "POST", body }),
  bench: (body: { pipeline: string; generate?: number; clips?: BenchClip[] }) => request<BenchReport>("voice/bench", { method: "POST", body }),
  corpus: (body: { pipeline?: string; count: number }) => request<{ clips: BenchClip[] }>("voice/corpus", { method: "POST", body }),
  grammar: () => request<GrammarInfo>("voice/grammar"),
  regenerateGrammar: () => request<GrammarInfo>("voice/grammar/regenerate", { method: "POST" }),
};
