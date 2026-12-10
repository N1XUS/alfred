#!/usr/bin/env node
// `npm run i18n:check` (also part of `npm test`): catalog and extraction checks (docs/i18n.md).
//
// Errors (exit 1):
//   - invalid catalog JSON / non-string values
//   - keys in a translation that en does not have ("extra")
//   - placeholders of a translation that differ from en's (ICU args: {name}, {n, plural, …} …)
//   - t("ns.key") / tOr("ns.key") literals in src/ whose key is missing from en
//   - hard-coded UI strings in files marked `// i18n: strict` (JSX text; label/title/placeholder/aria-label/…
//     string props; toast.*("…"); `label: "…"`-style object props)
// Warnings (shown, exit 0): untranslated keys per locale, en keys no code uses.
//
// Flags: --all (lint every .tsx/.ts for hard-coded strings and list them), --quiet (summary only), --strict (warnings fail).
import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { localesIn, readLocale, SOURCE } from "./i18n-catalogs.mjs";

const UI = join(dirname(fileURLToPath(import.meta.url)), "..");
const SRC = join(UI, "src");
const LOCALES = join(SRC, "locales");
const RUST = join(UI, "..", "crates");
const args = new Set(process.argv.slice(2));
const quiet = args.has("--quiet");

const errors = [];
const warnings = [];
const err = (m) => errors.push(m);
const warn = (m) => warnings.push(m);

// ---------------------------------------------------------------- placeholders (same parser as lib/i18n.ts)

function closing(s, open) {
  let depth = 0;
  for (let i = open; i < s.length; i++) {
    if (s[i] === "{") depth++;
    else if (s[i] === "}" && --depth === 0) return i;
  }
  return -1;
}
function options(s) {
  const out = [];
  let i = 0;
  while (i < s.length) {
    while (i < s.length && /\s/.test(s[i])) i++;
    const start = i;
    while (i < s.length && s[i] !== "{" && !/\s/.test(s[i])) i++;
    const sel = s.slice(start, i);
    while (i < s.length && s[i] !== "{") i++;
    if (i >= s.length) break;
    const end = closing(s, i);
    if (end < 0) throw new Error("unbalanced braces");
    out.push([sel, s.slice(i + 1, end)]);
    i = end + 1;
  }
  return out;
}
/** Sorted "name" / "name:type" list; throws on unbalanced braces. */
function placeholders(t) {
  const names = new Set();
  const walk = (s) => {
    for (let i = 0; i < s.length; i++) {
      if (s[i] === "}") throw new Error("unbalanced braces");
      if (s[i] !== "{") continue;
      const end = closing(s, i);
      if (end < 0) throw new Error("unbalanced braces");
      const body = s.slice(i + 1, end);
      const parts = body.split(",");
      const name = parts[0].trim();
      const type = (parts[1] ?? "").trim();
      names.add(type && type !== "plural" && type !== "select" ? `${name}:${type}` : name);
      if (type === "plural" || type === "select") {
        const c2 = body.indexOf(",", body.indexOf(",") + 1);
        for (const [, b] of options(body.slice(c2 + 1))) walk(b);
      }
      i = end;
    }
  };
  walk(t);
  return [...names].sort();
}

// ---------------------------------------------------------------- catalogs

const locales = localesIn(LOCALES);
const cats = {};
for (const loc of locales) {
  try {
    cats[loc] = readLocale(LOCALES, loc);
  } catch (e) {
    err(e.message);
    cats[loc] = {};
  }
}
const en = cats[SOURCE] ?? {};
const enFlat = new Map();
for (const [ns, data] of Object.entries(en)) {
  for (const [k, v] of Object.entries(data)) {
    enFlat.set(`${ns}.${k}`, v);
    try {
      placeholders(v);
    } catch (e) {
      err(`en/${ns}.json "${k}": ${e.message}`);
    }
  }
}

const coverage = [];
for (const loc of locales.filter((l) => l !== SOURCE)) {
  let missing = 0;
  let done = 0;
  for (const [ns, data] of Object.entries(cats[loc])) {
    if (!en[ns]) {
      err(`${loc}/${ns}.json: namespace ${ns} has no en/${ns}.json`);
      continue;
    }
    for (const [k, v] of Object.entries(data)) {
      if (!(k in en[ns])) {
        err(`${loc}/${ns}.json: extra key "${k}" (not in en)`);
        continue;
      }
      if (v === "") continue;
      try {
        const a = placeholders(en[ns][k]).join(",");
        const b = placeholders(v).join(",");
        if (a !== b) err(`${loc}/${ns}.json "${k}": placeholders {${b}} ≠ en {${a}}`);
      } catch (e) {
        err(`${loc}/${ns}.json "${k}": ${e.message}`);
      }
    }
  }
  for (const [ns, data] of Object.entries(en)) {
    for (const k of Object.keys(data)) {
      if (cats[loc][ns]?.[k]) done++;
      else missing++;
    }
  }
  coverage.push({ loc, done, missing });
}

// ---------------------------------------------------------------- source scan

function walk(dir, out = []) {
  for (const f of readdirSync(dir)) {
    const p = join(dir, f);
    if (f === "node_modules" || f === "locales" || f.startsWith(".")) continue;
    if (statSync(p).isDirectory()) walk(p, out);
    else if (/\.(tsx?|mts)$/.test(f) && !/\.test\.ts$/.test(f) && !f.endsWith(".d.ts")) out.push(p);
  }
  return out;
}
const files = walk(SRC);

/** Literal strings anywhere in the source (used-key detection) + template prefixes `ns.x.${`. */
const literals = new Set();
const prefixes = new Set();
const T_FUNCS = new Set(["t", "tOr"]);
const UI_PROPS = new Set(["label", "title", "placeholder", "aria-label", "aria-description", "alt", "description", "hint", "subtitle", "heading", "emptyText", "confirmLabel", "cancelLabel", "tooltip", "message", "text", "caption"]);
const OBJ_PROPS = new Set(["label", "title", "hint", "description", "placeholder", "subtitle", "heading", "confirmLabel", "cancelLabel", "tooltip", "empty"]);
const TOAST = /^(toast\.(success|danger|warning|info|show)|attempt|confirmDialog|confirm)$/;

/** Technical strings the lint never flags. */
const ALLOW = [
  /^[^\p{L}]*$/u, // no letters: "–", "·", "%", "°C"
  /^(Alfred|Home Assistant|MQTT|Zigbee|Z-Wave|Matter|HomeKit|Wi-Fi|Bluetooth|OAuth|ESPHome|Tuya|Hue|Sonos|Plex|JSON|YAML|API|URL|HTTPS?|PIN|ID|IP|MAC|UTC|kWh|W|V|A|°C|°F|AI|MCP|SSE|QR|TOTP|ESC|Esc|Enter|Tab|Ctrl|⌘K|Ctrl K|K)$/,
  /^[a-z0-9_]+\.[a-z0-9_]+$/, // entity / service ids
  /^(https?:|mailto:|#\/|\.\/|\/)/, // links
  /^[\w-]+\.(svg|png|jpg|json|js|css|tsx?)$/,
  /^[a-z][a-z0-9-]*$/, // css-ish tokens, ids, slots ("close", "sm", "ghost")
];
const allowed = (s) => ALLOW.some((r) => r.test(s.trim()));
const hardcoded = []; // { file, line, text, strict }

function lineOf(sf, pos) {
  return sf.getLineAndCharacterOfPosition(pos).line + 1;
}

for (const file of files) {
  const text = readFileSync(file, "utf8");
  const rel = relative(UI, file);
  const strict = /\/\/\s*i18n:\s*strict\b/.test(text);
  const lint = strict || args.has("--all");
  const lines = text.split("\n");
  const ignored = (line) => /i18n-ignore/.test(lines[line - 1] ?? "") || /i18n-ignore/.test(lines[line - 2] ?? "");
  const sf = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, file.endsWith("x") ? ts.ScriptKind.TSX : ts.ScriptKind.TS);
  const flag = (node, s) => {
    const line = lineOf(sf, node.getStart(sf));
    if (!allowed(s) && !ignored(line)) hardcoded.push({ file: rel, line, text: s.trim().slice(0, 70), strict });
  };
  const visit = (node) => {
    if (ts.isStringLiteralLike(node)) literals.add(node.text);
    if (ts.isTemplateExpression(node)) prefixes.add(node.head.text);
    if (ts.isCallExpression(node)) {
      const callee = node.expression.getText(sf);
      const a0 = node.arguments[0];
      if (T_FUNCS.has(callee) && a0 && ts.isStringLiteralLike(a0) && !enFlat.has(a0.text) && /^[a-z][\w-]*\.[\w.-]+$/.test(a0.text) && !(callee === "tOr")) {
        err(`${rel}:${lineOf(sf, a0.getStart(sf))}: t("${a0.text}") — key missing from en catalogs`);
      }
      if (lint && TOAST.test(callee)) for (const a of node.arguments) if (ts.isStringLiteralLike(a)) flag(a, a.text);
    }
    if (lint) {
      if (ts.isJsxText(node) && /\p{L}/u.test(node.text)) flag(node, node.text.replace(/\s+/g, " "));
      // {cond ? "Open" : "Closed"}, {a || "None"} as a child: literals reaching the output.
      if (ts.isJsxExpression(node) && node.expression && !ts.isJsxAttribute(node.parent)) {
        const reach = (e) => {
          if (ts.isStringLiteralLike(e)) {
            if (/\p{L}/u.test(e.text)) flag(e, e.text);
          } else if (ts.isConditionalExpression(e)) {
            reach(e.whenTrue);
            reach(e.whenFalse);
          } else if (ts.isParenthesizedExpression(e)) reach(e.expression);
          else if (ts.isBinaryExpression(e) && [ts.SyntaxKind.BarBarToken, ts.SyntaxKind.QuestionQuestionToken, ts.SyntaxKind.AmpersandAmpersandToken].includes(e.operatorToken.kind)) reach(e.right);
        };
        reach(node.expression);
      }
      if (ts.isJsxAttribute(node) && UI_PROPS.has(node.name.getText(sf)) && node.initializer) {
        const init = node.initializer;
        if (ts.isStringLiteral(init)) flag(init, init.text);
        else if (ts.isJsxExpression(init) && init.expression && ts.isStringLiteralLike(init.expression)) flag(init.expression, init.expression.text);
      }
      if (ts.isPropertyAssignment(node) && OBJ_PROPS.has(node.name.getText(sf).replace(/["']/g, "")) && ts.isStringLiteralLike(node.initializer) && /\p{L}/u.test(node.initializer.text)) {
        flag(node.initializer, node.initializer.text);
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
}

// Hub keys are used by Rust (`Msg::new("…")`, fix labels): any string literal in crates/.
const rustLiterals = new Set();
(function rust(dir) {
  let entries = [];
  try {
    entries = readdirSync(dir);
  } catch {
    return;
  }
  for (const f of entries) {
    const p = join(dir, f);
    if (f === "target") continue;
    if (statSync(p).isDirectory()) rust(p);
    else if (f.endsWith(".rs")) for (const m of readFileSync(p, "utf8").matchAll(/"([a-z][\w.]+)"/g)) rustLiterals.add(m[1]);
  }
})(RUST);

const unused = [];
for (const key of enFlat.keys()) {
  const used = literals.has(key) || [...prefixes].some((p) => p && key.startsWith(p)) || (key.startsWith("hub.") && (rustLiterals.has(key.slice(4)) || [...prefixes].some((p) => p.startsWith("hub.") && key.startsWith(p))));
  if (!used) unused.push(key);
}
if (unused.length) warn(`${unused.length} en key(s) no code uses:\n    ${unused.join("\n    ")}`);

const strictHits = hardcoded.filter((h) => h.strict);
for (const h of strictHits) err(`${h.file}:${h.line}: hard-coded UI string "${h.text}" (use t(); technical? add // i18n-ignore)`);

// ---------------------------------------------------------------- report

const strictFiles = files.filter((f) => /\/\/\s*i18n:\s*strict\b/.test(readFileSync(f, "utf8"))).length;
console.log(`i18n: ${enFlat.size} en keys in ${Object.keys(en).length} namespaces, ${locales.length} locales; ${strictFiles}/${files.length} source files strict`);
for (const c of coverage) {
  const pct = enFlat.size ? Math.round((c.done / enFlat.size) * 100) : 100;
  if (!quiet) console.log(`  ${c.loc.padEnd(6)} ${String(pct).padStart(3)}%  ${c.missing} untranslated`);
}
if (args.has("--all")) {
  const byFile = new Map();
  for (const h of hardcoded) byFile.set(h.file, (byFile.get(h.file) ?? 0) + 1);
  console.log(`\nhard-coded strings (not yet extracted): ${hardcoded.length} in ${byFile.size} files`);
  for (const [f, n] of [...byFile].sort((a, b) => b[1] - a[1])) console.log(`  ${String(n).padStart(4)}  ${f}`);
}
if (!quiet) for (const w of warnings) console.log(`warning: ${w}`);
for (const e of errors) console.error(`error: ${e}`);
const fail = errors.length > 0 || (args.has("--strict") && warnings.length > 0);
console.log(fail ? `i18n check failed: ${errors.length} error(s)` : "i18n check passed");
process.exit(fail ? 1 : 0);
