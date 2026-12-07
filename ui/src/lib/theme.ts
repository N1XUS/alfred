// Light / dark / system theme. The stored choice is applied before first paint by public/theme-init.js.
import { signal } from "@rivetjs/reactivity";

export type ThemeChoice = "system" | "light" | "dark";
const KEY = "theme";

function stored(): ThemeChoice {
  try {
    const v = localStorage.getItem(KEY);
    // Light (the white isometric house) is the default; "system" only when the user picked it.
    return v === "dark" || v === "system" ? v : "light";
  } catch {
    return "light";
  }
}

export const theme = signal<ThemeChoice>(typeof window === "undefined" ? "light" : stored());
export const resolvedTheme = signal<"light" | "dark">("light");

const media = typeof window === "undefined" ? null : matchMedia("(prefers-color-scheme: dark)");

function apply(): void {
  const choice = theme();
  const dark = choice === "dark" || (choice === "system" && !!media?.matches);
  const mode = dark ? "dark" : "light";
  resolvedTheme.set(mode);
  const html = document.documentElement;
  html.dataset.theme = mode;
  html.classList.toggle("dark", dark);
  html.classList.toggle("light", !dark);
  html.style.colorScheme = mode;
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", dark ? "#0b0d12" : "#f6f7f9");
}

export function setTheme(choice: ThemeChoice): void {
  theme.set(choice);
  try {
    if (choice === "light") localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, choice);
  } catch {
    /* ignore */
  }
  apply();
}

export function initTheme(): void {
  apply();
  media?.addEventListener("change", () => theme() === "system" && apply());
}
