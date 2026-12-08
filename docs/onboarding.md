# First-run setup interview

Goal (pillar 1): first boot → first running automation in under 10 minutes, no AI provider needed.

## Flow
- Owner account (`POST /api/onboarding`) → Home shows the interview in the composer's place; the house builds itself above it.
- Steps: floors (1–4) → rooms per floor (chips + free text "2 bedrooms, pantry") → heating (boiler / heat pump / electric / district / not sure) → emitters (radiators / underfloor / mixed; water heating only) → devices → ideas → summary.
- Each house answer rebuilds + saves the plan (`house/layout.rs`), creates areas per room (floor set), deletes areas the interview made whose room went away. Floor being asked about is shown in 3D.
- Devices: unassigned devices whose name names a room (whole words; "Bedroom 4 …" never lands in "Bedroom") → one tap assigns area + places the primary entity (light/climate before sensors). Hub-internal platforms skipped. Discovered-but-not-added devices listed with "Add them" (Integrations); nothing is configured automatically.
- Ideas: `learning.retrain` + device templates (motion → light, window → heating pause, leak → valve …), top 3, accepted ones become automations (`learning.accept_suggestion`). Summary shows minutes to the first automation (the pillar metric).
- "I have a floor plan instead" → import; once a plan is saved the interview continues at heating. "Skip setup" ends it; the house built so far stays.

## Rules
- Starts on its own only when there is no house plan (`ALFRED_DEMO=0` installs). Existing hubs: `onboarding.restart` (keeps the plan, starts at heating). A restarted interview never rebuilds a plan it did not make.
- State: kv `onboarding/interview`. Answers serialized (one lock).
- Same steps for the assistant / MCP: services `onboarding.get`, `.answer {choice|choices|text}`, `.back`, `.skip {all}`, `.restart` (exposed as tools automatically). Ideas only with the user's OK.
- REST: `docs/api.md` → `/api/onboarding/interview`.
