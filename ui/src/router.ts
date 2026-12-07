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

if (typeof window !== "undefined") {
  window.addEventListener("hashchange", () => route.set(parse(location.hash)));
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
    route.set(parse(target));
  } else if (location.hash !== target) {
    location.hash = target;
  }
}
