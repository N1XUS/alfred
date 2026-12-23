# Heating

Whole-house heating for any brand of hardware. Alfred learns how every room behaves and plans the heating 24 hours ahead at the lowest cost that keeps each room in its comfort band. It drives boilers, underfloor loops, radiators and TRVs, direct electric heaters, hot-water cylinders and buffer tanks.

- Module: `crates/alfred/src/integrations/heating/` (config, model, learn, planner, dhw, tariff, sim, runtime + runtime/tanks, services, demo)
- REST: `GET /api/heating`, `GET /api/heating/live`, `GET /api/heating/automations`, `GET|POST /api/heating/automations/{id}/take_control` (admin), `GET /api/heating/suggest?area_id=` (admin)
- UI: glance only. The 3D home uses `HeatingRoomCard` and `HeatingHeader`, with `HeatingTiles` as the fallback. There are no forms: configuration is done by asking Alfred.

## Ask Alfred

Examples:
- "Set up heating: gas boiler on `switch.boiler_relay`, radiators with TRVs in living room, bedroom and office."
- "The living room has an underfloor loop on `switch.floor_valve` and two TRVs; the sensor on the bookshelf is near a radiator."
- "Electricity is 0.15 €/kWh from 23:00 to 07:00, otherwise 0.35."
- "I want the bathroom floor warm at 26° from 6:00 to 7:30 on weekdays."
- "What's heating right now and what does it cost?"
- "Why is the floor on tonight?"
- "Simulate a winter week."
- "The bedroom feels like 18°." (This calibrates the room.)
- "Boost the office for 30 minutes." / "We're away until Sunday."

### Tools (`heating.*` services)

| Tool | Purpose | Who |
|---|---|---|
| `status` | Per zone: felt temperature, band, state (heating / idle / window / away / off), reason, next change, power, kWh and cost today. Also sources (stages, modulation, flow temperature), total power, cost vs baseline, tariff and mode. | anyone |
| `describe_house` | Full config JSON + text summary + learned parameters (with confidence) + templates / emitter types | anyone |
| `explain_plan` | Next N hours: why-texts, cost vs baseline, series | anyone |
| `simulate` | 1–7 days, planner vs naive thermostats. `house=current` (the learned model) or `reference`. | anyone |
| `check_plan` | Zones no room of the house plan shows (with a likely room, and whether they are demo devices), and what each plan room has | anyone |
| `suggest_mapping` | Candidate entities per role (TRVs, relays, sensors, windows, doors, external-sensor inputs, price sensors), optionally for one area | anyone (REST endpoint: admin) |
| `boost`, `cancel_boost`, `set_mode` | Quick actions: modes home / away / vacation / off, optional `hours` / `until` | anyone |
| `apply_template` | Topology template + entity mapping → full config | admin |
| `set_topology` | Replace the whole config | admin |
| `match_rooms` | Match zones to plan rooms (`matches: [{zone, room}]`): the zone takes the room's area. The response holds the data that undoes it | admin |
| `add_zone`, `update_zone`, `remove_zone`, `add_source`, `add_circuit`, `map_entities` | Incremental edits | admin |
| `set_comfort` | ideal / band / eco / precharge / floor blocks / schedule template / weekly schedule | admin |
| `get_tariff` | The shared electricity tariff (also used by the energy cost, smart charging, savings) | anyone |
| `set_tariff`, `set_settings` | Tariff and global settings | admin |
| `calibrate_felt` | "Feels like X" correction per zone | admin |
| `reset_learning`, `set_automation_enabled` | Forget learned parameters; switch smart behaviours on or off | admin |
| `pause_zone`, `resume_zone` | Hold a zone (or all) at frost protection until resumed, e.g. from your own window-contact automation | user |
| `set_schedule`, `clear_schedule` | Native targets of `climate.set_schedule` on `climate.heating_<zone>` | anyone |
| `set_dhw`, `remove_dhw` | Add / merge (by id or name) / remove a hot-water cylinder | admin |
| `set_buffer` | Add / merge the buffer tank (`null` removes it) | admin |
| `hot_water_now` | Charge one cylinder (`id`) or all now, whatever the tariff; ends when hot | anyone |

- Admin-only tools are listed in `services::ADMIN_ONLY` and enforced in three places:
  - REST / WS: declared `Access::Admin` at registration (`perm::service_access`)
  - AI agent tools: `ai/tools`
  - MCP tool listing for non-admin grants (they are hidden)
- Admin-only tools are not "sensitive": the assistant may call them for an admin without `allow_sensitive`.
- Errors are written for the AI. For example, an unknown zone lists the valid ids, and an invalid config names the field.

### Typical AI flow

1. `describe_house` returns not configured, the templates, and the questions to ask for each template.
2. `suggest_mapping` per area.
3. Confirm with the user.
4. `apply_template {template, rooms:[…], boiler…, tariff}`.
5. `explain_plan`, then tell the user what will happen tonight.

The tool-level test `ai_flow_sets_up_reference_house` performs exactly this sequence.

## Topology

Sources → circuits → zones → emitters.

- **Source**: `electric_boiler` | `gas_boiler` | `heat_pump`. `control`:
  - `relay`: one switch, the boiler's room-thermostat input.
  - `stages`: stage relays, or a select; for example an 18 kW electric boiler with 3×6 kW stages.
  - `opentherm`: a flow-temperature number plus an enable switch.
  - `ems_esp`: Buderus / Bosch through EMS-ESP; see the EMS-ESP section.
  - `climate`: the boiler exposes a thermostat.
  - Source settings:
    - `power_kw`, `efficiency` (gas) / `cop` (heat pump) → input factor
    - `min_on_min` / `min_off_min`, `pump` + `overrun_min`
    - `power_sensor`, `modulation_entity`, `burner_entity`
    - weather curve `flow = offset + slope·(target − outdoor)`, clamped to `flow_min..flow_max`
- **Hot water** (`dhw`, list; a single object is accepted): see Hot water.
- **Buffer** (`buffer`, optional): between one source and some circuits; see Buffer tank.
- **Circuit**: `underfloor` (slow slab) or `radiators`, with an optional `actuator` (zone valve or pump relay) and the zones it serves.
- **Zone**: a room, a floor, or a sub-zone (`parent`, e.g. a hall that opens into the living room). Each zone has:
  - comfort: `ideal`, `band_below`, `band_above`, `eco`, `allow_precharge`, `floor_blocks`
  - `eco_blocks` `[{days?, from, to, temperature}]`: eco temperature by time of day, e.g. 20° 09:00–17:00 and 23° 22:00–07:00 (may cross midnight; `days` = start day). Outside every block `eco` applies. Used for schedule eco periods (target ≤ `eco`), the empty-room setback and away mode.
  - a schedule `template`, or a weekly schedule through `climate.set_schedule`
  - sensors, emitters, windows, doors, `humidity_sensor`
- **Emitter**:
  - water: `trv`, `radiator`, `underfloor`, `wall_heating` (panel in a wall: radiant, τ up 60 / down 150 min; low-temperature circuit first, radiator circuit as fallback)
  - Several valves for one heated floor / wall panel (one per pipe loop): `entity_id` + `extra_valves` (`underfloor`, `wall_heating` only). Same decision for all: open and close together. One unavailable: the others still work, status line "2 of 3 valves not responding". Loops that need their own schedule → separate emitters or zones. A valve or pump shared by several rooms → circuit `actuator`. `apply_template` rooms: `floor_valves: […]`.
  - The house plan's valve links only show state; heating drives the valves in its own configuration (set through the assistant / `heating.map_entities`).
  - direct electric: `electric_screed`, `electric_mat`, `ir_panel`, `convector`, `air_conditioner`
  - Defaults per type (gain, warm-up / cool-down time constants, floor-surface rise, floor limit, radiant felt bonus, power) are in `config::TYPES`.
  - Mat power is 150 W/m² × area (default 5 m² → 0.75 kW).
  - Learned or measured power is reported as "measured"; type defaults as "estimated" (shown with ≈ in the UI).
- **Sensors** have a role:
  - `air_head` (weight 1)
  - `air_low` (0.6, −0.4°)
  - `near_radiator` (0.4, bias = 0.5 + 3·emitter charge, learned)
  - `ceiling` (0.3, +0.8°)
  - `floor_surface` (used for floor comfort and limits, not for air)
  - `min_guard: true` caps the zone estimate at guard + 0.5. Use it for a cold corner, or for several weighted sensors on one relay thermostat.

Topology templates for `apply_template`: `electric_boiler_ufh_radiators`, `gas_boiler_radiators`, `heat_pump_ufh`, `direct_electric`, `electric_mats`, `gas_boiler_buffer_ufh_dhw`, `mixed`. Each lists the questions the assistant should ask.
- Every template takes optional `dhw: [...]` (coil default source = the boiler; `element` = electric water heater, works with any template, e.g. `direct_electric` + two heaters) and `buffer: {...}`.
- `gas_boiler_buffer_ufh_dhw` requires `buffer`; its `source` defaults to the boiler, `circuits` to the underfloor circuits.

## Hot water (DHW cylinders)

- Config `dhw: [{id, name, area_id, volume_l (150), target_c (50), min_c (40), max_c (65), ready_by ["HH:MM"], priority (true), legionella {enabled, day "sun", time "18:00", temp_c 60}, max_charge_min, loss_per_h, temp_sensor, …heat}]`.
- Heat, exactly one of:
  - **Coil** from a boiler: `source`, `temp_sensor` (required), `control`:
    - `switch` (default): `entity_id` = charge pump / diverter valve; with `priority` the boiler serves only the cylinder, non-buffer circuits close, floors coast (slab / buffer heat); OT / EMS flow ≥ cylinder goal + 15.
    - `setpoint`: `entity_id` = DHW setpoint number (EMS-ESP `number.boiler_dhw_settemp`), `enable_entity` = `switch.boiler_dhw_activated` (kept on unless mode off); not charging → `min_c` (boiler keeps that on its own if Alfred stops).
  - **Element** (standalone electric water heater): `element {power_kw 2.4, entity_id relay, power_sensor?, thermostat_c?}`.
    - Heater's own thermostat stays in charge; Alfred only switches the supply relay. Never fights it: a cut is "satisfied", not a fault.
    - Temperature sensor optional; without it an energy-model estimate (element kW while drawing power, standing loss, expected draw at peaks); `estimated: true`.
    - Power sensor (Shelly 1PM / Plus Plug): relay on + ~0 W (< 50 W) after 2 min = thermostat satisfied = full; re-heat < 6 h after a cut = a draw (learned peak); cut-to-cut energy → standing loss.
    - Thermostat setting learned from the cut temperature (with a sensor), else `thermostat_c`, else 60 °C.
    - Counts against `max_power_kw`: heaters are staggered (never both 2.4 kW on under a 4 kW cap) and the space heating plans around them.
    - No priority interlock (no boiler involved).
- **Planning** (`dhw.rs`, before the space heating):
  - Jobs: ready before each usage peak, cheapest contiguous window (standing loss breaks ties toward late); `TopUp` below `min_c` at once; `Boost` = hot water now; weekly `Legionella` in the cheapest slot of its day before `time`, skipped if done < 6 days ago.
  - Peaks: `ready_by`, else learned (168-hour histogram of draws, decay 0.99/draw, believed after 10 draws; an hour with ≥ ½ of the busiest hour's draws and > 1.5), else 06:30 + 18:30.
  - Coil load → source busy (priority) in the horizon; element load → reserved kW.
- **Runtime**: switch / setpoint per plan + rules; min on/off 5 min; mode `eco` (plan) / `performance` (kept hot) / `off`; vacation mode skips peaks (legionella still runs).
- **Legionella with an element and no sensor**: relay held on until the heater's thermostat cuts. Reaches 60 °C only if the heater's own thermostat is set ≥ 60 °C.
- **Safety**:
  - Coil sensor unavailable → no charge; cylinder ≥ `max_c` → stop; setpoint capped at `max_c`.
  - Watchdog: heating longer than `max_charge_min` (default 2 × a full charge, ≥ 60 min) → pause 1 h + notification.
  - Element relay unavailable → left as is (no commands into the void).
  - Use relays that **restore ON** after power loss (Shelly: "power-on default: on"): if Alfred, the network or the relay controller fails, the heater runs on its own thermostat as before.
  - Mains wiring (2.4 kW element relays, boiler DHW terminals, diverter valves) by a qualified electrician / heating engineer; relay rated for the element current (≥ 16 A resistive).

## Buffer tank

- Config `buffer {name, area_id, top_sensor (required), bottom_sensor?, volume_l (500), max_c (80), min_useful_c (30), source, circuits ([] = all of source), charge_entity?, pump?, mixing?, loss_per_h?}`.
- `mixing {flow_sensor, actuator: number|three_point, entity_id | open_entity + close_entity, run_time_s 120, weather_curve {slope 0.4, offset 22}, min_flow_c 20, max_flow_c 45}`.
- **Model**: one mixed temperature (avg of top + bottom; top − 5 with only a top sensor); stored kWh = volume × 4.186 kJ/(kg·K) × (T − `min_useful_c`); standing loss `k·(T − 18)` learned from idle cooling (default 0.01/h).
  - Buffer circuits draw only stored heat; empty (≤ `min_useful_c`) = no heat. The source charges what the direct circuits leave, capped at `max_c`.
- **Planner**: one decision variable "charge" per step replaces the buffer circuits' variables (those run on their zones' thermostat).
  - Electric source: cold start seeds charge in cheap steps; a shift move (charge step → earlier cheaper step) lets the search move heat into the cheap window.
  - Fuel source: start penalty per burner start (gas 0.15, electric 0.02) + a started burn fills the tank (to `max_c` − 2) → few long burns.
  - Measured (debug build, 24 h / 30 min, cold start): reference house ≈ 0.85 s, demo house with buffer + 2 heaters ≈ 1.35 s (≈ 1.6×); test `planning_time_with_tanks`.
- **Runtime**: charge entity on per plan (gas: until full), off when the top sensor fails, top ≥ `max_c` − 2 or a priority coil charges; distribution `pump` only while a buffer circuit is open; mixing valve every tick:
  - number: PI-like step 1.5 %/°C/min, 0.3 °C deadband; 3-point: pulse ∝ error / (top − flow), ≤ ¼ stroke, 0.5 °C deadband.
  - Flow sensor unavailable or flow > `max_flow_c` → valve closes (screed protection).
- `sensor.heating_boiler_starts_today` counts starts (all sources); `starts_today` per source in status.

## Felt temperature, model and learning

- **Operative (felt)** = w·air + (1−w)·radiant, with w = `operative_weight` (0.5).
  - Radiant = air + 0.3·(floor − air), plus the radiant bonus of active IR panels and radiators.
  - Warm floors and IR panels feel warmer than the air reading.
- **Model per zone**: lumped air temperature with
  - loss to outdoor (`loss`/h)
  - door/window loss per open fraction (`door_loss`)
  - coupling to neighbouring or parent zones
  - each emitter as a first-order charge `x` that rises with time constant τ_up and decays with τ_down. Heat into the room = gain·x.
- **Slabs and mats**: floor surface = air + surf_rise·x, limited by `max_floor_temp` (27–29 °C for mats and screed).
- **Power cap**: optional `max_power_kw` serves direct loads first (the mat), then quantised boiler stages, so the boiler and the mat never exceed the cap together.
- **Learning** runs every 10 minutes from live data:
  - Recursive least squares (λ = 0.999) on loss, door loss and gains, with a 5×5 grid of τ multiples per emitter.
  - Sensor bias (offset + gain·x) for `near_radiator` sensors against the zone's other sensors.
  - Emitter and source power from power sensors.
  - Door-opening habits per hour.
  - Each parameter has a confidence from its covariance. Learned values replace type defaults once confidence ≥ 0.5. Values you set manually always win.
- **Calibration**: `calibrate_felt` stores a per-zone correction ("feels like 20").
- **Priors (TODO hook)**: house-model priors (room area, wall/window area → initial loss, adjacency → coupling, sensor height → role) can seed `loss`/`coupling`. `House::from_config` is the hook; the house-model agent provides these priors.

## Planner (why this algorithm)

- **Horizon and decisions**: 24 h (`horizon_h`) in 30-minute steps (`step_min`), re-planned every 15 minutes (`replan_min`) and on events.
  - Decision variables: on/off per slot for the **slow** emitters only (underfloor circuits and non-thermostatic direct emitters such as mats).
  - Thermostatic emitters (TRVs, IR, convectors) follow a policy setpoint per step:
    - In slab zones, TRVs only top up the air, just below ideal.
    - During door hold-off, TRVs park at frost.
    - Optional: eco when power is expensive; pre-heat before a cheap window ends.
- **Objective**:
  - Energy cost: electric price per step, or gas price for gas sources; input = heat × input factor.
  - Plus a comfort penalty: steep below the band minimum, mild below ideal, steep above the maximum, and the floor-target shortfall for floor-comfort blocks.
- **Hot water / buffer**: cylinders are planned first (their load / boiler priority shape the horizon); the buffer adds one charge variable and shift moves (see Buffer tank).
- **Search**: greedy local search with a warm start from the previous plan. Each iteration evaluates every single-slot flip, re-simulating from the flipped step only, and applies the best verified flips.
  - Exact dynamic programming is exponential in zones × emitters. MILP needs a solver that is too heavy for a Pi.
  - With a warm start, local search converges in a few iterations.
- **Baseline**: the same physics with naive thermostats (every emitter at ideal, slab by its own thermostat). Cost vs baseline is reported everywhere ("saved X").
- **Explanations**: every contiguous on-run becomes a decision with a why-text. Example: "Underfloor on 23:00–06:00: cheap tariff (0.15 €/kWh), charging the slab so Living Room reaches 22.1° and stays above 19.5° until 18:00".
- **Saving per decision** (`saved` on each decision, €):
  - Each step's purchase (cost, kWh) split over decision variables by heat delivered: circuit = its emitters' heat, mat = its heat, buffer = heat into the tank; denominator = all emitter heat not fed by the buffer + buffer charge.
  - Block saving = its kWh × baseline average price − its cost, ≥ 0.
  - Blocks scaled down so their sum ≤ plan saving (baseline − plan). TRV run-time summaries and hot-water charges: 0.
  - Estimate: compares price paid, not the extra heat-loss of heating early (that is in the plan total).
- **Started decisions → smart moves**: each tick posts the plan's started decisions (not the source run-time summaries) to the shared moves log (`docs/moves.md`, domain `heating`, saving as money in the tariff's currency). Skipped when the house planner is off. Today's: `GET /api/heating` → `today.decisions` (move JSON).

## Live control

The tick runs every minute, and immediately on window, door or presence changes.

- **Sensors → zone estimate**: roles, learned bias, calibration and min-guard. If all sensors fail, TRV readings are the fallback; if those fail too, the zone gets frost protection only.
- **Windows** pause the zone (frost setpoint), from any of:
  - a contact open for longer than `window_delay_s`
  - the TRV's own `window_open` flag
  - a drop of ≥ `window_drop_c` within `window_drop_min` minutes (pause for `window_hold_min`)
- **Doors** (entrance): while open, plus `door_holdoff_min` (5) after closing, TRVs do not chase the dip; afterwards they do a short air top-up.
  - Without a door contact, a door-like pulse (a 0.5–1.5° drop) triggers the same hold-off.
- **Presence**: auto-away after `away_delay_min` with nobody home (eco temperatures). Heating resumes early when `proximity_entity` reports someone within `anticipate_km`. Presence entities: `person.*` or `device_tracker.*` (router / ping trackers, docs/presence.md); `unknown` / `unavailable` counts as home.
- **Room occupancy** (per zone, docs/wifi-sensing.md): room empty for `vacant_eco_min` (20; 0 = off) during comfort time → eco of that time of day (`eco_blocks`) for the current step; back to the schedule as soon as someone is there.
  - Bedrooms (motion-only sensing can't see sleepers) take part only with an explicit `occupancy_entity` or `eco_blocks` (e.g. night eco 23° = no real setback while sleeping).
  - Entity: `occupancy_entity` (any occupancy binary_sensor, e.g. an mmWave sensor), else `binary_sensor.<area>_occupancy` from Wi-Fi sensing.
  - Auto entity skips bedrooms (`sleep_room`: motion sensing can't see someone asleep); an explicit `occupancy_entity` always applies.
  - Set via `heating.update_zone` `changes: {occupancy_entity, vacant_eco_min}`.
- **Modes**: `vacation` = frost + 3; `off` = frost only. Boost = ideal + `boost_delta` for `boost_minutes`.
- **Knob turned on a TRV**: by default (`knob_override: next_block`) the new value holds until the next schedule change. `revert` restores the plan's setpoint; `ignore` does nothing.
- **Sources**: TRV-reported demand (`hvac_action`, `pi_heating_demand`, `valve_position`) plus the planned slab and mat slots decide whether the boiler runs. Stages are quantised and protected by:
  - min on/off times
  - a burn watchdog: after `burn_watchdog_h` of continuous running, pause 10 min and notify
  - pump overrun
- **Command repeats**: identical commands deduped (switches 10 min, setpoints 1 h) only while the device agrees; device state differs (power blip, lost command) → resent, at most once a minute.
- **Shutdown**: graceful stop (≤ 5 s, best effort) switches off the boiler relays / stages, relay heaters, hot-water elements and buffer charging that heating itself turned on; climate entities keep their setpoints.
  - Crash / power loss can't do this → use device-side auto-off timers on boiler and heater relays (e.g. Shelly "auto off" ~30–60 min; Alfred re-sends "on" while it still wants heat).
- **Timing knobs** (`*_min`, `burn_watchdog_h`, `window_delay_s`, `run_time_s`) are clamped to sane ranges (≤ 7 days; 3-point run time 8–1800 s) on save and load.
- **Maintenance**: weekly valve exercise (`exercise_day` / `exercise_time`) and a daily low-battery notification (`battery_threshold`).

### External room sensor feed (per brand, Zigbee2MQTT exposes)

The emitter's `feed` setting: `auto` | `external` | `offset` | `compensate` | `none`. `auto` picks the best input the TRV's device exposes:

| Brand / model | Z2M expose | Alfred writes |
|---|---|---|
| Danfoss Ally, Popp, Hive TRV | `external_measured_room_sensor` (number, °C × 100; −8000 = off) | room × 100, refreshed every 25 min (Danfoss times out after 3 h) or on a 0.1° change |
| Sonoff TRVZB | `external_temperature_input` (with `temperature_sensor_select: external`) | room °C, on a 0.2° change |
| Aqara E1 (SRTS-A01) | `external_temperature` (with `sensor: external`) | room °C |
| Tuya / Moes / Saswell / Bosch BTH-RA / Aqara | `local_temperature_calibration` / `temperature_calibration` | offset = room − (TRV local − current calibration), 0.5° steps, ±9° |
| Anything else | — | **setpoint compensation**: PI on the TRV target (target + local bias + 0.3·error + 0.2·∫error, at most +4°) |

## Energy and cost

- **Source power**, in order of preference: its power sensor (measured); modulation % × nominal (EMS-ESP / OpenTherm); stages on × stage power (estimated). Gas and heat pumps use the input factor (1 / efficiency, 1 / COP).
- **Direct emitters**: their power sensor, else nominal power while on.
- **Per-room attribution**:
  - A source's power is split across the emitters it feeds, in proportion to valve demand (on / calling) × nominal emitter output.
  - Emitter shares are summed per zone; direct emitters count for their own zone.
  - The room's cost share = its power share × the cost rate.
  - "Measured" only when every contributing power value is measured.
- **Today's figures**:
  - kWh and cost are integrated every tick.
  - "Baseline cost" applies the current plan's baseline / planned cost ratio to the actual cost; "saved" is the difference.

- **Canonical "heating power now"**:
  - `power_w` in `GET /api/heating`, `GET /api/heating/live` and `heating.status`, also published as `sensor.heating_power` = total heating draw = Σ source input power + Σ direct electric emitters.
  - Zone and source `power_w` values are breakdowns of it.
- **Push updates**: the bus / WebSocket event `heating_updated` carries the full status whenever the plan, mode, or a zone or source state changes (see docs/api.md).

## Entities

- `climate.heating_<zone>`:
  - Attributes: felt `current_temperature`, `air_temperature`, `floor_temperature`, band, `hvac_action`, `reason`, `window_open`, `power_w`, `today_kwh`.
  - Supports `set_temperature`, `set_hvac_mode`, presets home / away / vacation / boost, and a native schedule.
- `select.heating_mode`
- `binary_sensor.heating_demand`
- `sensor.heating_power`, `sensor.heating_energy_today`, `sensor.heating_cost_today`, `sensor.heating_price` (with `level`), `sensor.heating_plan_cost`
- `water_heater.<cylinder id>`: state = mode (`eco` / `performance` / `off`); attrs `current_temperature`, `temperature`, `dhw_state` (charging / ready / idle / off), `charging`, `charge_level` 0–1, `estimated`, `next_charge`, `ready_by`, `reason`, `power_w`; services `set_operation_mode`, `turn_on` / `turn_off`, `set_temperature` (coil only; an element follows its own thermostat).
- `sensor.heating_buffer_charge` (%; attrs `kwh`, `top`, `bottom`, `charging`, `flow`, `flow_target`, `valve`)
- `sensor.heating_boiler_starts_today`

Storage keys: `heating/config`, `heating/learn` (incl. `dhw.<id>` peaks / loss / rate / thermostat, `buffer_loss`), `heating/state` (incl. DHW modes, boosts, legionella done), `heating/schedule/<zone>`.

## Getting started with a gas boiler + manual thermostat

This is the common first install: one zone, relay control, several sensors.

1. **Wiring (a qualified person)**:
   - Connect a dry-contact relay (e.g. Shelly 1 / Sonoff in dry-contact mode) **in parallel** with the existing room thermostat, on the boiler's room-thermostat terminals (OpenTherm boilers: the on/off terminals, not the OT bus).
   - Turn the old thermostat down to a low setback (e.g. 12–14 °C). If Alfred, the network or the relay fails, the old thermostat still keeps the house safe.
   - Mains wiring and boiler terminals must be connected by a qualified electrician / heating engineer.
2. Ask: "Set up heating: gas boiler on `switch.boiler_relay`, sensors living room and bedroom." Alfred applies `gas_boiler_radiators`.
   - One zone, with the living-room sensor as the reference and the bedroom as `min_guard` (it caps the estimate when the bedroom gets cold).
3. **Tariff**: "Gas costs 0.12 per kWh, boiler efficiency 90%." This sets `tariff.gas_price` and `efficiency`. A flat price is fine.
4. **Safety**:
   - With sensors unavailable, the zone goes to frost protection at `frost_temp` (7 °C).
   - The burn watchdog stops the boiler after 6 h of continuous running.
   - Boiler minimum on/off time defaults to 5 minutes.
5. **Upgrades**:
   - Add TRVs per room (`map_entities`). The boiler then runs only when a TRV calls for heat (demand-driven).
   - With an OpenTherm gateway or EMS-ESP, switch `control` to `opentherm` / `ems_esp` for flow modulation on a weather curve (`outdoor_sensor` required).

## Buderus / Bosch via EMS-ESP

- EMS-ESP publishes MQTT discovery. Typical entities:
  - `number.boiler_selflowtemp` (or `number.thermostat_hc1_…`): flow temperature
  - `switch.boiler_heatingactivated`: heating active
  - `sensor.boiler_curburnpow` / `boiler_selburnpow`: burner modulation %
  - `binary_sensor.boiler_heatingactive` / `burnergas`: burner state
  - `sensor.boiler_outdoortemp`: outdoor temperature
- Configure the source with:
  - `control: ems_esp`
  - `flow_entity` = the flow number
  - `entity_id` = the heating-activated switch
  - `modulation_entity`, `burner_entity`
  - `power_kw` = the boiler's nominal kW (e.g. 24)
  - `outdoor_sensor` = the EMS outdoor sensor
- Alfred:
  - sets the heating-activated switch on or off
  - writes the weather-curve flow temperature (offset + slope·(target − outdoor), clamped to `flow_min`..`flow_max`)
  - estimates power as modulation × nominal ÷ efficiency
- **Fallback without EMS control**: a relay on terminals **1-2-4** (the external on/off thermostat contact on most Buderus / Bosch boilers) with `control: relay`. Wiring by a qualified person.
- The assistant offers this when it sees EMS-ESP entities in `suggest_mapping` (`flow_temperature`, `modulation_sensor`, `burner_state`).

## Reference house (demo + simulation)

- **The house** = the sketched house (`sketches/house.json`): 18 kW electric boiler (3 × 6 kW stages) in the boiler room. Zone id = area id = sketch room id.
  - Floor 1 (one underfloor circuit, valve `switch.floor_1_underfloor_valve`; no mats): Living + Kitchen (`living`, 2 TRVs, garden doors, radiator-shelf + floor sensors), Corridor (`corridor`, TRV), Entrance (`entrance`, TRV, front door, sub-zone of corridor), WC (`wc`, floor only, coupled to corridor + boiler room), Boiler room (`utility`, floor only, 16°, wide band). Garage unheated, no zone.
  - Floor 2 (TRV radiators): Master bedroom (`master`), Bedroom 2 (`bed2`), Bedroom 4 (`bed4`), Secondary bathroom (`bath_sec`, TRV + assumed 5 m² / 0.75 kW mat, `bathroom` schedule: comfort mornings + evenings, floor 26° 06:00–08:00 and 19:00–21:30), Landing (`hall2`), Bathroom (`bath2`, TRV + 3.46 m² / 0.52 kW mat with power meter, floor 26° 06:00–07:30).
  - Night tariff 0.15 (23–07), otherwise 0.35 €/kWh. 18 kW house cap.
- **Demo**: the demo integration creates the sketch areas (exact ids, reused if present) and these entities: TRVs across brands (Danfoss external input on living-garden + master, Sonoff TRVZB input on living-sofa, Aqara, Moes, Tuya, Bosch; low battery on Bedroom 2). One air sensor per area, so voice questions stay unambiguous. Real-time physics with the *true* parameters (`sim::demo_truth` = `reference_truth` physics), which differ from the defaults so learning has work to do. Heating config seeded when empty (`sim::demo_house`; an already configured hub keeps its config).
  - Demo extras (`sim::demo_house`): two standalone water heaters, 60 L (boiler room, `switch.water_heater_60l`) + 80 L (secondary bathroom, `switch.water_heater_80l`), 2.4 kW each, power sensors, no temperature sensors, own thermostat 60 °C / 6 °C hysteresis, relays default ON; draws 07:00, 13:00, 20:30.
  - 300 L buffer (75 °C max, top/bottom sensors, `switch.buffer_charge_pump`) feeding the floor-1 underfloor loop through `number.floor_1_mixing_valve` + `sensor.floor_1_flow_temperature`.
  - `reference_house` (simulation / reference-week tests) is unchanged.
- **Simulation** (`heating.simulate house=reference`, test `reference_week`): a winter week from −4 to +6 °C with scripted door events. The controller learns, re-plans hourly, and is compared with naive thermostats on the same truth. It reports:
  - cost vs baseline
  - comfort violation minutes, excluding door transients (open + hold-off + 60 min recovery)
  - learned-vs-true parameter error
- **Test assertions**:
  - Night slab charging, with almost no slab energy in expensive hours.
  - Every zone ≤ 120 min below band on days 2–7 (door transients excluded).
  - Bathroom mat on at 06:00 on ≥ 5/6 days, floor > 24.5° at 06:10 every day, run starts 04:00–06:00 on ≥ 4/6 days.
  - Secondary-bathroom floor > 24.5° 30 min into every morning/evening block.
  - Radiator zones preheat up to 1 h before a comfort block.
  - Total power ≤ 18 kW when the boiler and the mat overlap.
  - The entrance TRV stays parked during door hold-off, then tops up.
  - Cost is below the baseline.
  - Learned losses are within tolerance, and the radiator-shelf sensor bias is learned.
