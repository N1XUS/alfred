// Minimal hash router: `#/path/segments?query`. Hash routing keeps the app working under any path prefix
// (the relay serves the hub at `/h/<hub_id>/`) without server-side rewrites.
import { computed, signal } from "@rivetjs/reactivity";

export interface Route {
  path: string;
  segments: string[];
  query: URLSearchParams;
}

function parse(hash: string): Route {
  let h = hash.replace(/^#/, "");
  if (!h.startsWith("/")) h = "/" + h;
  const q = h.indexOf("?");
  const path = q < 0 ? h : h.slice(0, q);
  const query = new URLSearchParams(q < 0 ? "" : h.slice(q + 1));
  const segments = path.split("/").filter(Boolean).map(decodeURIComponent);
  return { path, segments, query };
}

export const route = signal<Route>(parse(typeof location === "undefined" ? "" : location.hash));

/** Asked before the hash route changes (links, back / forward, `navigate`); false (or a promise of false) stays. */
type LeaveGuard = () => boolean | Promise<boolean>;
let leaveGuard: LeaveGuard | null = null;
/** The hash `route` was parsed from: lets the hashchange handler put it back while a guard asks. */
let current = typeof location === "undefined" ? "" : location.hash;

/** Install a guard for unsaved changes (one at a time); returns the function that removes it. */
export function guardLeave(fn: LeaveGuard): () => void {
  leaveGuard = fn;
  return () => {
    if (leaveGuard === fn) leaveGuard = null;
  };
}

function accept(hash: string): void {
  current = hash;
  route.set(parse(hash));
}

if (typeof window !== "undefined") {
  window.addEventListener("hashchange", () => {
    const next = location.hash;
    if (next === current) return;
    const guard = leaveGuard;
    const ok = guard ? guard() : true;
    if (ok === true) return accept(next);
    // Keep the page (and its URL) while the guard decides; go on only when it says so.
    history.replaceState(null, "", location.pathname + location.search + current);
    void Promise.resolve(ok).then((yes) => {
      if (!yes) return;
      if (leaveGuard === guard) leaveGuard = null;
      location.hash = next;
    });
  });
}

/** First path segment ("" for the overview). */
export const section = computed(() => route().segments[0] ?? "");

export function href(path: string): string {
  return "#" + (path.startsWith("/") ? path : "/" + path);
}

export function navigate(path: string, opts: { replace?: boolean } = {}): void {
  const target = href(path);
  if (opts.replace) {
    history.replaceState(null, "", location.pathname + location.search + target);
    accept(target);
  } else if (location.hash !== target) {
    location.hash = target;
  }
}
