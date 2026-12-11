# Themes, accent color, light / dark

## What people pick

- Settings › General › Appearance: Theme (select + light / dark preview chips), Accent (theme's own, 8 swatches, custom picker), Mode (System / Light / Dark), "Use on this device only".
- Account menu (sidebar): Light / Dark / System shortcut, same storage rules.
- Applied instantly, no reload. Saved to the account (hub) unless "this device only" is on.

## Precedence

- Field by field: this-device override > user (`user.appearance` on the hub) > hub default > built-in (`default` theme, theme's own accent, light).
- "This device only" on: copies what is in effect to `localStorage["appearance-device"]` (complete: theme, accent, mode); later picks stay on the device. Off: removes it, the account's choice applies again.
- Legacy per-device `localStorage["theme"]` ("dark" / "system") read as a device override of the mode.
- Guests (guest links, kiosk dashboards, `guest` role): hub default only; device / user choices ignored, controls disabled.
- Unknown theme id (custom theme deleted) → stock look; accent / mode still apply.
- Pure resolution: `ui/src/lib/appearance.ts` (`resolveAppearance`, `themeVars`); browser side `ui/src/lib/theme.ts`.

## Accent shades

- Accent stored as `#rrggbb`; `""` = theme's own accent (explicit, stops the fall-through); absent = next level.
- Derived per mode (`ui/src/lib/color.ts`, OKLCH, pure, unit tested):
  - light: white text on the accent; accent darkened (same hue, chroma kept within sRGB) until text on it and accent-colored text on background / surface / surface-secondary reach WCAG AA 4.5:1
  - dark: dark tinted text on the accent; accent lightened likewise
  - `accent-soft-foreground` / `link`: AA on the soft (15 %) accent fill too
- Contrast is measured against the active theme's own `surface` / `background` / `surface-secondary` (falls back to the stock values); judged on the written `#rrggbb` so rounding cannot drop below AA.
- Sets `--accent`, `--accent-foreground`, `--focus`, `--accent-soft-foreground`, `--link`; hover / soft fills follow via the library's `color-mix(var(--accent) …)`.
- Curated: rust (stock clay, `oklch(0.555 0.135 42)` = `#b2532b`), blue, teal, green, amber, rose, violet, graphite.

## Themes

- A theme = CSS variable overrides for light and dark (names without `--`). Like HA `frontend: themes:`.
- Built-in: `default` (stock, no overrides), `high_contrast` (black / white, strong borders, blue / yellow accent), `nord` (Nord palette).
- Custom: admins, Settings › General › Hub themes (JSON editor) or `PUT /api/themes/custom` (JSON or YAML). Stored in hub storage (`frontend_themes`), max 32.

```yaml
Ocean:
  light:
    accent: "#0066cc"
    surface: "#f5faff"
    --radius: 10px     # leading -- optional
  dark:
    accent: oklch(0.75 0.12 230)
```

- Validation (`crates/alfred/src/themes.rs`), every error reported, one per line:
  - name: 1–40 chars, letters / digits / space `_ - .`, not a built-in id
  - allow-listed variables only. Colors: `accent accent-foreground focus link background foreground surface surface-foreground surface-secondary(-foreground) surface-tertiary(-foreground) overlay(-foreground) default(-foreground) segment(-foreground) field-background field-foreground field-placeholder field-border muted border separator scrollbar success(-foreground) warning(-foreground) danger(-foreground) shell-sidebar home-heat home-cool home-warn`. Lengths: `radius field-radius border-width`
  - colors: `#hex` (3/4/6/8), `rgb() rgba() hsl() hsla() hwb() lab() lch() oklab() oklch()` with numeric / `%` / angle / `none` arguments, or a letters-only color name
  - lengths: non-negative number + `px rem em %` (or none)
  - refused outright: `url(`, `expression`, `javascript:`, `var(`, `@`, `/*`, `\`, `;`, `{`, `}`, `<`, `>`, quotes, `!`; values > 64 chars; unknown keys besides `light` / `dark`
- Removing the theme that is the hub default resets the default theme (accent / mode kept).
- Applied with CSSOM (`style.setProperty` on `<html>`), never a `<style>` element: CSP-safe.

## Hub default

- Admins: Settings › General › Hub themes (theme, accent, mode) or `PUT /api/themes/default`. Validated: known theme, `#rrggbb` / `""` accent, mode enum.
- Seen by guests and anyone without a choice.

## No flash on load

- `ui/src/lib/theme.ts` caches the resolved variables of both modes + mode in `localStorage["appearance-cache"]`.
- `public/theme-init.js` (a file, not inline: strict CSP needs no hash; in the service worker shell) applies the class / color-scheme / variables before first paint.
- Until `GET /api/themes` answers (sign-in screen, offline) the cache stays in force.
- Themes loaded once per signed-in user; another admin's change shows after reload.

## API

- `GET /api/themes` (any signed-in session) → `{ themes: [{ id, builtin, light, dark }], default, custom }`
- `PUT /api/themes/default` (admin) `{ theme?, accent?, mode? }`
- `PUT /api/themes/custom` (admin) JSON object or JSON / YAML text
- `PATCH /api/auth/me` `{ appearance: { theme?, accent?, mode? } | null }`; `language` / `appearance` absent = unchanged
- AI / MCP: no tool (not worth one).

## Tests

- Rust: `themes::tests` (colors / lengths, injection refused, JSON + YAML, built-ins self-validate, appearance), `api::tests::themes` (admin-only, every error listed, default reset, per-user storage, language untouched).
- UI: `src/lib/color.test.ts` (OKLCH round trips, WCAG ratios, AA shades for every curated + hostile color), `src/lib/appearance.test.ts` (precedence, guests, theme variables).
