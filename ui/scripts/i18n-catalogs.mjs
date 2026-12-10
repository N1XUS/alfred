// Language catalogs (docs/i18n.md): read `src/locales/<locale>/<namespace>.json` (flat keys inside a
// namespace) and merge them per locale into `{ "<namespace>.<key>": "text" }`. Used by the Vite plugin
// (build: one gzip-only asset per locale, `assets/i18n-<locale>-<hash>.json.gz`; the hub serves it
// as `….json`) and by `npm run i18n:check`. No dependencies beyond Node.
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import { gzipSync } from "node:zlib";

export const SOURCE = "en";

/** Locale folders under `dir` (every built-in language). */
export function localesIn(dir) {
  return readdirSync(dir)
    .filter((d) => statSync(join(dir, d)).isDirectory())
    .sort((a, b) => (a === SOURCE ? -1 : b === SOURCE ? 1 : a.localeCompare(b)));
}

/** `{ namespace: { key: text } }` of one locale (file per namespace). Throws on invalid JSON / non-string values. */
export function readLocale(dir, locale) {
  const out = {};
  const base = join(dir, locale);
  if (!existsSync(base)) return out;
  for (const f of readdirSync(base).filter((f) => f.endsWith(".json")).sort()) {
    const ns = f.slice(0, -5);
    const file = join(base, f);
    let data;
    try {
      data = JSON.parse(readFileSync(file, "utf8"));
    } catch (e) {
      throw new Error(`${file}: invalid JSON (${e.message})`);
    }
    if (!data || typeof data !== "object" || Array.isArray(data)) throw new Error(`${file}: must be a flat object of strings`);
    for (const [k, v] of Object.entries(data)) if (typeof v !== "string") throw new Error(`${file}: "${k}" must be a string`);
    out[ns] = data;
  }
  return out;
}

/** Merged `{ "ns.key": text }` of one locale (empty strings dropped: they fall back to en). */
export function mergedLocale(dir, locale) {
  const merged = {};
  for (const [ns, data] of Object.entries(readLocale(dir, locale))) {
    for (const [k, v] of Object.entries(data)) if (v !== "") merged[`${ns}.${k}`] = v;
  }
  return merged;
}

/** Share of en keys a locale translates (0–1). */
export function completeness(en, cat) {
  const keys = Object.keys(en);
  return keys.length ? keys.filter((k) => k in cat).length / keys.length : 1;
}

const VIRTUAL = "virtual:alfred-i18n";
const RESOLVED = "\0" + VIRTUAL;
const DEV_PREFIX = "/@alfred-i18n/";

/** Vite plugin: `import manifest from "virtual:alfred-i18n"` → `{ [locale]: { url, complete } }`. */
export function alfredI18n(opts = {}) {
  let command = "build";
  let dir = "";
  return {
    name: "alfred-i18n",
    configResolved(c) {
      command = c.command;
      dir = resolve(c.root, opts.dir ?? "src/locales");
    },
    resolveId(id) {
      return id === VIRTUAL ? RESOLVED : undefined;
    },
    load(id) {
      if (id !== RESOLVED) return undefined;
      const manifest = {};
      const en = mergedLocale(dir, SOURCE);
      for (const loc of localesIn(dir)) {
        for (const f of readdirSync(join(dir, loc))) this.addWatchFile?.(join(dir, loc, f));
        const cat = loc === SOURCE ? en : mergedLocale(dir, loc);
        const complete = Math.round(completeness(en, cat) * 1000) / 1000;
        if (command === "build") {
          const json = JSON.stringify(cat);
          const hash = createHash("sha256").update(json).digest("hex").slice(0, 10);
          const fileName = `assets/i18n-${loc}-${hash}.json`;
          this.emitFile({ type: "asset", fileName: `${fileName}.gz`, source: gzipSync(json, { level: 9 }) });
          manifest[loc] = { url: `./${fileName}`, complete };
        } else {
          manifest[loc] = { url: `${DEV_PREFIX}${loc}.json`, complete };
        }
      }
      return `export default ${JSON.stringify(manifest)};`;
    },
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const m = req.url && new RegExp(`^${DEV_PREFIX}([\\w-]+)\\.json`).exec(req.url);
        if (!m) return next();
        try {
          res.setHeader("content-type", "application/json");
          res.end(JSON.stringify(mergedLocale(dir, m[1])));
        } catch (e) {
          res.statusCode = 500;
          res.end(String(e));
        }
      });
      server.watcher.add(dir);
      server.watcher.on("change", (f) => {
        if (!f.startsWith(dir)) return;
        const mod = server.moduleGraph.getModuleById(RESOLVED);
        if (mod) server.moduleGraph.invalidateModule(mod);
        server.ws.send({ type: "full-reload" });
      });
    },
  };
}
