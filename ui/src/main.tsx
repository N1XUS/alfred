import "./styles.css";
import { render } from "@rivetjs/runtime/dom";
import { consumeFragmentToken, consumeGuestCode, consumeInviteCode, consumeSetupProgress, openInvite, startApp } from "./api/store.ts";
import { acceptEitherDecimalMark } from "./lib/decimalMark.ts";
import { initTheme } from "./lib/theme.ts";
import { App } from "./App.tsx";

// A pairing QR opens `…#token=…`: store the token and strip it from the URL before anything else reads the hash.
consumeFragmentToken();
// A guest link opens `…#guest=…`: hold the code for the redeem screen, off the URL.
consumeGuestCode();
// A member invite opens `…#invite=…`: same, for the accept screen.
consumeInviteCode();
// First-run setup continued over HTTPS opens `…#setup=…` (language, step, non-secret fields): same, for the setup screen.
consumeSetupProgress();
initTheme();
acceptEitherDecimalMark();
render(() => <App />, document.getElementById("app")!);
void startApp();
// An invite link pasted into a tab that already shows the app only changes the hash (no reload).
window.addEventListener("hashchange", () => {
  if (/[#&]invite=/.test(location.hash)) openInvite();
});

// PWA: cache the app shell (never `api/`). Relative URL + scope so it works under any path prefix.
if ("serviceWorker" in navigator && import.meta.env.PROD) {
  window.addEventListener("load", () => {
    navigator.serviceWorker.register("./sw.js", { scope: "./" }).catch(() => {});
  });
}
