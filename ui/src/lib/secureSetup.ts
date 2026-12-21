// First-run setup over plain http: the optional "Secure connection" step (trust the hub's certificate, then continue
// on its HTTPS address) and the progress handed over to that address. Pure: unit-tested (secureSetup.test.ts).
//
// Browser storage is per origin, so http://alfred.local:8123 and https://alfred.local:8443 share nothing: the progress
// travels in the URL fragment (`#setup=…`). A fragment is never sent to the server and the page strips it from the
// address bar on arrival. Only non-secret, retypeable values go there: never the password, never the one-time setup
// code (it would stay in the browser's history list), never the home's coordinates.

export type SetupStep = "language" | "secure" | "choice" | "account" | "home" | "restore" | "restarting";

/** Steps a hand-over may land on (the secure step and the restart wait are never resumed). */
const RESUMABLE: readonly SetupStep[] = ["language", "choice", "account", "home", "restore"];

export interface SetupProgress {
  step: SetupStep;
  lang?: string;
  name?: string;
  username?: string;
  location?: string;
  tz?: string;
}

/** Longest text value carried over (form fields are short; anything longer is not ours). */
const MAX_LEN = 120;
const FIELDS = { lang: "l", name: "n", username: "u", location: "h", tz: "z" } as const;

/** `setup=…` for the URL fragment (URL-encoded query string inside one fragment parameter). */
export function encodeProgress(p: SetupProgress): string {
  const q = new URLSearchParams({ v: "1", s: p.step });
  for (const [k, short] of Object.entries(FIELDS) as [keyof typeof FIELDS, string][]) {
    const v = p[k]?.trim();
    if (v) q.set(short, v.slice(0, MAX_LEN));
  }
  return `setup=${encodeURIComponent(q.toString())}`;
}

/** Progress from a location hash (`#setup=…`), checked field by field; null when absent or not ours. */
export function decodeProgress(hash: string, locales: readonly string[]): SetupProgress | null {
  const m = /[#&]setup=([^&]*)/.exec(hash);
  if (!m) return null;
  let q: URLSearchParams;
  try {
    q = new URLSearchParams(decodeURIComponent(m[1]));
  } catch {
    return null;
  }
  if (q.get("v") !== "1") return null;
  const step = q.get("s") as SetupStep | null;
  if (!step || !RESUMABLE.includes(step)) return null;
  const out: SetupProgress = { step };
  const text = (short: string) => {
    const v = (q.get(short) ?? "").trim();
    return v && v.length <= MAX_LEN ? v : undefined;
  };
  const lang = text(FIELDS.lang);
  if (lang && locales.includes(lang)) out.lang = lang;
  const tz = text(FIELDS.tz);
  if (tz && /^[A-Za-z0-9_+\-/]+$/.test(tz)) out.tz = tz;
  for (const k of ["name", "username", "location"] as const) {
    const v = text(FIELDS[k]);
    if (v) out[k] = v;
  }
  return out;
}

/** The hash without its `setup=…` parameter (what stays in the address bar). */
export function stripProgress(hash: string): string {
  const rest = hash.replace(/[#&]?setup=[^&]*/, "").replace(/^#?&/, "#");
  return rest && rest !== "#" ? rest : "#/";
}

/**
 * Where a hand-over lands. The password never travels, so a user who left on the location step comes back to the
 * account step (filled in except the password) and goes on from there.
 */
export function resumeStep(p: SetupProgress): SetupStep {
  return p.step === "home" ? "account" : p.step;
}

/** This page's address on the hub's HTTPS listener (same host name the user typed) with the given fragment. */
export function httpsUrl(hostname: string, port: number, pathname: string, fragment: string): string {
  const host = hostname.includes(":") && !hostname.startsWith("[") ? `[${hostname}]` : hostname;
  return `https://${host}${port === 443 ? "" : `:${port}`}${pathname || "/"}#${fragment.replace(/^#/, "")}`;
}

/** The same setup page on the hub's HTTPS listener, carrying the progress. */
export function httpsSetupUrl(hostname: string, port: number, pathname: string, p: SetupProgress): string {
  return httpsUrl(hostname, port, pathname, encodeProgress(p));
}

/** Home on the hub's HTTPS listener (the "Next step" sheet after setup: nothing to carry over, the session is per origin). */
export function httpsHomeUrl(hostname: string, port: number, pathname: string): string {
  return httpsUrl(hostname, port, pathname, "/");
}

/** Whether to offer the secure step: a plain-http page and a hub that serves HTTPS. */
export function offerSecure(isSecureContext: boolean, httpsPort: number | null | undefined): boolean {
  return !isSecureContext && typeof httpsPort === "number" && httpsPort > 0;
}

/** Where "Continue" on the language step leads. */
export function afterLanguage(withSecure: boolean): SetupStep {
  return withSecure ? "secure" : "choice";
}

/** Where "Back" on the choice step leads. */
export function beforeChoice(withSecure: boolean): SetupStep {
  return withSecure ? "secure" : "language";
}

/** Progress dots: [current, total]. Totals grow once the path (new home or restore) is chosen. */
export function stepNumber(step: SetupStep, withSecure: boolean): [number, number] {
  const extra = withSecure ? 1 : 0;
  switch (step) {
    case "language":
      return [1, 3 + extra];
    case "secure":
      return [2, 3 + extra];
    case "choice":
      return [2 + extra, 3 + extra];
    case "account":
      return [3 + extra, 4 + extra];
    case "home":
      return [4 + extra, 4 + extra];
    default:
      return [3 + extra, 3 + extra];
  }
}

// ---------------------------------------------------------------- trusting the hub's certificate, per device

export type Platform = "ios" | "mac" | "android" | "windows" | "linux";

/** Trust steps per platform: catalog keys (translated at render). */
export const TRUST_STEPS: Record<Platform, string[]> = {
  ios: ["admin.https.steps.ios_1", "admin.https.steps.ios_2", "admin.https.steps.ios_3"],
  mac: ["admin.https.steps.mac_1", "admin.https.steps.mac_2", "admin.https.steps.mac_3"],
  android: ["admin.https.steps.android_1", "admin.https.steps.android_2", "admin.https.steps.android_3"],
  windows: ["admin.https.steps.windows_1", "admin.https.steps.windows_2", "admin.https.steps.windows_3"],
  linux: ["admin.https.steps.linux_1", "admin.https.steps.linux_2", "admin.https.steps.linux_3"],
};

/** The device's platform from its user agent (iPadOS reports itself as a Mac with touch). */
export function guessPlatform(ua: string, maxTouchPoints = 0): Platform {
  if (/iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && maxTouchPoints > 1)) return "ios";
  if (/Android/.test(ua)) return "android";
  if (/Mac OS X|Macintosh/.test(ua)) return "mac";
  if (/Windows/.test(ua)) return "windows";
  return "linux";
}
