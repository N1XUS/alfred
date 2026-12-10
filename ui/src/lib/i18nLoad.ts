// Loads language catalogs and switches the UI language (docs/i18n.md). Browser only: catalogs are
// fetched (hashed, immutable, gzip from the hub) for the active locale + `en` as fallback; the
// switch updates `<html lang dir>` and the `locale` signal, so `t()` text re-renders in place.
import manifest from "virtual:alfred-i18n";
import { dirOf, hasCatalog, locale, normalizeLocale, setCatalog, SOURCE_LOCALE } from "./i18n.ts";

const STORE_KEY = "alfred.locale";
const pending = new Map<string, Promise<void>>();

/** Share of the en strings a locale translates (1 = complete). */
export function completeness(code: string): number {
  return manifest[code]?.complete ?? 0;
}

function loadCatalog(code: string): Promise<void> {
  if (hasCatalog(code)) return Promise.resolve();
  let p = pending.get(code);
  if (!p) {
    const entry = manifest[code];
    p = (entry ? fetch(new URL(entry.url, document.baseURI)) : Promise.reject(new Error(`no catalog for ${code}`)))
      .then((r) => {
        if (!r.ok) throw new Error(`catalog ${code}: HTTP ${r.status}`);
        return r.json() as Promise<Record<string, string>>;
      })
      .then((m) => setCatalog(code, m))
      .finally(() => pending.delete(code));
    pending.set(code, p);
  }
  return p;
}

/** Switch the UI language (a tag; unknown → en). Loads en + the locale first; keeps en when that fails. */
export async function applyLocale(tag: string | null | undefined): Promise<void> {
  const code = normalizeLocale(tag) ?? SOURCE_LOCALE;
  const en = loadCatalog(SOURCE_LOCALE).catch((e) => console.warn("[i18n]", e));
  const own = code === SOURCE_LOCALE ? Promise.resolve(true) : loadCatalog(code).then(() => true, (e) => (console.warn("[i18n]", e), false));
  const [, ok] = await Promise.all([en, own]);
  const active = ok ? code : SOURCE_LOCALE;
  document.documentElement.lang = active;
  document.documentElement.dir = dirOf(active);
  locale.set(active);
  try {
    localStorage.setItem(STORE_KEY, active);
  } catch {
    /* private mode */
  }
}

/** The language to start in before the hub answers: the last one used here, else the browser's. */
export function initialLocale(): string {
  let stored: string | null = null;
  try {
    stored = localStorage.getItem(STORE_KEY);
  } catch {
    /* private mode */
  }
  return normalizeLocale(stored) ?? normalizeLocale(navigator.language) ?? SOURCE_LOCALE;
}
