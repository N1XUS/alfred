import { defineConfig } from "vite";
import tailwindcss from "@tailwindcss/vite";
import { rivetRouter } from "@rivetjs/router/vite";

// Static marketing site: every route is prerendered to HTML at build time (node prerender.js).
export default defineConfig({
  plugins: [
    rivetRouter({
      mode: "static",
      styles: ["src/styles.css"],
      locales: ["en-US"],
      devtools: false,
    }),
    tailwindcss(),
  ],
  build: { target: "es2022" },
});
