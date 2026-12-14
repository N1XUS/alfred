# Web UI navigation and "Add device"

Code: `ui/src/lib/nav.ts` (model), `ui/src/lib/routes.ts` (redirects, role filter; tests `routes.test.ts`), `ui/src/components/Shell.tsx` (sidebar), `ui/src/pages/index.tsx` (pages, crumbs), `ui/src/pages/settings/sections.ts`, `ui/src/components/AddDevice.tsx`.

## Information architecture

```
New chat                       (chat users)
Home            #/             house; "Views" menu top start → Dashboard #/overview, Heating #/heating,
                               Media #/media, Calendar #/calendar, Map #/map (+ Energy for admins until it has meters)
Rooms ▸         house rooms → #/?room=<id> (no plan: areas → #/entities?area=); folded when > 6
Automations ▸   Automations #/automations, Scripts & scenes #/scripts, Blueprints #/blueprints (admin)
Energy          #/energy, shown once any meter is picked (GET /api/energy/config)
Devices ▸       Integrations #/integrations (admin, discovery badge), Entities #/entities, Zigbee, Bluetooth,
                Wi-Fi sensing, Developer tools (admin); members: one "Devices" link → Entities
Activity        #/logbook (Logbook tab), #/logbook/history (History tab)
Recent chats    (chat users)
Settings        #/settings/<section>; Assistant = AI model (admins) + MCP apps / agent tokens (everyone)
```

- Members: Home, Rooms, Automations ▸ (no Blueprints), Energy (if any), Devices (Entities), Activity, Settings; no Add device.
- Crumbs: only real parent pages, all links: Home views → "Home"; automation editor → "Automations"; Z-Wave / Matter panels → "Integrations". Sidebar groups are not pages → no crumb.
- Dashboard / Heating stay their own routes (no page changes); Home links to them; the sidebar marks Home current on them.

## Old URLs (redirect, query kept, `legacyRedirect`)

- `#/history` → `#/logbook/history`
- `#/ai-mcp` → `#/settings/assistant`
- `#/settings/ai[/<panel>]` → `#/settings/assistant[/<panel>]`
- All other URLs unchanged (`#/overview`, `#/heating`, `#/zigbee`, …); hub repair links untouched.

## Search (⌘K)

- Pages grouped by nav group (`pageGroups`); Energy always listed; "logbook", "history", "dashboard" still match.
- Settings sections from `sections.ts` (Assistant hint lists AI / MCP).
- Command "Add device" (admins).

## Add device (admins)

- Entry points: Home (+ chip, top start), Integrations ("Add device" button, replaced "Add integration"), ⌘K command.
- One dialog, three sections, no new hub API:
  - Found on your network: `GET /api/discovery` (+ Scan), first 4 then "Show all"; tap → `#/integrations?configure=<discovery_id>` → existing pre-filled form / config flow.
  - Pair a radio: only radios that are set up — Zigbee2MQTT configured → `#/zigbee?pair=1` (permit-join dialog once the bridge is online); each loaded `zwave_js` / `matter` entry → `#/zwave|matter/<entry>?add=1` (inclusion / commissioning dialog once connected). Radios not set up → `#/integrations?add=<domain>` (their setup).
  - Add by brand or service: integration picker (`IntegrationPicker`, shared with the Integrations dialog) → `#/integrations?add=<domain>`.
- Deep-link params are consumed and dropped from the URL (replace); `?add` without a domain opens the picker dialog.
