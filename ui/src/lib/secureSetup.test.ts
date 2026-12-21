// Unit tests for the first-run "secure connection" step and the progress handed to the HTTPS address (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  afterLanguage,
  beforeChoice,
  decodeProgress,
  encodeProgress,
  guessPlatform,
  httpsHomeUrl,
  httpsSetupUrl,
  offerSecure,
  resumeStep,
  type SetupStep,
  stepNumber,
  stripProgress,
  TRUST_STEPS,
} from "./secureSetup.ts";

const LOCALES = ["en", "uk", "he", "zh-TW"];

describe("setup progress in the URL fragment", () => {
  it("round-trips the non-secret fields, including spaces, RTL and CJK text", () => {
    const p = { step: "account" as const, lang: "he", name: "דנה כהן", username: "dana@home", location: "Дім & сад", tz: "Asia/Jerusalem" };
    assert.deepEqual(decodeProgress("#" + encodeProgress(p), LOCALES), p);
  });

  it("has no room for passwords or the setup code", () => {
    const enc = encodeProgress({ step: "account", password: "hunter22", setupCode: "123456" } as never);
    assert.doesNotMatch(enc, /hunter22|123456/);
  });

  it("is ignored when absent, of another version or with an unknown step", () => {
    assert.equal(decodeProgress("#/settings", LOCALES), null);
    assert.equal(decodeProgress("#setup=" + encodeURIComponent("v=2&s=choice"), LOCALES), null);
    for (const s of ["secure", "restarting", "admin", ""]) assert.equal(decodeProgress("#setup=" + encodeURIComponent(`v=1&s=${s}`), LOCALES), null, s);
    assert.equal(decodeProgress("#setup=%E0%A4%A", LOCALES), null, "broken escape");
  });

  it("drops values that do not check out", () => {
    const q = new URLSearchParams({ v: "1", s: "choice", l: "xx", z: "Europe/Kyiv; rm -rf", n: "a".repeat(500), u: "ann" });
    assert.deepEqual(decodeProgress("#setup=" + encodeURIComponent(q.toString()), LOCALES), { step: "choice", username: "ann" });
  });

  it("is stripped from the address bar, keeping any route", () => {
    assert.equal(stripProgress("#setup=abc"), "#/");
    assert.equal(stripProgress("#/x&setup=abc"), "#/x");
    assert.equal(stripProgress("#setup=abc&guest=1"), "#guest=1");
  });
});

describe("hand-over to the HTTPS address", () => {
  it("keeps the host name and path, adds the port", () => {
    const url = httpsSetupUrl("alfred.local", 8443, "/", { step: "choice", lang: "uk" });
    assert.match(url, /^https:\/\/alfred\.local:8443\/#setup=/);
    assert.deepEqual(decodeProgress(new URL(url).hash, LOCALES), { step: "choice", lang: "uk" });
    assert.match(httpsSetupUrl("fe80::1", 8443, "/", { step: "choice" }), /^https:\/\/\[fe80::1\]:8443\//);
    assert.match(httpsSetupUrl("hub.lan", 443, "/h/x/", { step: "choice" }), /^https:\/\/hub\.lan\/h\/x\/#/);
  });

  it("after setup, opens Home on the HTTPS address with nothing carried over", () => {
    assert.equal(httpsHomeUrl("alfred.local", 8443, "/"), "https://alfred.local:8443/#/");
    assert.equal(httpsHomeUrl("192.168.1.5", 443, ""), "https://192.168.1.5/#/");
    assert.equal(httpsHomeUrl("fe80::1", 8443, "/h/"), "https://[fe80::1]:8443/h/#/");
  });

  it("lands where the user left, minus the password", () => {
    assert.equal(resumeStep({ step: "home" }), "account");
    for (const s of ["language", "choice", "account", "restore"] as SetupStep[]) assert.equal(resumeStep({ step: s }), s);
  });
});

describe("secure step ordering", () => {
  it("is offered only on plain http with HTTPS on", () => {
    assert.equal(offerSecure(false, 8443), true);
    assert.equal(offerSecure(true, 8443), false);
    assert.equal(offerSecure(false, null), false);
    assert.equal(offerSecure(false, undefined), false);
    assert.equal(offerSecure(false, 0), false);
  });

  it("sits between language and choice", () => {
    assert.equal(afterLanguage(true), "secure");
    assert.equal(afterLanguage(false), "choice");
    assert.equal(beforeChoice(true), "secure");
    assert.equal(beforeChoice(false), "language");
  });

  it("numbers the dots with and without it", () => {
    assert.deepEqual(stepNumber("language", false), [1, 3]);
    assert.deepEqual(stepNumber("choice", false), [2, 3]);
    assert.deepEqual(stepNumber("home", false), [4, 4]);
    assert.deepEqual(stepNumber("restore", false), [3, 3]);
    assert.deepEqual(stepNumber("secure", true), [2, 4]);
    assert.deepEqual(stepNumber("choice", true), [3, 4]);
    assert.deepEqual(stepNumber("account", true), [4, 5]);
    assert.deepEqual(stepNumber("home", true), [5, 5]);
    for (const s of ["language", "secure", "choice", "account", "home", "restore"] as SetupStep[]) {
      const [at, total] = stepNumber(s, true);
      assert.ok(at >= 1 && at <= total, s);
    }
  });
});

describe("guessPlatform", () => {
  it("reads the user agent", () => {
    assert.equal(guessPlatform("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)"), "ios");
    assert.equal(guessPlatform("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", 5), "ios", "iPadOS asks for the desktop site");
    assert.equal(guessPlatform("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", 0), "mac");
    assert.equal(guessPlatform("Mozilla/5.0 (Linux; Android 15; Pixel 9)"), "android");
    assert.equal(guessPlatform("Mozilla/5.0 (Windows NT 10.0; Win64; x64)"), "windows");
    assert.equal(guessPlatform("Mozilla/5.0 (X11; Linux x86_64)"), "linux");
  });

  it("has steps for every platform", () => {
    for (const [p, keys] of Object.entries(TRUST_STEPS)) assert.ok(keys.length > 0 && keys.every((k) => k.startsWith("admin.https.steps.")), p);
  });
});
