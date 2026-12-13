// Recovery from stale lazy chunks: after a rebuild / deploy the old chunk names 404, and the dynamic
// import fails. One automatic full reload (guarded by a sessionStorage flag) picks up the new build.

const FLAG = "alfred.chunk-reload";

// Last alternative: Vite's preload helper when a lazy chunk's CSS file is gone ("Unable to preload CSS for …").
const CHUNK_ERROR = /Failed to fetch dynamically imported module|Importing a module script failed|error loading dynamically imported module|Unable to preload CSS/i;

/** Whether `err` is a failed dynamic import (stale or missing chunk). */
export function isChunkLoadError(err: unknown): boolean {
  const msg = err instanceof Error ? `${err.name}: ${err.message}` : String(err ?? "");
  return CHUNK_ERROR.test(msg);
}

/**
 * Reload the page once for a chunk load error. Returns true when a reload was started; false when the
 * error is of another kind or a reload was already tried in this tab (the flag is cleared by `chunkLoaded`).
 */
export function recoverFromChunkError(err: unknown): boolean {
  if (!isChunkLoadError(err)) return false;
  try {
    if (sessionStorage.getItem(FLAG)) return false;
    sessionStorage.setItem(FLAG, String(Date.now()));
  } catch {
    return false; // storage blocked: never risk a reload loop
  }
  location.reload();
  return true;
}

/**
 * Call when a lazy module loaded; passes the module through (use in `lazyComponent` selectors).
 * Clears the flag, but not within a few seconds of the reload: another chunk loading fine right after
 * the reload must not re-arm the automatic reload for a chunk that is still missing (reload loop).
 */
export function chunkLoaded<M>(m: M): M {
  try {
    const at = Number(sessionStorage.getItem(FLAG) ?? 0);
    if (at && Date.now() - at > 15_000) sessionStorage.removeItem(FLAG);
  } catch {
    // ignore
  }
  return m;
}
