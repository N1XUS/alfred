# Savings report

What Alfred saved per week / 30 days / year, and tips for saving more. Code: `crates/alfred/src/savings.rs`. UI: Energy page "Savings" panel (`ui/src/components/energy/Savings.tsx`).

## Ledger

- Every 10 min the current local day → kv `savings/days` (kept 400 days):
  - heating: today's kWh, cost, `baseline` (plain thermostat holding every room at its target, from the heating runtime), per room cost + running means of target and outdoor temperature. Folded only when heating's `today.date` = the ledger day (no cross-midnight bleed).
  - smart moves of the day (`docs/moves.md`) summed per domain: count + amounts per unit.
- Starts empty: "Tracking since …" until the period is covered.

## Report

- Money saved = heating (baseline − cost, ≥ 0) + money of every other feature's moves. Heating moves only counted (already inside the heating saving).
- `{period, from, to, days_tracked, tracked_since, money, unit, saved[], text, by_domain:[{domain, label, money, saved, count, text}], days:[{date, money, has_data, heating_cost, heating_baseline}], tips[], tips_monthly}`.
- UI: total + other units (L), per-feature rows, bar chart per day (per month for a year; hidden while nothing saved).

## Tips

- Room 1° cooler (`setpoint:<zone>`): last 14 finished days, ≥ 3 days with data; heat loss ∝ inside − outside → saving ≈ daily cost × 30 / (target − outdoor). Skipped when the difference < 3° or < 0.5/month. Top 2. Action: ask Alfred ("Lower the target in X by 1°").
- Smart charging (`ev:<switch>`): `switch.*_charging` with `sensor.*_status` not in smart charging; next 24 h prices (`smart_charge::price_slots`): (average − cheapest 3 h) × 11 kW × 3 h × 20 charges/month. Action: `smart_charge.set {switch}` (admin).
- Energy automations from learning (`idea:<id>`, kind energy, state new): no estimate. Action: `learning.accept_suggestion {id}` (admin).
- AI tips (`ai:<hash>`, `crate::savings::analyze`): admin presses "Find more with AI" (`savings.analyze`) → compact JSON summary to the configured AI provider (Settings → AI; a local model works too): 30 days of heating cost vs plain thermostat, per-room cost / target / outdoor means, other features' savings, tariff, grid kWh per hour of day and per tracked device (14 days), biggest power draws now (name + W), chargers, 7-day weather forecast (low / high, rain, wind, condition; daily or hourly folded into days), and the rule tips (not to repeat). No people, presence or addresses. Answer: ≤ 5 `{title, why, monthly|null, ask}`; malformed entries dropped. Kept in kv `savings/ai`, re-run weekly once asked. Action: ask Alfred (`ask`). Marked with a sparkle.
- Dismiss: hidden 30 days (kv `savings/dismissed`).

## Waste

- Code: `crates/alfred/src/savings/waste.rs`. Every 2 min: what wastes energy right now:
  - `window`: heated room still drawing power with its window open;
  - `overshoot`: room still heating > 0.5° above its comfort band;
  - `away_heat`: rooms heating while nobody home and heating not in away mode (one subject `heating`);
  - `away_device`: switch `on` with ≥ 15 W on a power sensor of the same device, nobody home. Skipped: heating emitters, smart-charging / `*_charging` switches, names with fridge, freezer, router, modem, nas, server, aquarium, pump, alarm, camera, boiler, heat pump, charger;
  - `away_light` / `night_light`: light on while nobody home / house sleeping; power from a same-device sensor, else 10 W (estimated).
- Nobody home = `sensor.learned_house_state` `away`, or every `person.*` `not_home`; sleeping = learned `sleeping`.
- Episode `{kind, subject, name, start, end, kwh, money, unit, estimated}` priced at heating's current price (else energy `price_per_kwh`). < 10 min dropped; sampling gap > 15 min ends it. kv `savings/waste`, kept 60 days.
- Report `waste: {kwh, money, unit, count, by_kind:[{kind, label, kwh, money, count}], recent:[≤ 8 {kind, label, name, start, end, kwh, money, estimated, ongoing}]}` for the period.
- Offer (tip `waste:<kind>:<subject>`, kind `waste`): same waste on ≥ 3 local days of the last 14; monthly = 14-day money × 30/14. Nothing switched off by itself:
  - lights / devices: "Add rule" → admin `savings.add_rule {id}` saves automation `waste_<kind>_<subject>`: trigger learned house state → `away` / `sleeping` for 10 min (else every person → `not_home`, condition all `not_home`), action `switch.turn_off` / `light.turn_off`. Offer hidden afterwards (`rules` in the ledger).
  - `away_heat`: heating's auto-away off → "Turn on away mode" (`heating.set_automation_enabled auto_away`); else ask Alfred.
  - `window`, `overshoot`: ask Alfred (fix is in the heating setup).
- UI: "Wasted …" block under the savings (per kind + last episodes, "now" while ongoing). Sunday evening brief: "About X went to waste, mostly …" when ≥ 0.5.

## Electricity price (shared tariff)

- One tariff for heating, smart charging, the savings report and the energy cost: heating config `tariff` (`heating.get_tariff` / admin `heating.set_tariff`), set even without heating rooms.
- UI: Energy settings dialog, collapsible "Electricity price" section (first) + "Meters": "One price" or "Cheaper hours" (standard price + periods `from–to at price`, wrap past midnight; empty prices refused). Periods may overlap: the narrowest one covering an hour sets its price (03:00–04:00 at 0.10 inside 23:00–05:00 at 0.15 → 0.10 from 03 to 04; `tariff::tou_price`). A price sensor set up through Alfred shows as "Price sensor" and is kept unless replaced. Currency code → unit (`EUR` → `€/kWh`).
- Energy cost with cheaper hours: hourly grid import × price of that local hour (`energy::tou_cost`); else `price_per_kwh` (= standard price).
- Smart charging / savings EV tip use this tariff when no price sensor exists, also without heating rooms (unless the default flat price).

## Access

- Services: `savings.report {period: week|month|year}` (read, also `ai:{at}`), `savings.dismiss_tip {id, days?}`, admin-only `savings.analyze`, `savings.add_rule {id}`. AI tool calls on `savings` are not announced in the brief.
- `GET /api/savings?period=` (any signed-in user).
- Evening summary on Sundays: "This week Alfred saved …" + biggest tip ≥ 1/month (`docs/brief.md`).

## Not yet

- Heating/DHW split, solar self-use, tariff comparison tips.
- AI estimates are the model's arithmetic on the summary, not checked against a simulation.
- Estimates use rules of thumb (indoor–outdoor ratio, 20 charges/month), not a simulation of the house.
