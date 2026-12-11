// First-run setup interview (crates/alfred/src/onboarding.rs): /api/onboarding/interview. Each answer is applied
// by the hub at once (the house plan is rebuilt, so Home's 3D house builds itself through `house_updated`).
import { signal } from "@rivetjs/reactivity";
import { request } from "./client.ts";
import type { HubI18n } from "../lib/i18n.ts";

type InterviewKind = "choice" | "multi" | "devices" | "ideas" | "done";

interface InterviewChoice {
  id: string;
  label: string;
  selected: boolean;
  /** `label` as a hub message key (render with `hubText`) */
  i18n?: HubI18n | null;
}
interface InterviewItem {
  id: string;
  label: string;
  /** devices: the room it goes to */
  room?: string;
  /** ideas: plain-language reason */
  why?: string;
  selected: boolean;
}
interface InterviewSummary {
  floors: number;
  rooms: number;
  heating: string;
  /** boiler | heat_pump | electric | district (null: none / not sure) */
  heating_kind?: string | null;
  devices: number;
  automations: number;
  minutes_to_first_automation: number | null;
}
export interface InterviewView {
  active: boolean;
  status: "active" | "done" | "skipped" | "none";
  step?: string;
  index?: number;
  total?: number;
  can_back?: boolean;
  /** the house plan was built by this interview */
  house_from_interview?: boolean;
  elapsed_s?: number;
  kind?: InterviewKind;
  question?: string;
  hint?: string;
  choices?: InterviewChoice[];
  allow_text?: boolean;
  placeholder?: string;
  /** `question`, `hint`, `placeholder` as hub message keys (render with `hubText`) */
  i18n?: HubI18n | null;
  items?: InterviewItem[];
  unmatched?: number;
  /** devices step: devices with no proposed room (pick one by hand) */
  unplaced?: { id: string; label: string }[];
  /** devices step: room names to pick from */
  rooms?: string[];
  summary?: InterviewSummary;
  /** a free-form description can answer this step (describeHome) */
  can_describe?: boolean;
  /** describeHome reply: what was taken from the text */
  understood?: InterviewUnderstood;
}
interface InterviewUnderstood {
  /** read by the configured AI provider, or on the hub itself */
  by: "ai" | "local";
  floors?: number;
  rooms?: number;
  heating?: string;
  emitters?: string;
}
export interface InterviewAnswer {
  choice?: string;
  choices?: string[];
  text?: string;
  /** devices step: rooms picked by hand */
  assign?: { id: string; room: string }[];
}

const P = "onboarding/interview";

/** Current interview (null until loaded; `active:false` when there is none). */
export const interview = signal<InterviewView | null>(null);
/** The user closed the finished interview's summary (until the next load). */
export const interviewClosed = signal(false);
/** Floor level the interview is asking about: Home's house switches to it. */
export const interviewFloor = signal<number | null>(null);

const roomsFloor = (step: string | undefined) => {
  const m = step?.match(/^rooms:(\d+)$/);
  return m ? Number(m[1]) : null;
};

function track(v: InterviewView): InterviewView {
  // Asking about a floor shows it (when it already has rooms); a floor just answered stays in view.
  const asked = roomsFloor(v.step) ?? roomsFloor(interview()?.step ?? undefined);
  interview.set(v);
  if (asked != null) interviewFloor.set(asked);
  return v;
}

/** What the last description filled in (shown once, above the next question). */
export const interviewUnderstood = signal<InterviewUnderstood | null>(null);

export async function loadInterview(): Promise<InterviewView> {
  return track(await request<InterviewView>(P));
}
export async function answerInterview(a: InterviewAnswer): Promise<InterviewView> {
  interviewUnderstood.set(null);
  return track(await request<InterviewView>(P, { method: "POST", body: a }));
}
export async function interviewBack(): Promise<InterviewView> {
  interviewUnderstood.set(null);
  return track(await request<InterviewView>(`${P}/back`, { method: "POST" }));
}
export async function skipInterview(all: boolean): Promise<InterviewView> {
  return track(await request<InterviewView>(`${P}/skip`, { method: "POST", body: { all } }));
}
export async function restartInterview(): Promise<InterviewView> {
  interviewClosed.set(false);
  return track(await request<InterviewView>(`${P}/restart`, { method: "POST" }));
}
/** Answer in the user's own words: fills every question the text covers and moves to the first open one. */
export async function describeHome(text: string): Promise<InterviewView> {
  const v = await request<InterviewView>(`${P}/describe`, { method: "POST", body: { text } });
  interviewUnderstood.set(v.understood ?? null);
  return track(v);
}
