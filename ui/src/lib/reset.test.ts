// Unit tests for the reset checklist logic (`npm test`). Rules mirror crates/alfred/src/core/reset.rs.
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { ResetDependency, ResetPlan } from "../api/types.ts";
import {
  accountsState,
  blocker,
  emptySelection,
  erasedIds,
  goesToOnboarding,
  isEverything,
  matchingPreset,
  presetSelection,
  requestBody,
  staysSignedIn,
  toggleAccounts,
  toggleBox,
  toggleUser,
  warningsFor,
} from "./reset.ts";

const IDS = ["accounts", "sessions", "ai", "integrations", "devices", "rooms", "automations", "dashboards", "history", "energy", "learning", "chats", "notifications", "access_log", "voice", "plugins", "media", "backups", "network", "settings"];

const DEPS: ResetDependency[] = [
  { id: "automations_devices", keep: "automations", erase: "devices", count: 12, message: "12 automations use devices you're erasing" },
  { id: "energy_history", keep: "energy", erase: "history", count: 1, message: "Energy charts lose past numbers" },
  { id: "backups_any", keep: "backups", erase: "*", count: 2, message: "2 kept backups still hold the data" },
  { id: "sessions_accounts", keep: "sessions", erase: "accounts", count: 3, message: "Sign-ins of erased accounts go" },
];

const PLAN: ResetPlan = {
  hub_name: "Maple House",
  allowed_here: true,
  methods: ["password"],
  staged: false,
  categories: IDS.map((id) => ({ id, label: id, description: "", count: 1, summary: "", bytes: id === "media" ? 1000 : 10 })),
  users: [
    { id: "o", name: "Olivia", username: "olivia", role: "owner", is_you: true },
    { id: "b", name: "Bob", username: "bob", role: "member", is_you: false },
  ],
  dependencies: DEPS,
};

describe("presets", () => {
  it("keep my account and AI keys erases everything else, keeps backups, backs up first", () => {
    const s = presetSelection("fresh", PLAN);
    assert.ok(!s.erase.includes("ai") && !s.erase.includes("backups"));
    assert.equal(s.erase.length, IDS.length - 3);
    assert.deepEqual(s.eraseUsers, ["b"]);
    assert.equal(s.backupFirst, true);
    assert.ok(staysSignedIn(s, PLAN) && !goesToOnboarding(s, PLAN));
    assert.deepEqual(requestBody(s, PLAN, " maple house ").keep_users, ["o"]);
    assert.ok(requestBody(s, PLAN, "x").categories.includes("accounts"));
    assert.equal(matchingPreset(s, PLAN), "fresh");
  });
  it("erase everything ticks every box and every account, no backup", () => {
    const s = presetSelection("everything", PLAN);
    assert.ok(isEverything(s, PLAN) && goesToOnboarding(s, PLAN) && !staysSignedIn(s, PLAN));
    assert.equal(s.backupFirst, false);
    const body = requestBody(s, PLAN, "Maple House");
    assert.deepEqual([...body.categories].sort(), [...IDS].sort());
    assert.deepEqual(body.keep_users, []);
    assert.equal(blocker(s, PLAN, "Maple House"), "");
  });
  it("clear history only", () => {
    const s = presetSelection("history", PLAN);
    assert.deepEqual(erasedIds(s), ["history"]);
    assert.deepEqual(requestBody(s, PLAN, "Maple House"), { categories: ["history"], keep_users: [], backup_first: true, confirm_name: "Maple House" });
    assert.equal(matchingPreset(s, PLAN), "history");
    assert.equal(matchingPreset(toggleBox(s, "chats", true), PLAN), null);
  });
});

describe("dependency warnings", () => {
  const ids = (erased: string[]) => warningsFor(DEPS, erased).map((d) => d.id);
  it("warn when the kept side refers to the erased side", () => {
    assert.deepEqual(ids(["devices"]), ["automations_devices", "backups_any"]);
    assert.deepEqual(ids(["history"]), ["energy_history", "backups_any"]);
  });
  it("no warning when both sides go, or nothing goes", () => {
    assert.deepEqual(ids(["devices", "automations", "backups"]), []);
    assert.deepEqual(ids([]), []);
  });
  it("per-person accounts count as the accounts box", () => {
    const s = toggleUser(emptySelection(), "b", true);
    assert.deepEqual(ids(erasedIds(s)), ["backups_any", "sessions_accounts"]);
  });
});

describe("checks", () => {
  it("needs the hub name, something ticked, home network", () => {
    const s = presetSelection("history", PLAN);
    assert.match(blocker(emptySelection(), PLAN, "Maple House"), /Tick/);
    assert.match(blocker(s, PLAN, "Home"), /Type Maple House/);
    assert.equal(blocker(s, PLAN, "MAPLE house"), "");
    assert.match(blocker(s, { ...PLAN, allowed_here: false }, "Maple House"), /home network/);
  });
  it("keeping others requires keeping yourself", () => {
    const s = toggleUser(emptySelection(), "o", true);
    assert.match(blocker(s, PLAN, "Maple House"), /keep yours too/);
    assert.equal(blocker(toggleUser(s, "b", true), PLAN, "Maple House"), "");
  });
  it("ticking backups turns the backup off; a backup with backups erased is blocked", () => {
    const s = toggleBox({ ...emptySelection(), backupFirst: true }, "backups", true);
    assert.equal(s.backupFirst, false);
    assert.match(blocker({ ...s, backupFirst: true }, PLAN, "Maple House"), /Untick Backups/);
    assert.equal(requestBody({ ...s, backupFirst: true }, PLAN, "x").backup_first, false);
  });
  it("the accounts row ticks everyone but you", () => {
    const s = toggleAccounts(emptySelection(), PLAN, true);
    assert.deepEqual(s.eraseUsers, ["b"]);
    assert.equal(accountsState(s, PLAN), "some");
    assert.equal(accountsState(toggleUser(s, "o", true), PLAN), "all");
    assert.equal(accountsState(toggleAccounts(s, PLAN, false), PLAN), "none");
  });
});
