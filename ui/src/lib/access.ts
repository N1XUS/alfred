// Access log sentences and temporary-access helpers (pure: unit-tested by `npm test`). Times are formatted by the
// caller (lib/format.ts, house time zone); this module only words the entries.
import type { AccessEntry, TempGrant } from "../api/types.ts";

/** Filter labels for the access-log kinds (GET /api/audit `kinds`). */
export const KIND_LABEL: Record<string, string> = {
  sign_in: "Sign-ins",
  sign_out: "Sign-outs",
  token_create: "Tokens created",
  token_revoke: "Tokens revoked",
  password_change: "Password changes",
  mfa_change: "Two-factor changes",
  guest_link_create: "Guest links created",
  guest_link_redeem: "Guest links opened",
  guest_link_revoke: "Guest links ended",
  user_create: "People added",
  user_update: "People changed",
  user_delete: "People removed",
  guest_cleanup: "Expired guests removed",
  ownership_transfer: "Ownership",
  grant_add: "Temporary access given",
  grant_remove: "Temporary access ended",
  grant_expired: "Temporary access ran out",
  service_call: "Locks, alarm, doors",
  approval: "Assistant approvals",
  camera_view: "Cameras",
  step_up: "Password checks from away",
  access_denied: "Refused requests",
  security_settings: "Security settings",
  factory_reset: "Hub resets",
};

/** Past-tense verbs for sensitive services ("unlocked"); others read "ran lock.foo on". */
const VERBS: Record<string, string> = {
  "lock.unlock": "unlocked",
  "lock.lock": "locked",
  "lock.open": "opened",
  "alarm_control_panel.alarm_disarm": "disarmed",
  "alarm_control_panel.alarm_arm_away": "armed (away)",
  "alarm_control_panel.alarm_arm_home": "armed (home)",
  "alarm_control_panel.alarm_arm_night": "armed (night)",
  "alarm_control_panel.alarm_arm_vacation": "armed (vacation)",
  "alarm_control_panel.alarm_trigger": "triggered",
  "cover.open_cover": "opened",
  "cover.close_cover": "closed",
  "cover.stop_cover": "stopped",
  "cover.toggle": "toggled",
  "cover.set_cover_position": "moved",
  "valve.open_valve": "opened",
  "valve.close_valve": "closed",
  "siren.turn_on": "sounded",
  "siren.turn_off": "silenced",
};

/** Present-tense form for refusals and challenges ("unlock"). */
const PRESENT: Record<string, string> = {
  unlocked: "unlock",
  locked: "lock",
  opened: "open",
  closed: "close",
  disarmed: "disarm",
  triggered: "trigger",
  stopped: "stop",
  toggled: "toggle",
  moved: "move",
  sounded: "sound",
  silenced: "silence",
};

const SURFACE: Record<string, string> = { assistant: "the assistant", mcp: "an AI app", ws: "the app", rest: "the app", ui: "the app" };

function verbOf(action: string | undefined, present = false): string | null {
  const v = action ? VERBS[action] : undefined;
  if (!v) return null;
  if (!present) return v;
  return PRESENT[v.split(" ")[0]!] ?? v;
}

/**
 * One readable sentence for an access-log entry. `name` maps entity ids to friendly names (defaults to the id).
 * Never includes secrets: the hub does not log them, and this only words fields it sent.
 */
/** Hub-written detail text ("unlock/open lock.front_door until 2026-12-10T19:02:00Z"): entity ids → names, RFC 3339 times → `when`. */
export function tidyDetail(text: string, name: (id: string) => string, when: (iso: string) => string): string {
  return text
    .replace(/\b\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:\d{2})/g, (iso) => when(iso))
    .replace(/\b[a-z_]+\.[a-z0-9_]+\b/g, (id) => name(id))
    .replace(/\bunlock\/open\b/g, "unlock / open");
}

export function accessSentence(e: AccessEntry, name: (id: string) => string = (id) => id, when: (iso: string) => string = (iso) => iso): string {
  const who = e.user || (e.source === "system" ? "Alfred" : "Someone");
  const target = e.target ? (e.target.includes(".") && !e.target.includes(" ") ? name(e.target) : e.target) : "";
  const quoted = target ? `“${target}”` : "";
  const away = e.source === "relay" ? " from away" : "";
  const why = e.reason ? `: ${e.reason}` : "";
  const ok = e.outcome === "ok";
  const denied = e.outcome === "denied";
  switch (e.kind) {
    case "sign_in":
      if (ok) return `${who} signed in${away}${e.action && e.action !== "password" ? ` (${e.action})` : ""}`;
      return `Failed sign-in${e.user ? ` for ${e.user}` : " for an unknown account"}${away}${why}`;
    case "sign_out":
      return `${who} signed out`;
    case "token_create":
      if (denied) return `${who} was refused an access token${why}`;
      return `${who} created access ${quoted}${e.action ? ` (${e.action})` : ""}`.trim();
    case "token_revoke":
      return `${who} revoked ${quoted || "an access token"}${e.action ? ` (${e.action})` : ""}`;
    case "password_change":
      return e.target && e.target !== e.user ? `${who} set a new password for ${target}` : `${who} changed their password`;
    case "mfa_change":
      return `${who}: ${e.action ?? "two-factor sign-in changed"}${target && target !== e.user ? ` for ${target}` : ""}`;
    case "guest_link_create":
      return `${who} created guest link ${quoted}${e.action ? ` (${e.action})` : ""}`;
    case "guest_link_redeem":
      if (ok) return `Guest link ${quoted} was opened${away}`;
      return `Guest link ${quoted || "(unknown)"} refused${away}${why}`;
    case "guest_link_revoke":
      return `${who} ended guest link ${quoted}`;
    case "user_create":
      if (denied) return `${who} was refused adding ${target || "a person"}${why}`;
      return `${who} added ${target}${e.action ? ` (${e.action})` : ""}`;
    case "user_update":
      if (denied) return `${who} was refused changing ${target}${why}`;
      return `${who} changed ${target}${e.action ? `: ${e.action}` : ""}`;
    case "user_delete":
      if (denied) return `${who} was refused removing ${target}${why}`;
      return `${who} removed ${target}`;
    case "guest_cleanup":
      return `Removed expired guest ${target}${e.action ? ` (${e.action})` : ""}`;
    case "ownership_transfer":
      return `${who} made ${target} the owner`;
    case "grant_add":
      return `${who} gave ${target} temporary access: ${tidyDetail(e.action ?? "", name, when)}`.trim();
    case "grant_remove":
      return `${who} ended ${target}'s temporary access: ${tidyDetail(e.action ?? "", name, when)}`.trim();
    case "grant_expired":
      return `${target}'s temporary access ran out: ${tidyDetail(e.action ?? "", name, when)}`.trim();
    case "service_call": {
      const via = e.surface && e.surface !== "rest" && e.surface !== "ws" ? ` via ${SURFACE[e.surface] ?? e.surface}` : "";
      if (denied) {
        const v = verbOf(e.action, true);
        return `${who} was refused: ${v ? `${v} ${target}` : `${e.action} on ${target}`}${away}${via}`;
      }
      const v = verbOf(e.action);
      const what = v ? `${v} ${target}` : `ran ${e.action} on ${target}`;
      return e.outcome === "failed" ? `${who} tried to ${verbOf(e.action, true) ? `${verbOf(e.action, true)} ${target}` : `run ${e.action} on ${target}`}${away}${via}, it failed${why}` : `${who} ${what}${away}${via}`;
    }
    case "approval":
      return ok ? `${who} approved ${quoted}${away}` : e.outcome === "failed" ? `${who} approved ${quoted}${away}, it failed` : `${who} declined ${quoted}${away}`;
    case "camera_view":
      if (denied) return `${who} was refused camera ${target}${away}`;
      return `${who} watched ${target}${e.action ? ` (${e.action})` : ""}${away}`;
    case "step_up":
      if (ok) return `${who} confirmed it's them${away}${e.action ? ` with ${e.action === "password" ? "their password" : "an authenticator code"}` : ""}`;
      if (denied) {
        const v = verbOf(e.action, true);
        return `${who} was asked for a password to ${v ? `${v} ${target}` : (target || e.action || "continue")}${away}`;
      }
      return `Wrong password or code from ${who}${away}`;
    case "access_denied":
      return `${who} was refused ${e.action ?? "a request"}${away}${why}`;
    case "security_settings":
      return `${who} changed security settings${e.action ? `: ${e.action}` : ""}`;
    case "factory_reset":
      if (denied) return `${who} was refused a reset${away}${why}`;
      return `${who} reset the hub${e.action ? ` (${e.action.replace(/_/g, " ")})` : ""}`;
    default:
      return `${who}: ${e.kind.replace(/_/g, " ")}${target ? ` ${target}` : ""} (${e.outcome})`;
  }
}

/** Badge colour for an outcome. */
export function outcomeColor(o: AccessEntry["outcome"]): "success" | "warning" | "danger" {
  return o === "ok" ? "success" : o === "denied" ? "warning" : "danger";
}

/** "45 min left", "2 h 5 min left", "3 days left", "ended". */
export function remainingText(expiresAt: string, now: number): string {
  const t = Date.parse(expiresAt);
  if (Number.isNaN(t)) return "";
  const mins = Math.ceil((t - now) / 60_000);
  if (mins <= 0) return "ended";
  if (mins < 60) return `${mins} min left`;
  if (mins < 24 * 60) {
    const h = Math.floor(mins / 60);
    const m = mins % 60;
    return m ? `${h} h ${m} min left` : `${h} h left`;
  }
  const d = Math.floor(mins / (24 * 60));
  const h = Math.floor((mins % (24 * 60)) / 60);
  return `${d} ${d === 1 ? "day" : "days"}${h ? ` ${h} h` : ""} left`;
}

/** Grants still running at `now`, soonest end first. */
export function activeGrants(list: readonly TempGrant[] | undefined, now: number): TempGrant[] {
  return (list ?? []).filter((g) => Date.parse(g.expires_at) > now).sort((a, b) => Date.parse(a.expires_at) - Date.parse(b.expires_at));
}

/** What a grant opens, in words. `area` / `name` resolve ids. */
export function grantText(g: TempGrant, area: (id: string) => string = (id) => id, name: (id: string) => string = (id) => id): string {
  if (g.kind === "area") return `Room ${area(g.value)}`;
  if (g.kind === "entity") return g.value.endsWith(".*") ? `Every ${g.value.slice(0, -2).replace(/_/g, " ")}` : name(g.value);
  return g.value.includes(".") ? `Unlock / open ${name(g.value)}` : `Use ${g.value.replace(/_/g, " ")} devices`;
}

/** Length choices for temporary access (the hub caps grants at 30 days; restricted / guest unlock at 24 h). */
export const GRANT_PRESETS: readonly { value: string; label: string; hours: number }[] = [
  { value: "1", label: "1 hour", hours: 1 },
  { value: "2", label: "2 hours", hours: 2 },
  { value: "4", label: "4 hours", hours: 4 },
  { value: "8", label: "8 hours", hours: 8 },
  { value: "24", label: "1 day", hours: 24 },
  { value: "72", label: "3 days", hours: 72 },
  { value: "168", label: "1 week", hours: 168 },
];

/** Presets allowed for a grant: unlock / open for restricted users and guests at most a day. */
export function presetsFor(kind: TempGrant["kind"], scopedRole: boolean): typeof GRANT_PRESETS {
  return kind === "sensitive" && scopedRole ? GRANT_PRESETS.filter((p) => p.hours <= 24) : GRANT_PRESETS;
}
