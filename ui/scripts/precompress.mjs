// Build step: precompress the text assets of dist/ for the hub (crates/alfred/src/api/ui.rs).
// Every text file (js, css, html, json, svg, webmanifest, …) gets `<file>.br` (brotli q11) and `<file>.gz`
// (gzip 9) next to it. The raw file stays on disk (vite preview, `ui_dir`), but the hub's embedded build
// excludes raw text and ships only the two compressed forms: browsers get `.br` (HTTPS) or `.gz` (plain
// HTTP on the LAN: browsers only advertise br on secure origins) as is, zero CPU on the Pi; a client that
// accepts neither gets the `.gz` inflated. Gzip-only assets (i18n catalogs, `….json.gz`) get a `.br` too.
// Images are left alone (already compressed). No dependencies beyond Node.
import { readdir, readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { brotliCompress, constants, gzip, gunzip } from "node:zlib";

const br = promisify(brotliCompress);
const gz = promisify(gzip);
const gunz = promisify(gunzip);

/** Extensions served compressed. Keep in sync with the `exclude` list of `Assets` in api/ui.rs. */
export const TEXT = /\.(js|mjs|css|html|json|svg|webmanifest|txt|map|xml)$/;

async function* walk(dir) {
  for (const e of await readdir(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) yield* walk(p);
    else yield p;
  }
}

const brotli = (data) =>
  br(data, {
    params: {
      [constants.BROTLI_PARAM_QUALITY]: 11,
      [constants.BROTLI_PARAM_MODE]: constants.BROTLI_MODE_TEXT,
      [constants.BROTLI_PARAM_SIZE_HINT]: data.length,
    },
  });

/** Writes `.br` + `.gz` for every text file under `dir`; returns `{ files, raw, br, gz }` byte totals. */
export async function precompress(dir) {
  const all = [];
  for await (const f of walk(dir)) all.push(f);
  const have = new Set(all);
  const stats = { files: 0, raw: 0, br: 0, gz: 0 };
  const jobs = [];
  for (const f of all) {
    if (TEXT.test(f)) {
      jobs.push(
        (async () => {
          const data = await readFile(f);
          const [b, g] = await Promise.all([brotli(data), gz(data, { level: 9 })]);
          await Promise.all([writeFile(`${f}.br`, b), writeFile(`${f}.gz`, g)]);
          Object.assign(stats, { files: stats.files + 1, raw: stats.raw + data.length, br: stats.br + b.length, gz: stats.gz + g.length });
        })(),
      );
    } else if (f.endsWith(".gz") && TEXT.test(f.slice(0, -3)) && !have.has(f.slice(0, -3)) && !have.has(`${f.slice(0, -3)}.br`)) {
      // Gzip-only asset (language catalog): add the brotli form.
      jobs.push(
        (async () => {
          const g = await readFile(f);
          const data = await gunz(g);
          const b = await brotli(data);
          await writeFile(`${f.slice(0, -3)}.br`, b);
          Object.assign(stats, { files: stats.files + 1, raw: stats.raw + data.length, br: stats.br + b.length, gz: stats.gz + g.length });
        })(),
      );
    }
  }
  await Promise.all(jobs);
  return stats;
}

const kb = (n) => `${(n / 1024).toFixed(0)} KiB`;

/** Vite plugin: precompress the output directory after a production build (also in watch mode). */
export function alfredPrecompress() {
  let outDir = "";
  return {
    name: "alfred-precompress",
    apply: "build",
    configResolved(c) {
      outDir = resolve(c.root, c.build.outDir);
    },
    async closeBundle() {
      const s = await precompress(outDir);
      this.info?.(`precompressed ${s.files} files: ${kb(s.raw)} → br ${kb(s.br)}, gzip ${kb(s.gz)}`);
    },
  };
}

// `node scripts/precompress.mjs [dir]`: run on an existing build.
if (import.meta.url === `file://${process.argv[1]}`) {
  const s = await precompress(resolve(process.argv[2] ?? "dist"));
  console.log(`precompressed ${s.files} files: ${kb(s.raw)} → br ${kb(s.br)}, gzip ${kb(s.gz)}`);
}
