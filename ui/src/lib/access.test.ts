// Unit tests for the access-log wording and temporary-access helpers (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { AccessEntry, TempGrant } from "../api/types.ts";
import { readFileSync } from "node:fs";
import { accessSentence, activeGrants, durationLabel, grantText, kindLabel, outcomeColor, presetsFor, remainingText } from "./access.ts";
import { setCatalog } from "./i18n.ts";

// The English admin catalog, so texts read as in the UI (without it t() returns the keys).
const en = JSON.parse(readFileSync(new URL("../locales/en/admin.json", import.meta.url), "utf8")) as Record<string, string>;
setCatalog("en", Object.fromEntries(Object.entries(en).map(([k, v]) => [`admin.${k}`, v])));

const E = (p: Partial<AccessEntry>): AccessEntry => ({ id: "01", at: "2026-12-10T10:00:00Z", kind: "sign_in", outcome: "ok", ...p });
const names = (id: string) => ({ "lock.front": "Front door", "cover.garage": "Garage door", "camera.hall": "Hall camera" })[id] ?? id;

describe("accessSentence", () => {
  it("words sign-ins, failures and from-away", () => {
    assert.equal(accessSentence(E({ user: "Bob", source: "local", action: "password" })), "Bob signed in");
    assert.equal(accessSentence(E({ user: "Bob", source: "relay", action: "authenticator code" })), "Bob signed in from away (authenticator code)");
    assert.equal(accessSentence(E({ outcome: "failed", reason: "wrong username or password" })), "Failed sign-in for an unknown account: wrong username or password");
    assert.equal(accessSentence(E({ outcome: "failed", user: "Bob", source: "relay" })), "Failed sign-in for Bob from away");
  });

  it("uses verbs and friendly names for sensitive actions", () => {
    const call = (p: Partial<AccessEntry>) => accessSentence(E({ kind: "service_call", user: "Ann", target: "lock.front", ...p }), names);
    assert.equal(call({ action: "lock.unlock" }), "Ann unlocked Front door");
    assert.equal(call({ action: "lock.unlock", source: "relay", surface: "assistant" }), "Ann unlocked Front door from away via the assistant");
    assert.equal(call({ action: "lock.unlock", outcome: "denied", reason: "not allowed" }), "Ann was refused: unlock Front door");
    assert.equal(call({ action: "cover.open_cover", target: "cover.garage", outcome: "failed", reason: "timeout" }), "Ann tried to open Garage door, it failed: timeout");
    assert.equal(call({ action: "lock.weird_service" }), "Ann ran lock.weird_service on Front door");
    assert.equal(call({ action: "alarm_control_panel.alarm_arm_away", target: "alarm_control_panel.home" }), "Ann armed (away) alarm_control_panel.home");
  });

  it("words step-up, approvals, cameras, grants and system entries", () => {
    assert.equal(accessSentence(E({ kind: "step_up", outcome: "denied", user: "Ann", source: "relay", action: "lock.unlock", target: "lock.front" }), names), "Ann was asked for a password to unlock Front door from away");
    assert.equal(accessSentence(E({ kind: "step_up", user: "Ann", source: "relay", action: "password" })), "Ann confirmed it's them from away with their password");
    assert.equal(accessSentence(E({ kind: "step_up", outcome: "failed", user: "Ann" })), "Wrong password or code from Ann");
    assert.equal(accessSentence(E({ kind: "factory_reset", user: "Ann", action: "erased history, access_log" })), "Ann reset the hub (erased history, access log)");
    assert.equal(accessSentence(E({ kind: "factory_reset", outcome: "denied", user: "Ann", source: "relay", reason: "refused through remote access" })), "Ann was refused a reset from away: refused through remote access");
    assert.equal(accessSentence(E({ kind: "terminal", user: "Ann", action: "open" })), "Ann opened the terminal");
    assert.equal(accessSentence(E({ kind: "terminal", user: "Ann", action: "close", reason: "idle, 12 min" })), "Ann's terminal closed: idle, 12 min");
    assert.equal(accessSentence(E({ kind: "terminal", user: "Ann", action: "enable" })), "Ann turned the terminal on");
    assert.equal(accessSentence(E({ kind: "terminal", outcome: "denied", user: "Ann", source: "relay", action: "open", reason: "through remote access" })), "Ann was refused the terminal from away: through remote access");
    assert.equal(accessSentence(E({ kind: "terminal", outcome: "failed", user: "Ann", action: "open", reason: "wrong password or code" })), "Ann could not open or turn on the terminal: wrong password or code");
    assert.equal(accessSentence(E({ kind: "approval", user: "Ann", target: "Unlock Front door" })), "Ann approved “Unlock Front door”");
    assert.equal(accessSentence(E({ kind: "approval", outcome: "denied", user: "Ann", target: "Unlock Front door" })), "Ann declined “Unlock Front door”");
    assert.equal(accessSentence(E({ kind: "camera_view", user: "Ann", target: "camera.hall", action: "live view" }), names), "Ann watched Hall camera (live view)");
    assert.equal(accessSentence(E({ kind: "grant_expired", source: "system", target: "Plumber", action: "unlock/open lock.front until 2026-12-10T18:00Z" })), "Plumber's temporary access ran out: unlock / open lock.front until 2026-12-10T18:00Z");
    assert.equal(accessSentence(E({ kind: "guest_cleanup", source: "system", target: "Babysitter", action: "ended 2026-12-01" })), "Removed expired guest Babysitter (ended 2026-12-01)");
    assert.equal(accessSentence(E({ kind: "guest_link_redeem", outcome: "failed", target: "Plumber", reason: "wrong PIN" })), "Guest link “Plumber” refused: wrong PIN");
    assert.equal(accessSentence(E({ kind: "token_revoke", user: "Ann", target: "Laptop" })), "Ann revoked “Laptop”");
    assert.equal(accessSentence(E({ kind: "invite_create", user: "Ann", target: "Bob", action: "role member, until 2026-12-17 10:00 UTC" })), "Ann invited “Bob” (role member, until 2026-12-17 10:00 UTC)");
    assert.equal(accessSentence(E({ kind: "invite_create", outcome: "denied", user: "Ann", action: "role admin" })), "Ann was refused an invite (role admin)");
    assert.equal(accessSentence(E({ kind: "invite_accept", user: "Bob", target: "Bob", action: "role member" })), "Bob joined with an invite (role member)");
    assert.equal(accessSentence(E({ kind: "invite_accept", outcome: "failed", source: "relay", target: "unknown invite", reason: "invalid, expired or revoked invite" })), "An invite was refused from away: invalid, expired or revoked invite");
    assert.equal(accessSentence(E({ kind: "invite_revoke", user: "Ann", target: "Bob" })), "Ann revoked the invite for “Bob”");
    assert.equal(accessSentence(E({ kind: "something_new", outcome: "denied", user: "Ann" })), "Ann: something new (denied)");
  });

  it("colours outcomes", () => {
    assert.deepEqual(["ok", "denied", "failed"].map((o) => outcomeColor(o as AccessEntry["outcome"])), ["success", "warning", "danger"]);
  });
});

describe("temporary access", () => {
  const now = Date.parse("2026-12-10T10:00:00Z");
  const at = (mins: number) => new Date(now + mins * 60_000).toISOString();

  it("remainingText", () => {
    assert.equal(remainingText(at(-1), now), "ended");
    assert.equal(remainingText(at(0), now), "ended");
    assert.equal(remainingText(at(45), now), "45 min left");
    assert.equal(remainingText(at(120), now), "2 h left");
    assert.equal(remainingText(at(125), now), "2 h 5 min left");
    assert.equal(remainingText(at(24 * 60), now), "1 day left");
    assert.equal(remainingText(at(3 * 24 * 60 + 180), now), "3 days 3 h left");
    assert.equal(remainingText("nope", now), "");
  });

  it("activeGrants drops ended ones, soonest first", () => {
    const g = (id: string, mins: number): TempGrant => ({ id, kind: "entity", value: "light.x", expires_at: at(mins) });
    assert.deepEqual(activeGrants([g("a", 300), g("b", -5), g("c", 30)], now).map((x) => x.id), ["c", "a"]);
    assert.deepEqual(activeGrants(undefined, now), []);
  });

  it("grantText and presets", () => {
    const g = (kind: TempGrant["kind"], value: string): TempGrant => ({ id: "1", kind, value, expires_at: at(60) });
    assert.equal(grantText(g("area", "hall"), () => "Hall"), "Room Hall");
    assert.equal(grantText(g("entity", "light.*")), "Every light");
    assert.equal(grantText(g("sensitive", "lock.front"), undefined, names), "Unlock / open Front door");
    assert.equal(grantText(g("sensitive", "alarm_control_panel")), "Use alarm control panel devices");
    assert.ok(presetsFor("sensitive", true).every((p) => p.hours <= 24));
    assert.ok(presetsFor("sensitive", false).some((p) => p.hours > 24));
    assert.deepEqual([1, 4, 24, 72, 168, 336, 720].map(durationLabel), ["1 hour", "4 hours", "1 day", "3 days", "1 week", "2 weeks", "30 days"]);
    assert.equal(presetsFor("sensitive", true).at(-1)?.label, "1 day");
  });

  it("kindLabel falls back to the kind's words", () => {
    assert.equal(kindLabel("sign_in"), "Sign-ins");
    assert.equal(kindLabel("brand_new_kind"), "brand new kind");
  });
});

describe("grant detail text", () => {
  it("words entity ids and times", () => {
    const s = accessSentence(
      E({ kind: "grant_remove", user: "Owner", target: "Bob", action: "unlock/open lock.front until 2026-12-10T19:02:00Z" }),
      names,
      () => "10 Dec, 19:02",
    );
    assert.equal(s, "Owner ended Bob's temporary access: unlock / open Front door until 10 Dec, 19:02");
  });
});
