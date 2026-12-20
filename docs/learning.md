# Learning engine

On-hub, lightweight (Raspberry Pi 2) learning of household context + automation suggestions. No UI; everything reaches the user through the assistant / MCP via `learning.*` services. Code: `crates/alfred/src/learning/`.

## What is learned

| Entity | Meaning | How |
|---|---|---|
| `binary_sensor.learned_<area>_occupied` | someone in the room | decaying evidence per area; motion = weight 1, other sensors (door, light, media, switch) weighted by learned co-occurrence with motion; hold time = 1.25 × p90 of in-session motion gaps; media playing / motion on = continuous evidence; one person home → exclusive (freshest room wins); asleep → bedroom |
| `sensor.learned_house_state` | home / away / sleeping / waking / evening | presence (or door + 30 min silence), 20 min quiet inside the learned sleep window → sleeping, first activity burst near usual wake → waking (45 min), home after 18:00 → evening |
| `sensor.learned_next_wake/leave/return/bedtime` | next expected time (timestamp) | median per day type (workday / weekend auto-clustered by 2-means over weekday activity + presence profiles); confidence = frequency × consistency |
| `binary_sensor.learned_unusual_activity` | activity while away or asleep | burst while everyone away ≥ 10 min; ≥ 4 events outside the bedroom in 10 min while asleep in a quarter-hour that is normally quiet (< 20 %) |
| `binary_sensor.learned_device_anomaly` | device behaving oddly | stuck motion (on > 5 × p99, ≥ 4 h), frozen numeric sensor (> 30 × usual interval, ≥ 6 h), silent motion sensor (48 h), power duty cycle off baseline (fridge), battery draining > 2 × baseline |
| `sensor.learned_<area>_dark_threshold` + `binary_sensor.learned_<area>_dark` | "dark enough" lux | lux at manual light switch-ons (positives) vs motion with lights left off (negatives); best 1-D split, bounded reservoirs |
| `sensor.learned_<area>_humidity_threshold` + `binary_sensor.learned_<area>_too_humid` | "too humid" % | humidity at manual fan switch-ons vs readings with fan off ≥ 30 min |

- Every learned entity has attributes `confidence`, `explanation`, `learned_from`, `last_trained`, `learned: true`
- Usable as normal entities in triggers/conditions; sugar: `condition: learned, state: sleeping, min_confidence: 0.7` (default entity `sensor.learned_house_state`)
- New anomalies → persistent notification "Alfred noticed: …" (once per 24 h per anomaly)

## Suggestions

- Pattern mining (nightly): trigger events (motion, doors, presence, media, synthetic "house empty") followed within 2 min (15 min for house empty) by a **manual** action; support ≥ 6, ≥ 5 days, lift ≥ 3, confidence ≥ 0.5 + feedback bias; best hour window → `time` condition; same trigger + service merged
- Manual = user context (app/API/assistant) or physical (no context); automation-caused = automation run context, its descendants, or entity targeted by an automation service call ≤ 5 s before
- Device templates (no history): motion + light per room (`homeassistant/motion_light.yaml`, wait = learned hold time), TRV + window, leak + valve, door + alarm, appliance-done (power plug named washer/dryer/dishwasher), daily low-battery report (`alfred/low_battery_notify.yaml`)
- Energy: lights left on while everyone away (≥ 3 days) → off when everyone leaves; standby load ≥ 8 W at night with a switchable plug on the same device → off at 01:00 when sleeping/away
- Each: `{id, title, why, confidence, automation, blueprint, evidence}`; drafts validated against the automation model (blueprints instantiated) before they are stored
- States: new / accepted / dismissed / snoozed. Dismiss → similar (shared trigger + action entity) suppressed, kind bias +0.05; accept → bias −0.02
- Accepted automations watched: user reverses its effect within 60 s ≥ 3 times and ≥ 30 % of runs → confidence lowered, `attention` text, surfaced in `pending_summary`
- Already-automated pairs (an existing automation references both entities) never suggested

## Services (all return responses; picked up by assistant + MCP)

- `learning.pending_summary` — call at conversation start: house state, anomalies, needs-adjusting, top 3 suggestions with ids
- `learning.get_suggestions {state, limit, include_draft}`
- `learning.accept_suggestion {id, alias}` — admin; only after explicit user yes
- `learning.dismiss_suggestion {id, snooze_days}`
- `learning.explain_entity {entity_id}` — why a learned entity says what it says (factors, routines, weights)
- `learning.routines`, `learning.anomalies`, `learning.retrain` (returns cpu_ms, memory_bytes …)
- `learning.settings {exclude_entities, add_exclude_entities, exclude_areas, add_exclude_areas, enabled, suggestions, notify_anomalies, history_days, nightly_at}` — admin for changes
- `learning.reset {confirm: true}` — admin; deletes journal, models, suggestions, feedback
- `automation.explain {automation_id}` (+ alias `learning.explain_automation`) — plain-language triggers/conditions/actions, recent runs from traces, why it did/didn't act, conditions re-checked now
- Assistant `<home_data>` gets a bounded, escaped `learned` block (house state, occupied rooms, next expected events, anomaly titles, top suggestion ids) via `learning::home_data_summary`; only with `share_overview` on or a model at home (docs/ai-privacy.md)

## Footprint

- Own journal (recorder has no cause info, keeps 10 days): 16 B/event in memory, 13 B on disk (hourly kv chunks `learning/j/<hour>`), cap 300k events (≈ 4.8 MB), 14–60 days (default 45)
- Numeric sensors rate-limited (≥ 10 min or significant change)
- O(1)-ish work per state change; publish tick 30 s; journal flush 5 min
- Nightly batch (default 03:30) on `spawn_blocking`, streams the journal in 8k-event chunks under short locks, yields between chunks; reports thread CPU time
- Models in kv: `learning/model`, `learning/suggestions`, `learning/feedback`, `learning/dict`, `learning/settings`
- First start: bootstraps from recorder history (origin inferred: actuator changes ≤ 3 s after an automation fired = automation)

## Privacy

- Everything stays on the hub; nothing is sent anywhere except the summaries included when the user's own configured AI provider is called
- Excluding an entity/area stops recording and deletes its journaled events; `learning.reset` wipes all learned data
- Limitation: nested script calls from automations under a user context may be classified as manual

## Tests

- `learning/sim.rs`: 60-day two-person household (workday/weekend, vacation week, TV, showers, fridge, automation-driven porch light, noise, injected night activity, stuck sensors, failing fridge, draining battery)
- `learning/tests.rs`: accuracy vs ground truth, routines ±15 min, suggestions + suppression, anomalies, threshold convergence, drafts validate + run in the engine, hub services / cause classification / privacy
