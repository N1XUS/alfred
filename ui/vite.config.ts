import { defineConfig } from "vite";
import tailwindcss from "@tailwindcss/vite";
import { rivet } from "@rivetjs/compiler/vite";
import { alfredI18n } from "./scripts/i18n-catalogs.mjs";
import { alfredPrecompress } from "./scripts/precompress.mjs";

// Client-rendered SPA (no SSR): the Rust hub serves dist/ as static files, at `/` or behind the relay at `/h/<hub_id>/`.
// `base: "./"` keeps every asset URL relative so the same build works under any path prefix; routing is hash based.
// Dev proxy target: the hub's main port (8124 is the Cloudflare tunnel origin, see docs/cloudflare-tunnel.md).
const hub = process.env.ALFRED_HUB ?? "http://127.0.0.1:8123";
const proxy = { "/api": { target: hub, ws: true, changeOrigin: true } };

export default defineConfig({
  base: "./",
  // UI strings: runtime catalogs, one gzip asset per locale (scripts/i18n-catalogs.mjs, docs/i18n.md) — one JS bundle
  // for all languages. Rivet's `locales` only trims cdk/aria string tables; others load lazily from their own chunk.
  // Text assets also get `.br` + `.gz` siblings (scripts/precompress.mjs); the hub embeds only those.
  plugins: [alfredI18n(), rivet({ locales: ["en-US"] }), tailwindcss(), alfredPrecompress()],
  build: { outDir: "dist", emptyOutDir: true, target: "es2022", chunkSizeWarningLimit: 900 },
  server: { proxy },
  preview: { proxy, port: 5173 },
});
