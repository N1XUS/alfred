// i18n: strict
// Access log sentences and temporary-access helpers (pure: unit-tested by `npm test`). Times are formatted by the
// caller (lib/format.ts, house time zone); this module only words the entries (keys `admin.access.*`).
import type { AccessEntry, TempGrant } from "../api/types.ts";
import { t, tOr } from "./i18n.ts";

/** Filter label for an access-log kind (GET /api/audit `kinds`); unknown kinds read as their words. */
export function kindLabel(kind: string): string {
  return tOr(`admin.access.kind.${kind}`, kind.replace(/_/g, " "));
}

/** Sensitive services → verb id (`admin.access.past.<id>` "unlocked", `admin.access.present.<id>` "unlock"); others read "ran lock.foo on". */
const VERBS: Record<string, string> = {
  "lock.unlock": "unlock",
  "lock.lock": "lock",
  "lock.open": "open",
  "alarm_control_panel.alarm_disarm": "disarm",
  "alarm_control_panel.alarm_arm_away": "arm_away",
  "alarm_control_panel.alarm_arm_home": "arm_home",
  "alarm_control_panel.alarm_arm_night": "arm_night",
  "alarm_control_panel.alarm_arm_vacation": "arm_vacation",
  "alarm_control_panel.alarm_trigger": "trigger",
  "cover.open_cover": "open",
  "cover.close_cover": "close",
  "cover.stop_cover": "stop",
  "cover.toggle": "toggle",
  "cover.set_cover_position": "move",
  "valve.open_valve": "open",
  "valve.close_valve": "close",
  "siren.turn_on": "sound",
  "siren.turn_off": "silence",
};

function verbOf(action: string | undefined, present = false): string | null {
  const id = action ? VERBS[action] : undefined;
  if (!id) return null;
  return present ? t(`admin.access.present.${id}`) : t(`admin.access.past.${id}`);
}

/** " via the assistant" etc. (empty for the app's own REST / WebSocket calls). */
function viaText(surface: string | undefined): string {
  if (!surface || surface === "rest" || surface === "ws") return "";
  if (surface === "assistant") return t("admin.access.via.assistant");
  if (surface === "mcp") return t("admin.access.via.mcp");
  if (surface === "ui") return t("admin.access.via.app");
  if (surface === "homekit") return t("admin.access.via.homekit");
  return t("admin.access.via.other", { surface });
}

/** Hub-written detail text ("unlock/open lock.front_door until 2026-12-10T19:02:00Z"): entity ids → names, RFC 3339 times → `when`. */
export function tidyDetail(text: string, name: (id: string) => string, when: (iso: string) => string): string {
  return text
    .replace(/\b\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:\d{2})/g, (iso) => when(iso))
    .replace(/\b[a-z_]+\.[a-z0-9_]+\b/g, (id) => name(id))
    .replace(/\bunlock\/open\b/g, "unlock / open"); // i18n-ignore (hub text, English)
}

/**
 * One readable sentence for an access-log entry. `name` maps entity ids to friendly names (defaults to the id).
 * Never includes secrets: the hub does not log them, and this only words fields it sent.
 */
export function accessSentence(e: AccessEntry, name: (id: string) => string = (id) => id, when: (iso: string) => string = (iso) => iso): string {
  // i18n-ignore
  const who = e.user || (e.source === "system" ? "Alfred" : t("admin.access.someone"));
  const target = e.target ? (e.target.includes(".") && !e.target.includes(" ") ? name(e.target) : e.target) : "";
  const quoted = target ? t("admin.access.quoted", { text: target }) : "";
  const paren = (x: string | undefined) => (x ? t("admin.access.paren", { text: x }) : "");
  const colon = (x: string | undefined) => (x ? t("admin.access.colon", { text: x }) : "");
  const p = { who, target, name: quoted, away: e.source === "relay" ? "yes" : "no", why: colon(e.reason) };
  const ok = e.outcome === "ok";
  const denied = e.outcome === "denied";
  const detail = (x: string) => tidyDetail(x, name, when);
  switch (e.kind) {
    case "sign_in":
      if (ok) return t("admin.access.s.sign_in", { ...p, detail: e.action && e.action !== "password" ? paren(e.action) : "" });
      return e.user ? t("admin.access.s.sign_in_failed", { ...p, user: e.user }) : t("admin.access.s.sign_in_failed_unknown", p);
    case "sign_out":
      return t("admin.access.s.sign_out", p);
    case "token_create":
      if (denied) return t("admin.access.s.token_refused", p);
      return quoted ? t("admin.access.s.token_created", { ...p, detail: paren(e.action) }) : t("admin.access.s.token_created_unnamed", { ...p, detail: paren(e.action) });
    case "token_revoke":
      return quoted ? t("admin.access.s.token_revoked", { ...p, detail: paren(e.action) }) : t("admin.access.s.token_revoked_unnamed", { ...p, detail: paren(e.action) });
    case "password_change":
      return e.target && e.target !== e.user ? t("admin.access.s.password_set", p) : t("admin.access.s.password_changed", p);
    case "mfa_change": {
      const what = e.action ?? t("admin.access.s.mfa_default");
      return target && target !== e.user ? t("admin.access.s.mfa_for", { ...p, what }) : t("admin.access.s.mfa", { ...p, what });
    }
    case "guest_link_create":
      return t("admin.access.s.link_created", { ...p, detail: paren(e.action) });
    case "guest_link_redeem":
      if (ok) return t("admin.access.s.link_opened", p);
      return t("admin.access.s.link_refused", { ...p, name: quoted || t("admin.access.unknown") });
    case "guest_link_revoke":
      return t("admin.access.s.link_ended", p);
    case "invite_create":
      if (denied) return t("admin.access.s.invite_refused", { ...p, detail: paren(e.action) });
      return t("admin.access.s.invite_created", { ...p, name: quoted || t("admin.access.a_person"), detail: paren(e.action) });
    case "invite_accept":
      if (ok) return t("admin.access.s.invite_accepted", { ...p, detail: paren(e.action) });
      return t("admin.access.s.invite_refused_accept", p);
    case "invite_revoke":
      return t("admin.access.s.invite_revoked", { ...p, name: quoted || t("admin.access.a_person") });
    case "user_create":
      if (denied) return t("admin.access.s.user_add_refused", { ...p, target: target || t("admin.access.a_person") });
      return t("admin.access.s.user_added", { ...p, detail: paren(e.action) });
    case "user_update":
      if (denied) return t("admin.access.s.user_change_refused", p);
      return t("admin.access.s.user_changed", { ...p, detail: colon(e.action) });
    case "user_delete":
      if (denied) return t("admin.access.s.user_remove_refused", p);
      return t("admin.access.s.user_removed", p);
    case "guest_cleanup":
      return t("admin.access.s.guest_cleanup", { ...p, detail: paren(e.action) });
    case "ownership_transfer":
      return t("admin.access.s.ownership", p);
    case "grant_add":
      return t("admin.access.s.grant_add", { ...p, detail: detail(e.action ?? "") }).trim();
    case "grant_remove":
      return t("admin.access.s.grant_remove", { ...p, detail: detail(e.action ?? "") }).trim();
    case "grant_expired":
      return t("admin.access.s.grant_expired", { ...p, detail: detail(e.action ?? "") }).trim();
    case "service_call": {
      const q = { ...p, via: viaText(e.surface), service: e.action ?? "" };
      const now = verbOf(e.action, true);
      if (denied) return now ? t("admin.access.s.call_refused", { ...q, verb: now }) : t("admin.access.s.call_refused_other", q);
      if (e.outcome === "failed") return now ? t("admin.access.s.call_failed", { ...q, verb: now }) : t("admin.access.s.call_failed_other", q);
      const past = verbOf(e.action);
      return past ? t("admin.access.s.call", { ...q, verb: past }) : t("admin.access.s.call_other", q);
    }
    case "approval":
      if (ok) return t("admin.access.s.approved", p);
      return e.outcome === "failed" ? t("admin.access.s.approved_failed", p) : t("admin.access.s.declined", p);
    case "camera_view":
      if (denied) return t("admin.access.s.camera_refused", p);
      return t("admin.access.s.camera", { ...p, detail: paren(e.action) });
    case "step_up":
      if (ok) {
        if (!e.action) return t("admin.access.s.step_up", p);
        return e.action === "password" ? t("admin.access.s.step_up_password", p) : t("admin.access.s.step_up_code", p);
      }
      if (denied) {
        const v = verbOf(e.action, true);
        if (v) return t("admin.access.s.step_up_asked_verb", { ...p, verb: v });
        return t("admin.access.s.step_up_asked", { ...p, what: target || e.action || t("admin.access.continue") });
      }
      return t("admin.access.s.step_up_wrong", p);
    case "access_denied":
      return t("admin.access.s.refused", { ...p, what: e.action ?? t("admin.access.a_request") });
    case "security_settings":
      return t("admin.access.s.security_settings", { ...p, detail: colon(e.action) });
    case "terminal": {
      if (denied) return t("admin.access.s.terminal_refused", p);
      if (e.outcome === "failed") return t("admin.access.s.terminal_failed", p);
      const what = e.action === "enable" || e.action === "disable" || e.action === "close" ? e.action : "open";
      return t("admin.access.s.terminal", { ...p, what });
    }
    case "factory_reset":
      if (denied) return t("admin.access.s.reset_refused", p);
      return t("admin.access.s.reset", { ...p, detail: paren(e.action?.replace(/_/g, " ")) });
    default: {
      const q = { ...p, kind: e.kind.replace(/_/g, " "), outcome: e.outcome };
      return target ? t("admin.access.s.other_target", q) : t("admin.access.s.other", q);
    }
  }
}

/** Badge colour for an outcome. */
export function outcomeColor(o: AccessEntry["outcome"]): "success" | "warning" | "danger" {
  return o === "ok" ? "success" : o === "denied" ? "warning" : "danger";
}

/** "45 min left", "2 h 5 min left", "3 days left", "ended". */
export function remainingText(expiresAt: string, now: number): string {
  const at = Date.parse(expiresAt);
  if (Number.isNaN(at)) return "";
  const mins = Math.ceil((at - now) / 60_000);
  if (mins <= 0) return t("admin.access.left.ended");
  if (mins < 60) return t("admin.access.left.min", { m: mins });
  if (mins < 24 * 60) {
    const h = Math.floor(mins / 60);
    const m = mins % 60;
    return m ? t("admin.access.left.h_min", { h, m }) : t("admin.access.left.h", { h });
  }
  const d = Math.floor(mins / (24 * 60));
  const h = Math.floor((mins % (24 * 60)) / 60);
  return h ? t("admin.access.left.d_h", { d, h }) : t("admin.access.left.d", { d });
}

/** Grants still running at `now`, soonest end first. */
export function activeGrants(list: readonly TempGrant[] | undefined, now: number): TempGrant[] {
  return (list ?? []).filter((g) => Date.parse(g.expires_at) > now).sort((a, b) => Date.parse(a.expires_at) - Date.parse(b.expires_at));
}

/** What a grant opens, in words. `area` / `name` resolve ids. */
export function grantText(g: TempGrant, area: (id: string) => string = (id) => id, name: (id: string) => string = (id) => id): string {
  if (g.kind === "area") return t("admin.access.grant.room", { name: area(g.value) });
  if (g.kind === "entity") return g.value.endsWith(".*") ? t("admin.access.grant.every", { what: g.value.slice(0, -2).replace(/_/g, " ") }) : name(g.value);
  return g.value.includes(".") ? t("admin.access.grant.unlock", { name: name(g.value) }) : t("admin.access.grant.use", { what: g.value.replace(/_/g, " ") });
}

/** "4 hours", "3 days", "1 week" for a preset length. */
export function durationLabel(hours: number): string {
  if (hours % 168 === 0) return t("admin.duration.weeks", { n: hours / 168 });
  if (hours % 24 === 0) return t("admin.duration.days", { n: hours / 24 });
  return t("admin.duration.hours", { n: hours });
}

/** A length choice; `label` is read while rendering (follows the language). */
export function durationPreset(hours: number): { value: string; label: string; hours: number } {
  return {
    value: String(hours),
    hours,
    get label() {
      return durationLabel(hours);
    },
  };
}

/** Length choices for temporary access (the hub caps grants at 30 days; restricted / guest unlock at 24 h). */
export const GRANT_PRESETS: readonly { value: string; label: string; hours: number }[] = [1, 2, 4, 8, 24, 72, 168].map(durationPreset);

/** Presets allowed for a grant: unlock / open for restricted users and guests at most a day. */
export function presetsFor(kind: TempGrant["kind"], scopedRole: boolean): typeof GRANT_PRESETS {
  return kind === "sensitive" && scopedRole ? GRANT_PRESETS.filter((p) => p.hours <= 24) : GRANT_PRESETS;
}
