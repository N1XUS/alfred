# Setup journey ("Next step")

Goal: after onboarding Alfred stays proactive without nagging — one suggestion at a time, finished where it is shown, known to the assistant too.

## Steps (order = suggestion order; `crates/alfred/src/journey.rs`)
- `done` derived from hub state on every read, never from clicks: finishing a step in Settings, by the assistant or the API counts.

| id | Done when | Who |
|---|---|---|
| `house` | a house plan is stored (`house/plan`: interview, import or editor) | admins |
| `home_location` | core config location not the unconfirmed placeholder and not 0,0 (`journey::location_set`) | admins |
| `zones` | ≥ 1 zone besides home (`integrations::zone::list`) | admins |
| `ai` | provider configured and the last check of the saved settings did not fail (`Assistant::setup_ok`): check = model listing with exactly the saved settings (Test / Settings › Assistant) or an answered chat; new provider / URL / key = untested; a failed chat never counts as failed (may be offline) | admins |
| `secure_connection` | the client says its page is secure (`GET /api/journey?secure=1`, UI sends `window.isSecureContext`), or the hub serves no HTTPS (`tls::current()` none: nothing to switch to) | admins |
| `phone` | the user has ≥ 1 paired phone (`mobile/devices/*` with their `user_id`) | admins, members |

- Restricted users, guests: nothing.

## Per-user memory (`journey/users/<user_id>`)
- `steps.<id>`: `snoozed_until` ("Not now" = 3 days), `dismissed` ("Don't suggest this"; `restore` undoes).
- `last_shown_step`, `last_shown_at`: the step last surfaced keeps showing while open; a *different* step only on a new local day (hub time zone). Snoozing / finishing the shown step → next one tomorrow.
- Only `GET /api/journey` records a step as shown; the assistant's read does not.

## Surfaces
- Home (`ui/src/components/home/NextStep.tsx`): one glass card above the composer (never a modal), hidden while a card / answer sheet / the interview is open. Short why, primary action, "Not now", "Don't suggest this" in the ⋯ menu. Primary action opens a sheet with the existing pieces:
  - `house`: starts the setup interview (or the floor-plan import).
  - `home_location`: `LocateButton` + lat/lon → `PATCH /api/config` (same fields as Settings › General).
  - `zones`: the Settings › Zones map and list (`ZonesSection compact`: no street-map / address-search settings) in the sheet.
  - `ai`: compact provider / key / Test / Save (`AiStep` in `ui/src/components/SetupSheet.tsx`, same `/api/ai/*` calls as Settings › Assistant; the key is never shown back or logged).
  - `phone`: the pairing QR flow of Settings › Phones (`AddPhone bare`, exported from `ui/src/pages/settings/Phones.tsx`).
  - `secure_connection`: the first-run secure step (`SecureTrust`: download the hub's certificate, per-device trust steps, check it is trusted, then open Home on the HTTPS address from `/api/tls/status`); "Not now" closes it.
- Chat: reply hint `{kind: "setup", step}` (docs/mcp.md "UI hints") renders a card with the same sheet. Hub emits `step: "ai"` on the offline "didn't understand" reply when no provider is set and the caller is an admin (members keep the text pointer only).
- Assistant: on the first turn of a conversation the system prompt gets one line naming the user's next step (not `secure_connection`, which only the browser can judge) and asks to mention it at most once, briefly. Read-only, no new tool, no change to what the assistant may do.
