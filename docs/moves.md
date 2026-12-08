# Smart moves

One log of what Alfred did at a better time on its own, with what each move saved. Code: `crates/alfred/src/moves.rs`.

## Model

- `Move {domain, subject, from, to, text, saved:[Amount]}`; `Amount {value, unit, money}`.
  - `domain`: feature ("heating", "ev"; later "irrigation", "mower").
  - `text`: the why, one sentence.
  - `saved`: per unit, own units allowed ("€", "L", "min"); `money: true` for currency.
- Storage `moves/log`, 8 days.
- Re-reports merge: same domain + subject, overlapping time (touching = separate) → one entry; end only moves later, each saving only grows (a replan that sees the block cut at "now" never shrinks it).

## Producing a move

- `moves::record(hub, Move)` / `record_all(hub, &[Move], now)` (stores only on change).
- Post when the move starts, with the saving priced then; re-posting the same move is cheap and safe.
- Saving = vs what would have happened without Alfred (thermostats, charging on plug-in, watering on schedule).

## Producers

- Heating (`docs/heating.md` → Saving per decision): started planner decisions, money in the tariff currency.
- Smart EV charging (`crates/alfred/src/smart_charge.rs`):
  - Any charger with a charging switch + status sensor (go-e, Easee).
  - Plug-in (status turns connected: charging, waiting_for_car, awaiting_start, awaiting_authorization) → cheapest `hours` window before next `ready_by`. Hold (switch off) only if it starts ≥ 10 min later and is ≥ 1 ct/kWh cheaper than charging now.
  - Window start → switch on, move logged: `power_kw × hours × (price now − window price)`.
  - Unplugged while held → switch back on, no move. Switched on by hand while held (after 3 min) → hold dropped, no move. Hub restart with car plugged in → no new hold.
  - Prices: `price_entity`, else the only price sensor (Nord Pool, Tibber, Octopus, ENTSO-E), else the heating tariff.
  - Services: `smart_charge.get`; admin-only `smart_charge.set {switch, ready_by?, hours?, power_kw?, enabled?, status?, name?, price_entity?}` (status default `sensor.<name>_status`), `smart_charge.remove {switch}`. Context ids `smart_charge:…`.
  - UI: Energy page "Smart charging" panel: per charger on/off, ready by, hours, power, remove, plan line; admin picks a `switch.*_charging` with a `sensor.*_status` to add.
  - Defaults: ready by 07:00, 3 h, 11 kW.

- Rain Bird irrigation (`crates/alfred/src/integrations/rainbird.rs`):
  - Daily at `skip_check_at` (05:00): hourly forecast (`weather.get_forecasts`, `weather_entity` or first weather entity) ≥ `skip_rain_mm` (5 mm, 0 = off) in next 24 h and no rain delay set → 1-day rain delay, move (domain `irrigation`) with `litres_per_day` L and € (`water_price` per m³), when set.
  - Once per day; a delay set by someone else is left alone.

## Reading

- `moves.list {hours?, domain?}` (assistant, MCP; read-only), `GET /api/moves`.
- Brief: `moves` + evening "Best move: …" (`docs/brief.md`).

## Not yet

- Mower (no integration yet). Irrigation saving uses the configured litres per watering day, not the controller's programs.
- EV saving uses configured kW × hours, not the metered session energy.
- Totals per week / 30 days / year: `docs/savings.md`.
