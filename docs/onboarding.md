# First-run setup interview

Goal (pillar 1): first boot → first running automation in under 10 minutes, no AI provider needed.

## First screen (`ui/src/pages/Auth.tsx`)
- Step 1 language: 14 locales, defaults to browser language; becomes owner's language + hub language.
- Step 2 secure connection (only on a non-secure page while the hub serves HTTPS: `GET /api/onboarding` → `https_port`): recommended, skippable. CA download + per-platform trust steps (platform preselected from the user agent, `lib/secureSetup.ts`). "Continue securely" probes `https://<same host>:<port>/api/health` (`no-cors`, 6 s): fails on an untrusted cert / closed port → warning + "Open anyway"; ok → opens the same page on HTTPS. Also reachable from the location step (LocateButton's http fallback).
  - Progress hand-over: browser storage is per origin, so it rides in the URL fragment `#setup=` (never sent to the server, stripped from the address bar on arrival, `consumeSetupProgress`): step, language, name, username, home name, time zone. Never: passwords, setup code (would stay in browser history), coordinates. Left on the location step → lands on the account step (password again). Not stored on the hub: no unauthenticated write endpoint before the owner exists.
- Step 3 choice: "Set up a new home" or "Restore from a backup".
- New home: owner account (setup code when remote, name, username, password ≥ 8, confirm) → home location (name, lat/lon or "use my location", time zone prefilled from browser; "location not set" note) → `POST /api/onboarding`.
- Restore: pick archive (magic bytes checked: gzip or `ALFREDENC1`), password when encrypted, setup code when remote → `POST /api/onboarding/restore` → hub restarts → page polls health (≤ 5 min) → sign-in with an account from the backup.

## Joining with an invite
- Admin: Settings › Users › Add → invite dialog (name, role, link lifetime) → link + QR, copy; "Set a password instead" keeps the old form. Open invites listed with revoke.
- Invitee opens `…/#invite=<code>` → `ui/src/pages/InviteAccept.tsx`: home name, role, expiry; language (hub's enabled ones), username, password → signed in. Already signed-in browser: warning, accepting switches session.

## Flow
- Owner account (`POST /api/onboarding`) → Home shows the interview in the composer's place; the house builds itself above it.
- Steps: floors (1–4) → rooms per floor (chips + free text "2 bedrooms, pantry") → heating (boiler / heat pump / electric / district / not sure) → emitters (radiators / underfloor / mixed; water heating only) → devices → ideas → summary.
- Each house answer rebuilds + saves the plan (`house/layout.rs`), creates areas per room (floor set), deletes areas the interview made whose room went away. Floor being asked about is shown in 3D.
- Devices step, three parts:
  - Proposed: unassigned devices whose name names a room (whole words; "Bedroom 4 …" never lands in "Bedroom") → tick → area + placement of the primary entity (light/climate before sensors), next to (not under) the room label. Hub-internal platforms skipped.
  - By hand: the rest (`unplaced`, first 30) each get a room picker → answer `assign: [{id, room}]`; a bad room/device refuses the whole answer.
  - Found on the network: discovered, not-added items with **Add** right in the card. One tap when the discovery filled every required field (and no bindkey / plugin / existing entry); otherwise the integration's setup form (same dialog as Integrations). New devices show up in the step within seconds (view re-fetched). "Search again" = `POST /api/discovery/scan`. Nothing is added without a tap.
- Ideas: `learning.retrain` + device templates (motion → light, window → heating pause, leak → valve …), top 3, accepted ones become automations (`learning.accept_suggestion`). Summary shows minutes to the first automation (the pillar metric).
- Free-form answers (`onboarding/describe.rs`): floors question has "Or just tell me…" box; heating/emitters have "Or type it…" (view flag `can_describe`). One description fills every answer it covers (floors, rooms per floor, heating, emitters), rebuilds the house, jumps to the first open question; skipped questions go into history, so Back shows each. Card shows "Got it: 3 floors · 7 rooms · heated by a boiler · radiators".
  - Reader: AI provider first when one is set up (only the fenced description is sent, no home data; JSON checked by `Described::from_ai`, 3 tries, 45 s cap) → else / on failure the local reader (room vocabulary + counts, floor words "downstairs / first floor / upstairs / top floor" per clause, "two-storey", "flat", heating keywords). `understood.by` = `ai` | `local`.
  - A brought plan (interview started at heating): only heating/emitters taken; rooms refused with a hint.
  - Typed answers on heating/emitters via `answer {text}` map keywords too ("gas combi" → boiler).
- "I have a floor plan instead" → import; once a plan is saved the interview continues at heating. "Skip setup" ends it; the house built so far stays.

## Rules
- Starts on its own only when there is no house plan (every install without `--demo` / `ALFRED_DEMO=1`). Existing hubs: `onboarding.restart` (keeps the plan, starts at heating). A restarted interview never rebuilds a plan it did not make.
- State: kv `onboarding/interview`. Answers serialized (one lock).
- Same steps for the assistant / MCP: services `onboarding.get`, `.answer {choice|choices|text}`, `.describe {text}`, `.back`, `.skip {all}`, `.restart` (exposed as tools automatically). Ideas only with the user's OK.
- REST: `docs/api.md` → `/api/onboarding/interview`.

## Testing without real devices
- `ALFRED_DEV_DISCOVERY=<file.json>`: discovery lists these items as if found (`[{domain, unique_id, name, host, port?, options?, properties?}]`). Pair with local mock devices (e.g. a fake Shelly Gen2 on `127.0.0.1:18081`) and `mdns/ssdp/tuya = false` so nothing real shows up. Never on real installs.
- AI reader: point Settings → AI at a local OpenAI-compatible mock (`provider openai`, `base_url http://127.0.0.1:<port>/v1`) returning canned JSON; never a real key in tests.
- Empty data dir = a real first boot (demo is off by default). `--demo` / `ALFRED_DEMO=1` seeds the demo house instead (it brings a plan, so the interview does not start).
