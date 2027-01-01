# Custom dashboard cards

Home Assistant style custom cards: a JavaScript module defines a web component; a dashboard card `type: custom:<element-name>` shows it.

## Security model

- A module runs in the app page with the **viewing user's session**: reads all they can see, calls services as them. Same as HA. Upload or enable only code you trust.
- Owner-only: upload, replace, enable, delete (`Owner` extractor; a module runs in every viewer's session, the owner's included, so admins cannot add one); fresh password / code for upload and every change (on / off included), at home too, never with a phone token; every change in the access log (`security_settings`).
- UI asks before adding / replacing / enabling, with the warning above.
- Hub-served only: modules come from `/api/dashboard_resources/…` on the hub itself. No external URLs (the UI refuses anything else).
- Loaded only after sign-in, only when a dashboard shows a `custom:` card or the card picker opens.
- Skipped (nothing loads, cards show why):
  - hub in safe mode (`ALFRED_SAFE_MODE=1` or after repeated crashes; files also 404),
  - owner switch off: Settings › System › Dashboard resources › "Load custom cards",
  - page opened with `?safe=1` (query or hash route, e.g. `http://hub:8123/?safe=1#/`): recover from a card that breaks the UI.
- Served files: `Content-Type: text/javascript; charset=utf-8`, `X-Content-Type-Options: nosniff`, `Cross-Origin-Resource-Policy: same-origin`, `ETag`; `Cache-Control: public, max-age=31536000, immutable` under the versioned URL (`?v=<hash>`), else `no-cache`. No auth (module scripts can't send a Bearer header); disabled resources 404.
- The hub's Content-Security-Policy (`script-src 'self' blob:`, docs/security.md › HTTP headers) allows these modules since the hub serves them; scripts from other origins are blocked.
- Permissions stay server-side: `hass.states` only holds what the hub sends this user; `callService` / `callWS` go through the normal API.

## Resources

- Settings › System › Dashboard resources (owner only: modules run in every viewer's session, the owner's included): upload `.js` / `.mjs` (≤ 1 MiB), turn on / off, replace, delete; shows source, size and whether each loaded in this window (with the error when it failed).
- Stored as `<config>/www/cards/<id>.js` (in backups); metadata in storage `dashboard_resources/list`, switch + plugin toggles in `dashboard_resources/settings`.
- Plugins: `cards = ["cards/my-card.js"]` in `plugin.toml` (paths under the plugin's `cards/` folder, `.js` / `.mjs`). Listed as `plugin-<id>-<n>`, **off until the owner turns them on**. Every file under `cards/` is served while one is on, so relative imports work; symlinks out of `cards/` 404.
- API: docs/api.md "Dashboards".

## Card contract (HA compatible subset)

- `customElements.define("my-card", MyCard)`; dashboard card `{ "type": "custom:my-card", …options }`.
- Element name: lowercase, starts with a letter, holds a hyphen (checked by `PUT /api/dashboards/:id` and `save_dashboard`).
- Host: waits for `customElements.whenDefined(tag)` (10 s timeout → error card), creates the element, calls `setConfig(config)` with a copy of the whole card (`type`, `title`, `visibility` included), sets `hass`, then updates `hass` on changes (throttled to ≤ 4/s, shared by all cards).
- `setConfig` throws → error card with the message; other cards unaffected.
- Layout: full row width, like other non-grid cards. `getCardSize()` / `getGridOptions()` are not used yet.
- Card picker: `window.customCards.push({ type, name, description, preview? })` lists the card under "Custom card" (name + description). Picking one applies `static getStubConfig(hass)` (only missing keys). Options: the card editor's JSON tab. `getConfigElement()` is not used yet.

## `hass` subset

| Field | Notes |
| --- | --- |
| `states` | `{entity_id: State}` the user may see (same objects as the app's store: compare by reference) |
| `entities` | registry entries of those entities: `entity_id, name, icon, area_id, device_id, platform, hidden, labels` |
| `devices` | devices of those entities (admins: all) |
| `areas` | `{area_id, name, icon, floor_id}` of those entities / devices (admins: all) |
| `user` | `{id, name, is_admin, is_owner}` |
| `language`, `locale` | UI language; `locale.language` + HA's `"language"` defaults |
| `themes.darkMode` | dark theme on |
| `config` | `{components (domains present), version: "", unit_system: {}}` |
| `callService(domain, service, data?, target?)` | `target` merged into data; POST `/api/services/…`; rejects (and toasts) on refusal |
| `callWS({type, …})` | WebSocket command as the user |
| `formatEntityState(stateObj, state?)` | state in the user's language, unit included |
| `localize()` | returns `""` (no HA translation keys) |
| `hassUrl(path)` | absolute hub URL |

Not provided: `connection` (event subscriptions), `callApi`, `fetchWithAuth`, themes beyond `darkMode`.

## Minimal example

```js
// my-card.js — upload in Settings › System › Dashboard resources
class MyCard extends HTMLElement {
  setConfig(config) {
    if (!config.entity) throw new Error("entity is required");
    this.config = config;
  }
  set hass(hass) {
    const st = hass.states[this.config.entity];
    if (!this.root) {
      this.root = this.attachShadow({ mode: "open" });
      this.root.innerHTML = `<style>button{font:inherit;padding:1rem;border-radius:1rem;width:100%}</style><button></button>`;
      this.root.querySelector("button").onclick = () =>
        hass.callService("homeassistant", "toggle", {}, { entity_id: this.config.entity });
    }
    this._hass = hass;
    this.root.querySelector("button").textContent = st
      ? `${this.config.title ?? st.attributes.friendly_name ?? st.entity_id}: ${hass.formatEntityState(st)}`
      : `${this.config.entity} unavailable`;
  }
  static getStubConfig(hass) {
    return { entity: Object.keys(hass.states).find((id) => id.startsWith("light.")) ?? "" };
  }
}
customElements.define("my-card", MyCard);
window.customCards = window.customCards || [];
window.customCards.push({ type: "my-card", name: "My card", description: "Shows an entity; tap toggles it." });
```

Dashboard card: `{ "type": "custom:my-card", "entity": "light.kitchen" }`.

## Code

- Hub: `crates/alfred/src/api/resources.rs` (API + serving), `crates/alfred/src/core/dashboards.rs` (card checks), plugin manifest `cards`.
- UI: `ui/src/lib/hass.ts` (adapter, unit tested), `ui/src/lib/customCards.ts` (loader, hass feed, mount), `ui/src/components/dashboard/CustomCard.tsx` (host), `CardModal.tsx` (picker), `ui/src/components/DashboardResourcesPanel.tsx` (settings).
