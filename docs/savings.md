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
- Dismiss: hidden 30 days (kv `savings/dismissed`).

## Electricity price (shared tariff)

- One tariff for heating, smart charging, the savings report and the energy cost: heating config `tariff` (`heating.get_tariff` / admin `heating.set_tariff`), set even without heating rooms.
- UI: Energy settings dialog, collapsible "Electricity price" section (first) + "Meters": "One price" or "Cheaper hours" (standard price + periods `from–to at price`, wrap past midnight; empty prices refused). Periods may overlap: the narrowest one covering an hour sets its price (03:00–04:00 at 0.10 inside 23:00–05:00 at 0.15 → 0.10 from 03 to 04; `tariff::tou_price`). A price sensor set up through Alfred shows as "Price sensor" and is kept unless replaced. Currency code → unit (`EUR` → `€/kWh`).
- Energy cost with cheaper hours: hourly grid import × price of that local hour (`energy::tou_cost`); else `price_per_kwh` (= standard price).
- Smart charging / savings EV tip use this tariff when no price sensor exists, also without heating rooms (unless the default flat price).

## Access

- Services: `savings.report {period: week|month|year}` (read), `savings.dismiss_tip {id, days?}`. AI tool calls on `savings` are not announced in the brief.
- `GET /api/savings?period=` (any signed-in user).
- Evening summary on Sundays: "This week Alfred saved …" + biggest tip ≥ 1/month (`docs/brief.md`).

## Not yet

- Heating/DHW split, solar self-use, tariff comparison tips.
- Estimates use rules of thumb (indoor–outdoor ratio, 20 charges/month), not a simulation of the house.
