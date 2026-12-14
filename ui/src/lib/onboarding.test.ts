// Unit tests for the first-run and invite form checks (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { accountProblem, browserLocale, inviteLink, isEncryptedBackup, looksLikeBackup, usernameOk } from "./onboarding.ts";

describe("browserLocale", () => {
  it("maps tags to shipped languages, else English", () => {
    assert.equal(browserLocale("uk-UA"), "uk");
    assert.equal(browserLocale("zh-Hant-TW"), "zh-TW");
    assert.equal(browserLocale("he"), "he");
    assert.equal(browserLocale("fr-FR"), "en");
    assert.equal(browserLocale(undefined), "en");
  });
});

describe("account checks", () => {
  const ok = { name: "Ann", username: "ann", password: "password123", password2: "password123" };
  it("usernames follow the hub's rule", () => {
    for (const u of ["ann", "Ann.B", "a_b-c@home"]) assert.equal(usernameOk(u), true, u);
    for (const u of ["", "  ", "ann b", "ann!", "<script>", "a".repeat(65)]) assert.equal(usernameOk(u), false, u);
  });
  it("reports the first problem as a message key", () => {
    assert.equal(accountProblem(ok), null);
    assert.equal(accountProblem({ ...ok, codeRequired: true }), "auth.onboarding.setup_code_missing");
    assert.equal(accountProblem({ ...ok, codeRequired: true, setupCode: "abcd-ef01-2345" }), null);
    assert.equal(accountProblem({ ...ok, name: " ", needsName: true }), "auth.onboarding.name_missing");
    assert.equal(accountProblem({ ...ok, username: "a b" }), "auth.onboarding.username_invalid");
    assert.equal(accountProblem({ ...ok, password: "short", password2: "short" }), "auth.onboarding.password_short");
    assert.equal(accountProblem({ ...ok, password2: "password124" }), "auth.onboarding.password_mismatch");
  });
});

describe("backup files", () => {
  const enc = new TextEncoder().encode("ALFREDENC1....");
  it("recognises encrypted and plain archives", () => {
    assert.equal(isEncryptedBackup(enc), true);
    assert.equal(looksLikeBackup(enc), true);
    assert.equal(isEncryptedBackup(new Uint8Array([0x1f, 0x8b, 8])), false);
    assert.equal(looksLikeBackup(new Uint8Array([0x1f, 0x8b, 8])), true);
    assert.equal(looksLikeBackup(new TextEncoder().encode("PK\u0003\u0004")), false);
    assert.equal(isEncryptedBackup(new Uint8Array([0x41])), false);
  });
});

describe("inviteLink", () => {
  it("uses the hub's link, else this page with the code in the fragment", () => {
    assert.equal(inviteLink("https://home.example/#invite=abc", "abc", "http://h", "/"), "https://home.example/#invite=abc");
    assert.equal(inviteLink(null, "ab cd", "http://192.168.1.5:8123", "/"), "http://192.168.1.5:8123/#invite=ab%20cd");
  });
});
