import "./styles.css";
import { render } from "@rivetjs/runtime/dom";
import { consumeFragmentToken, consumeGuestCode, startApp } from "./api/store.ts";
import { initTheme } from "./lib/theme.ts";
import { App } from "./App.tsx";

// A pairing QR opens `…#token=…`: store the token and strip it from the URL before anything else reads the hash.
consumeFragmentToken();
// A guest link opens `…#guest=…`: hold the code for the redeem screen, off the URL.
consumeGuestCode();
initTheme();
render(() => <App />, document.getElementById("app")!);
void startApp();

// PWA: cache the app shell (never `api/`). Relative URL + scope so it works under any path prefix.
if ("serviceWorker" in navigator && import.meta.env.PROD) {
  window.addEventListener("load", () => {
    navigator.serviceWorker.register("./sw.js", { scope: "./" }).catch(() => {});
  });
}
