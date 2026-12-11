// Runtime i18n (docs/i18n.md). One JS bundle for every language: catalogs are JSON files
// (`src/locales/<locale>/<namespace>.json`, flat keys) merged per locale at build time and fetched
// on demand (the active locale + `en` as fallback, lib/i18nLoad.ts). This module is pure (no DOM,
// no fetch) so it runs under `node --test`.
//
//   t("home.brief.title")                       → catalog text of the active locale, else en, else the key
//   t("shell.inbox.count", { n: 3 })            → ICU subset: {n, plural, one {…} other {…}}, {x, select, …},
//                                                  {n, number}, {t, date|time|datetime|ago}
//
// Keys are "<namespace>.<rest>"; the namespace is the catalog file name. `t()` reads the `locale`
// signal, so text rendered through it follows a language switch without a reload — as long as it is
// called while rendering (JSX, computed), never once at module scope.
import { signal } from "@rivetjs/reactivity";

export type Params = Record<string, string | number | boolean | null | undefined>;

export interface LocaleInfo {
  /** BCP 47 code = folder name under src/locales. */
  code: string;
  /** The language's own name (pickers). */
  name: string;
  dir: "ltr" | "rtl";
}

/** Every built-in language (catalogs embedded in the hub). `en` is the source. Same list as crates/alfred/src/i18n.rs. */
export const LOCALES: readonly LocaleInfo[] = [
  { code: "en", name: "English", dir: "ltr" },
  { code: "es", name: "Español", dir: "ltr" },
  { code: "uk", name: "Українська", dir: "ltr" },
  { code: "ru", name: "Русский", dir: "ltr" },
  { code: "zh-CN", name: "简体中文", dir: "ltr" },
  { code: "zh-TW", name: "繁體中文", dir: "ltr" },
  { code: "hi", name: "हिन्दी", dir: "ltr" },
  { code: "he", name: "עברית", dir: "rtl" },
  { code: "pt", name: "Português", dir: "ltr" },
  { code: "pl", name: "Polski", dir: "ltr" },
  { code: "ro", name: "Română", dir: "ltr" },
  { code: "it", name: "Italiano", dir: "ltr" },
  { code: "ja", name: "日本語", dir: "ltr" },
  { code: "ar", name: "العربية", dir: "rtl" },
];
export const SOURCE_LOCALE = "en";

/** The shipped locale for a language tag (`uk-UA` → `uk`, `zh-Hant` → `zh-TW`, `iw` → `he`); undefined when none. */
export function normalizeLocale(tag: string | null | undefined): string | undefined {
  if (!tag) return undefined;
  const parts = tag.trim().replace(/_/g, "-").toLowerCase().split("-");
  let lang = parts[0];
  if (lang === "zh") return parts.slice(1).some((p) => ["hant", "tw", "hk", "mo"].includes(p)) ? "zh-TW" : "zh-CN";
  if (lang === "iw") lang = "he";
  return LOCALES.find((l) => l.code === lang)?.code;
}

export function localeInfo(code: string): LocaleInfo {
  return LOCALES.find((l) => l.code === code) ?? LOCALES[0];
}

/** Text direction of a locale. */
export function dirOf(code: string): "ltr" | "rtl" {
  return localeInfo(code).dir;
}

/** The active locale (a shipped code). Change it through `applyLocale` (lib/i18nLoad.ts), which loads its catalog first. */
export const locale = signal<string>(SOURCE_LOCALE);
/** Bumped when a catalog arrives, so text rendered before it re-renders. */
const loaded = signal(0);
const catalogs = new Map<string, Record<string, string>>();

/** Install a locale's merged catalog (`{ "ns.key": "text" }`). */
export function setCatalog(code: string, messages: Record<string, string>): void {
  catalogs.set(code, messages);
  loaded.update((n) => n + 1);
}

export function hasCatalog(code: string): boolean {
  return catalogs.has(code);
}

const DEV = !!(import.meta as { env?: { DEV?: boolean } }).env?.DEV;
const warned = new Set<string>();

function lookup(key: string): string | undefined {
  loaded();
  return catalogs.get(locale())?.[key] ?? catalogs.get(SOURCE_LOCALE)?.[key];
}

/** Translated text of `key` (active locale → en → the key itself; dev builds warn once per missing key). */
export function t(key: string, params?: Params): string {
  const msg = lookup(key);
  if (msg === undefined) {
    if (DEV && catalogs.has(SOURCE_LOCALE) && !warned.has(key)) {
      warned.add(key);
      console.warn(`[i18n] missing key "${key}" (add it to src/locales/en/${key.split(".")[0]}.json)`);
    }
    return key;
  }
  return formatMessage(msg, params, locale());
}

/** Whether `key` exists (active locale or en). */
export function hasKey(key: string): boolean {
  return lookup(key) !== undefined;
}

/** `t(key)` when the key exists, else `fallback` (e.g. a hub message key with its English text). */
export function tOr(key: string | undefined, fallback: string, params?: Params): string {
  return key && hasKey(key) ? t(key, params) : fallback;
}

/** Message keys the hub sends next to English fields: `{ "<field>": "<key>", params: {…} }` (namespace `hub`). */
export interface HubI18n {
  params?: Params;
  [field: string]: string | Params | undefined;
}

/** A hub-generated text in the reader's language: `obj.i18n[field]` as `hub.<key>`, else the English `obj[field]`. */
export function hubText(obj: object & { i18n?: HubI18n | null }, field: string): string {
  const english = String((obj as Record<string, unknown>)[field] ?? "");
  const key = obj.i18n?.[field];
  return typeof key === "string" ? tOr(`hub.${key}`, english, obj.i18n?.params) : english;
}

// ---------------------------------------------------------------- ICU subset

/** Formatters for `{x, <type>}` beyond `number` (lib/format.ts registers date / time / datetime / ago). */
const formatters = new Map<string, (v: unknown, loc: string) => string>();
export function registerFormatter(type: string, fn: (v: unknown, loc: string) => string): void {
  formatters.set(type, fn);
}

const pluralRules = new Map<string, Intl.PluralRules>();
/** Plural rules region where the catalog's variant differs from the CLDR default (`pt` = Brazil, which counts 0 as "one"). */
const PLURAL_LOCALE: Record<string, string> = { pt: "pt-PT" };
/** CLDR plural category of `n` in `loc` ("one", "few", "many", …). */
export function pluralCategory(n: number, loc: string = locale()): Intl.LDMLPluralRule {
  let r = pluralRules.get(loc);
  if (!r) {
    r = new Intl.PluralRules(PLURAL_LOCALE[loc] ?? loc);
    pluralRules.set(loc, r);
  }
  return r.select(n);
}

const numberFormats = new Map<string, Intl.NumberFormat>();
function num(n: number, loc: string): string {
  let f = numberFormats.get(loc);
  if (!f) {
    f = new Intl.NumberFormat(loc, { maximumFractionDigits: 2 });
    numberFormats.set(loc, f);
  }
  return f.format(n);
}

function plain(v: unknown, loc: string): string {
  if (v === null || v === undefined) return "";
  if (typeof v === "number") return num(v, loc);
  return String(v);
}

/** Index of the `}` closing the `{` at `open` (end of text when unbalanced). */
function closing(s: string, open: number): number {
  let depth = 0;
  for (let i = open; i < s.length; i++) {
    if (s[i] === "{") depth++;
    else if (s[i] === "}" && --depth === 0) return i;
  }
  return s.length - 1;
}

/** `sel {body} sel {body}` → [selector, body][]. */
function options(s: string): [string, string][] {
  const out: [string, string][] = [];
  let i = 0;
  while (i < s.length) {
    while (i < s.length && /\s/.test(s[i])) i++;
    const start = i;
    while (i < s.length && s[i] !== "{" && !/\s/.test(s[i])) i++;
    const sel = s.slice(start, i);
    while (i < s.length && s[i] !== "{") i++;
    if (i >= s.length) break;
    const end = closing(s, i);
    out.push([sel, s.slice(i + 1, end)]);
    i = end + 1;
  }
  return out;
}

function arg(body: string, params: Params | undefined, loc: string, hash: string | undefined): string {
  const c1 = body.indexOf(",");
  const name = (c1 < 0 ? body : body.slice(0, c1)).trim();
  const v = params?.[name];
  if (c1 < 0) return plain(v, loc);
  const c2 = body.indexOf(",", c1 + 1);
  const type = (c2 < 0 ? body.slice(c1 + 1) : body.slice(c1 + 1, c2)).trim();
  if (type === "plural" || type === "select") {
    const opts = options(c2 < 0 ? "" : body.slice(c2 + 1));
    let pick: string | undefined;
    if (type === "plural") {
      const n = Number(v);
      pick = opts.find(([s]) => s === `=${n}`)?.[1] ?? opts.find(([s]) => s === pluralCategory(n, loc))?.[1] ?? opts.find(([s]) => s === "other")?.[1];
      return pick === undefined ? "" : render(pick, params, loc, Number.isFinite(n) ? num(n, loc) : "");
    }
    const key = String(v ?? "");
    pick = opts.find(([s]) => s === key)?.[1] ?? opts.find(([s]) => s === "other")?.[1];
    return pick === undefined ? "" : render(pick, params, loc, hash);
  }
  if (type === "number") return typeof v === "number" ? num(v, loc) : plain(v, loc);
  const f = formatters.get(type);
  return f ? f(v, loc) : plain(v, loc);
}

function render(s: string, params: Params | undefined, loc: string, hash: string | undefined): string {
  let out = "";
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (c === "{") {
      const end = closing(s, i);
      out += arg(s.slice(i + 1, end), params, loc, hash);
      i = end;
    } else if (c === "#" && hash !== undefined) out += hash;
    else out += c;
  }
  return out;
}

/** Fill an ICU-subset template (see the module header). Missing params render empty. */
export function formatMessage(template: string, params: Params | undefined, loc: string = locale()): string {
  return template.includes("{") ? render(template, params, loc, undefined) : template;
}

/** Placeholder names of a template (top level and nested), for catalog checks. */
export function placeholders(template: string): string[] {
  const names = new Set<string>();
  const walk = (s: string) => {
    for (let i = 0; i < s.length; i++) {
      if (s[i] !== "{") continue;
      const end = closing(s, i);
      const body = s.slice(i + 1, end);
      const c1 = body.indexOf(",");
      names.add((c1 < 0 ? body : body.slice(0, c1)).trim());
      const c2 = c1 < 0 ? -1 : body.indexOf(",", c1 + 1);
      if (c2 >= 0) for (const [, b] of options(body.slice(c2 + 1))) walk(b);
      i = end;
    }
  };
  walk(template);
  return [...names].sort();
}
