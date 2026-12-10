# Design: one energy planner (solar, battery, EV + heating/DHW/buffer)

> **Decision 2026-12-10:** hub stays on Raspberry Pi 2 (armv7, 32-bit, 1 GiB); no 64-bit upgrade. Plan for it.

Status: draft 2026-12-10. Roadmap: Global goals pillar 2 "Autonomy that pays", horizon Later ("solar/battery/EV planner"). No code yet.

## 1. Goal

- One plan per horizon for every flexible load/source in the house, one objective, one explanation surface.
  - Horizon 36 h (covers tomorrow once day-ahead prices land ~13:00 CET), 15-min slots (96–144 slots); shrinks to the known-price horizon + learned-price tail (§4.3).
  - Loads/sources: heating (thermal mass, existing planner), DHW cylinders + buffer (existing `dhw.rs`, `runtime/tanks.rs`), EV (departure time + target SoC / kWh), home battery (charge/discharge, cycle cost, reserve), solar (forecast; self-consume vs export vs curtail), grid (import/export price, fuse / export limit), comfort bands.
- Metric (pillar 2): honest €/month vs a plain baseline (thermostats, inverter default, charge on plug-in), computed ex-post on measured data; % days with zero manual touches.
- Non-goals (v1): multi-house, V2G/V2H, grid-service markets (aFRR), per-appliance scheduling of washers (later: "flexible appliance" = EV-like job), mobile app (deferred).

## 2. What exists today (reuse map)

| Piece | Where | Reuse |
|---|---|---|
| Thermal model per zone (air + emitter charge x, slabs, mats, felt temp), RLS learning | `heating/model.rs`, `learn.rs` | As-is; heating stays a sub-planner |
| Heating planner: 24 h / 30 min, greedy local search over on/off slots of slow emitters + buffer charge var, warm start, comfort penalty, `reserved_kw`, `max_power_kw` | `heating/planner.rs` (`optimize`, `run`, `Horizon`) | Feed it an **effective price vector** + per-slot kW budget instead of the raw tariff |
| DHW jobs (cheapest window before peaks, legionella, elements as reserved kW) | `heating/dhw.rs` | Phase 2: elements become solar sinks via effective price |
| Baseline + saving per decision + moves | `planner::describe`, `moves.rs` | Same pattern for EV / battery decisions |
| Tariff (flat / TOU / price sensor / select), `tariff::forecast` | `heating/tariff.rs`, `config::Tariff` | Extend: export price, grid fees |
| Price feeds (Nord Pool, Tibber, Octopus, ENTSO-E) → `prices::Slot {start,end,value}`, `cheapest_window` | `integrations/prices.rs` | Input as-is |
| Solar: Fronius (local), Enphase (local, IQ Battery read), SolarEdge (cloud) → shared sensors solar/grid/load/battery W, battery %, kWh totals | `integrations/solar/` | Measurement only; **no control, no forecast** |
| EV: go-e (local), Easee (cloud): status, power, session kWh, charging switch, current number, phases select | `go_e.rs`, `easee.rs` (being refactored into shared EV core) | Actuators for the EV abstraction |
| Smart charging: plug-in → cheapest `hours` window before `ready_by`, hold/resume, moves | `smart_charge.rs` | Becomes the fallback policy; planner supersedes it per charger |
| Savings ledger (heating baseline vs cost, moves by domain, tips, waste) | `savings.rs`, `savings/` | New domain `energy`; ex-post baseline |
| Energy dashboard (meters by source, self-consumed solar, TOU cost) | `energy.rs`, `ui/src/pages/Energy.tsx` | Host for glance card + timeline |
| met.no forecast (temp, cloud cover, UV; hourly) | `integrations/met.rs` | Outdoor temp for heating; cloud cover not enough for PV |
| Brief, moves log, approvals card, MCP undo | `brief.rs`, `docs/brief.md`, `mcp/` | Explanations, approvals, undo |

Key observation: heating planner already rejects MILP ("solver too heavy for a Pi") and solves a nonlinear sim (thermostats, hysteresis, stages) by local search ≈ 0.85–1.35 s debug on dev machine. The electric layer (battery, EV, grid, PV) is linear and tiny → an LP is the right tool there. Don't merge them into one MILP.

## 3. Architecture

```
            forecasts                         learned house model
  prices ─┐  PV (Open-Meteo/Forecast.Solar) ┐  base load 168h profile
  tariff ─┤  weather (met.no)               ├─ PV bias per hour/season
  limits ─┘                                 ┘  thermal model (heating/learn)
                     │
              ┌──────▼───────────────────────────────┐
              │ energy_plan::plan()   (every 15 min) │
              │  1. electric LP (battery, EV, grid,  │
              │     PV, fixed base load, heat load)  │◄─┐
              │  2. effective price per slot ────────┼─►│ heating planner
              │  3. heating/DHW/buffer local search  │  │ (existing, gets
              │     → heat load profile ─────────────┼──┘  price + kW budget)
              │  iterate ≤3, keep best total         │
              └──────┬───────────────────────────────┘
                     │ Plan {slots, decisions, why, baseline}
        ┌────────────▼─────────────┐   ┌───────────────────────────┐
        │ executor (1 min tick)    │   │ fast guard (2–5 s)        │
        │ slot intent → commands   │   │ fuse / export limit /     │
        │ battery / EV / heating   │   │ PV-surplus EV follow      │
        └────────────┬─────────────┘   └─────────────┬─────────────┘
                     └────── device adapters (battery, ev_charger, heating runtime)
```

- New module `crates/alfred/src/energy_plan/` (mod, inputs, lp, couple, exec, guard, explain, baseline, sim, services, tests). Heating keeps owning its runtime; energy_plan owns battery + EV + coupling.
- Heating unchanged when no PV/battery/EV: effective price = tariff → identical behaviour (regression test).

## 4. Model

### 4.1 Inputs (per slot t, Δt = 0.25 h)

| Input | Source | Notes |
|---|---|---|
| `p_imp[t]` import price | `prices::Slot` / tariff forecast + grid fees + VAT | Fees: new tariff field (flat or TOU) |
| `p_exp[t]` export price | **new** tariff field: fixed feed-in, or spot − fee, or 0 | Negative spot → export costs money |
| `pv[t]` kW forecast (P50, P10) | **new** solar forecast source × learned bias | §4.4 |
| `base[t]` kW non-flexible load | **new** learned 168 h profile of `load − heating − EV − battery` | Median + p80 per hour-of-week, holidays ≈ Sunday |
| outdoor °C | met.no | Heating already uses |
| Grid limit `G_imp` kW (per phase if metered), `G_exp` export limit | config (main fuse A × 230 V × phases; export cap e.g. 70 % rule / 0) | Hard |
| Battery: `E_cap`, `soc0`, `soc_min` (user reserve), `soc_max`, `P_ch`, `P_dis`, η_ch, η_dis, `c_cycle` €/kWh throughput, `grid_charge_ok`, `export_ok` | adapter state + config | c_cycle default ≈ price / (cycles × usable kWh), e.g. 6000 € / (6000 × 9 kWh) ≈ 0.11 €/kWh (user may set 0 for sunk cost) |
| EV per session: plugged, `t_dep`, `E_need` kWh (target SoC − SoC) × cap, or user kWh / learned typical session), `P_min` (6 A × phases), `P_max`, phases switchable | EV core + config | No car SoC integration yet → energy-based |
| Heating flex load | heating planner output `hz` power series | Fixed per LP pass (§4.6) |

### 4.2 Electric LP (per pass)

Variables per slot: `imp, exp ≥ 0`; `ch, dis ≥ 0`; `soc`; `ev_e ≥ 0` per EV; `curt ≥ 0` (only if inverter curtailment controllable); `short_e ≥ 0` EV shortfall at departure; `soc_end`.

Constraints:
- Balance: `pv − curt + imp + dis = base + heat + ch + Σ ev + exp`.
- `imp ≤ G_imp − guard_margin` (e.g. 10 %); `exp ≤ G_exp`.
- `soc[t+1] = soc[t] + (η_ch·ch − dis/η_dis)·Δt`; `soc_min ≤ soc ≤ soc_max`; `ch ≤ P_ch`, `dis ≤ P_dis`.
- `ch ≤ pv − curt` when `grid_charge_ok = false` (PV-only charging; linear since pv is data).
- `dis` to grid: `exp ≤ pv + dis·export_ok_flag…` → simplest: when `export_ok = false`, add `exp ≤ pv − curt` (battery never exports).
- EV: `ev[t] = 0` outside plugged window; `ev ≤ P_max`; `Σ_{t<t_dep} ev·Δt + short ≥ E_need`.
- No-sim-charge/discharge, no-sim-import/export: not enforced in LP; with η < 1 and c_cycle > 0 the optimum avoids them except at negative prices → post-processing nets them out.

Objective (min):
```
Σ_t (p_imp·imp − p_exp·exp)·Δt          energy money
+ c_cycle · Σ_t (ch + dis)·Δt/2          battery wear
+ M_ev · short                           departure guarantee (M ≈ 5 €/kWh, soft so LP stays feasible)
+ ε · Σ curt                             prefer use over curtail
− v_end · soc_end                        terminal value of stored kWh
+ heating cost + comfort penalty         from heating pass (constant inside LP)
```
- `v_end` = median import price of the learned/next-day profile × η_dis − c_cycle; prevents "dump battery at horizon end".
- Size: 144 slots × (~6 + 1/EV) ≈ 1k vars, ~600 rows, very sparse.

### 4.3 Beyond known prices
- Known prices end ~midnight (or next day after ~13:00). Tail slots: learned price profile (median by weekday × hour, last 28 days of `prices` cache) flagged `estimated`; decisions inside the tail are never committed (only the next 1–2 h are executed anyway).
- TOU/flat tariffs: fully known.

### 4.4 Solar forecast + learned correction
- Source options (all public; send only rounded coords ~1 km like met.no, tilt, azimuth, kWp — no account data):

| Source | Key | Horizon / step | Notes |
|---|---|---|---|
| Open-Meteo (`global_tilted_irradiance`, temp) | none (non-commercial) | 7–16 d, hourly; 15-min in some regions | Compute kW = GTI × kWp × PR(T); one call per array; **recommended default** |
| Forecast.Solar | none (public tier, rate-limited per IP) | today + tomorrow (more with plan), 60 min public | Simple, gives kW directly |
| Solcast hobbyist | API key, ~10 calls/day | P10/P50/P90 | Best quality + quantiles; opt-in |
| Local fallback | — | from met.no cloud cover × clear-sky model | Offline mode; low quality |
- Arrays: list `{kwp, tilt, azimuth, inverter_kw}`; default azimuth from house model north angle + roof (docs/house.md) if known.
- Learned bias: per hour-of-day × month bucket, EWMA of actual/forecast from the inverter's `solar_power` (skip clipped hours, snow). Also learns inverter clipping (`min(pv, inverter_kw)`).
- P10 when source lacks quantiles: P50 × (1 − learned spread per hour), spread = p20 of past ratios.

### 4.5 Base load ("house model" for electricity)
- `base = load − heating_power − Σ ev_power − battery_power(charge)`, from `sensor.*_load_power` or grid + solar − battery; hourly statistics (`core/statistics`) → 168-bucket median + p80, decay 4 weeks.
- Known extra: learned occupancy (`sensor.learned_house_state` away → lower), calendar "away" → scale.

### 4.6 Coupling with heating (decomposition, not one big MILP)
- Why: heating sim is nonlinear (hysteresis, stage quantisation, felt temp, TRV policy) and already solved well by local search; linearising it (RC network + binaries) = MILP with ~zones×slots binaries → too heavy for Pi 2.
- Loop (≤ 3 passes, anytime; keep the best full-cost plan):
  1. Heating pass with `price = p_imp` (pass 0) → heat kW per slot `heat[t]`.
  2. LP with `heat[t]` fixed → battery/EV/grid.
  3. Effective marginal price `π[t]` per slot:
     - LP dual of the balance row if solver exposes it;
     - else rule: exporting in t → `p_exp`; curtailing → 0; battery charging from PV and not full → battery "water value" (`v_end`-like, max of later discharge price × η − c_cycle); importing → `p_imp`; at the import limit → `p_imp + shadow` (block).
  4. Heating pass with `price = π`, kW budget `G_imp − base − ev − ch` (uses existing `reserved_kw` / `max_power_kw`), warm start from previous slots → new `heat[t]`.
  5. Re-run LP; stop when total cost change < 1 ct or 3 passes.
- Damping: `π_k = 0.5·π_k + 0.5·π_{k−1}` to avoid flip-flop (heating chasing a surplus that moves because heating uses it).
- Heating horizon: keep 30 min internally; resample π (mean) and heat (hold) between 15/30 min grids.
- DHW element / buffer: already heating-side storage; with π they shift to solar hours automatically ("hot water on sun"). Phase 3 option: move DHW elements + electric buffer into the LP as linear thermal storage (kWh tank, loss k) — cheaper and exact.

### 4.7 Solver choice (armv7, 1 GiB)

| Option | Pure Rust | MILP | Pi 2 fit | Verdict |
|---|---|---|---|---|
| `good_lp` + `microlp` (fork of minilp) | yes | yes (B&B, slow) | small binary, no C/C++ | **Primary** (LP only) |
| `good_lp` + `clarabel` (interior point) | yes | no | ok | Alternate if microlp numerics bite |
| HiGHS (`highs` crate) | no (C++) | yes, fast | cross-compile armv7 heavy, ~MBs | Only behind a feature for x86/arm64 hubs |
| CBC / lp_solve | no (C) | yes | system libs, image bloat | No |
| Own DP over SoC | yes | — | trivial | Fallback for 1 battery, no EV |
| Greedy heuristic (Predbat/evcc-style rules) | yes | — | trivial | **Safety fallback** |
- Budget on Pi 2 (release): LP ≤ 300 ms target / 1 s cap per pass; heating pass existing (measure on Pi; expect 1–3 s); whole plan ≤ 8 s, run in `spawn_blocking` at low priority, never blocks the tick; over budget → keep previous plan shifted.
- Avoid integers: EV min current (semi-continuous `0 or ≥ P_min`) handled post-LP: per session, round LP energy into whole slots at feasible power (largest LP values first), re-check fuse; battery simultaneous ch/dis netted.
- Memory: dense matrices never built; < 5 MB per solve.
- Benchmark gate: `energy_plan` bench on a real Pi 2 (qemu timing is meaningless).

### 4.8 Replan cadence
- Every 15 min (aligned to slot start) + events: price publish, PV forecast refresh (hourly), EV plug-in/out or target change, battery SoC deviation > 10 % from plan, PV actual vs forecast off by > 30 % for 30 min, heating `need_replan`, manual override, device unavailable.
- Debounce events 60 s; min 2 min between solves.
- Commit only the current slot (MPC); rest is advisory and shown in the timeline.

### 4.9 Uncertainty
- MPC + frequent replans absorb most error.
- Guarantees use pessimistic forecasts:
  - EV departure: energy that must come from grid computed with P10 PV; latest-start "must-charge" deadline = `t_dep − E_need_remaining / P_max − 30 min`; after that, charge regardless of price (guard enforces).
  - Battery evening reserve: optional `reserve_until` (e.g. keep ≥ X % for 17–21 h peak) learned from past evening deficit.
- Price uncertainty: tail = estimated (§4.3).
- Base load: p80 for fuse headroom, median for cost.
- Optional later: 3 scenarios (P10/P50/P90) with shared first-slot decision (two-stage stochastic LP, 3× size; still small).

## 5. Execution

### 5.1 Device abstractions (generic, integration plugs in)

**Battery** — new shared core `integrations::battery` (pattern like `solar::Sensors`, `prices`):
- Entities per storage: `sensor.<n>_battery_charge` (%), `sensor.<n>_battery_power` (W, + = charge), `select.<n>_battery_mode` (`auto` | `charge` | `hold` | `discharge` | `idle`), `number.<n>_battery_power_limit` (kW), `number.<n>_battery_reserve` (%).
- Adapter trait (integration implements):
  ```rust
  trait StorageControl: Send + Sync {
      fn caps(&self) -> StorageCaps;            // kWh, kW ch/dis, modes supported, timed commands?
      async fn command(&self, c: StorageCmd) -> Result<()>; // Auto | Charge{kw,until} | Hold{until} | Discharge{kw,until} | Idle{until}
      async fn read(&self) -> StorageState;     // soc, power, mode as the device sees it
  }
  ```
- `Auto` = inverter's own self-consumption = the safe default; every non-auto command carries `until` (device-side timed mode where supported; else Alfred re-asserts every tick and reverts at `until`).
- Service `battery.set_mode {entity_id, mode, power_kw?, until?}` (admin; `discharge` to grid = approval).

**EV** — the shared EV core being built by the other agent (go-e, Easee; Wallbox later). Needed surface (to agree with that agent):
- Read: status (connected/charging/…), power, session kWh, phases, current limits; optional car SoC entity.
- Write: start/stop, current A, phases 1/3.
- Planner intents: `Off`, `Charge{kw}` (→ A + phases), `Surplus{min_kw}` (fast guard follows PV surplus), `Must` (departure safety, max power within fuse).
- Per-car/charger config: `departure` (weekday times or calendar), `target` (% + capacity, or kWh), `min_soc_now` (charge to X % immediately regardless of price), `allow_grid` (solar-only mode).

**Heating** — existing runtime; energy_plan passes `price_override: Vec<f64>` + `budget_kw: Vec<f64>` into `Horizon` (two new optional fields, only API change).

### 5.2 Slot → commands
| Plan slot | Battery | EV | Heating |
|---|---|---|---|
| PV surplus, cheap later | `Auto` (self-consume) | `Surplus` | π = p_exp → slab/DHW soak up |
| Cheap grid, battery low, evening expensive | `Charge{kw}` (if `grid_charge_ok`) | `Charge` | normal |
| Expensive peak | `Auto` (discharge to house) | `Off` unless `Must` | eco where allowed |
| Battery should keep energy for later peak | `Hold` (no discharge) | — | — |
| Negative price | `Charge` from grid, curtail PV if export costs | `Charge` max | DHW/buffer on |
- Executor tick 1 min (piggyback heating tick timing); commands deduped like heating (resend only if device state differs, ≤ 1/min).

### 5.3 Safety (in order of precedence)
1. **Manual override wins**: user changes charger switch/current, inverter mode in its app, or presses "Charge now" → that device is pinned (until unplug / `until` / next day 04:00), planner treats it as fixed load, no move logged. Same pattern as heating `knob_override`.
2. **Fuse guard** (separate 2–5 s loop, runs even with planner off/crashed planner thread): grid import per phase (Shelly Pro 3EM / inverter CT / P1 meter) > limit − margin → shed in order EV current ↓ (to min, then pause) → battery grid-charge off → DHW elements off → heating told `budget_kw` (mats/boiler stages already respect `max_power_kw`). Restore with hysteresis + 60 s. No meter → static budget from plan + nameplate powers (conservative).
3. **Export limit**: export > `G_exp` → battery `Charge` from PV / EV surplus up / curtail (if supported).
4. **Battery min SoC**: Alfred never commands below user `reserve`; device-side reserve set too (`number.*_battery_reserve`) so it holds if Alfred dies.
5. **Departure guarantee**: `Must` after latest-start deadline; ignores price; cleared only by user.
6. **Device not responding**: readback after command (2 ticks); retry 1/min; after 5 min → mark unavailable, replan with that device as "uncontrolled" (battery = inverter default forecast, EV = charge on plug-in), Repairs issue + notify; never "commands into the void" (heating rule).
7. **Hub down / crash**: every command time-boxed (`until` ≤ 2 h, device timers where possible); devices fall back to vendor defaults (inverter self-consumption, charger charges on plug-in or its own schedule). Doc this as a setup requirement like Shelly auto-off for heating.
8. **Planner failure** (solver error, timeout, NaN inputs): previous plan shifted; if older than 2 h → greedy fallback (`smart_charge`-style cheapest window for EV, battery `Auto`) + Repairs warning.

## 6. Explainability and trust

- **Decision** = contiguous run of one intent per device (like heating `Decision`), each with:
  - `why` (one sentence, numbers): "Car charging 01:00–04:15 at 11 kW: cheapest 3¼ h before 07:00 (0.09 vs 0.27 €/kWh now), needs 34 kWh to 80 %." / "Battery held at 85 % until 17:30: evening peak 0.41 €/kWh, worth more than 0.12 now." / "Underfloor on 12:00–15:00 on solar surplus (otherwise exported at 0.07)."
  - `saved` € vs baseline (split like heating's per-decision saving, scaled so Σ ≤ plan total).
  - `alternatives`: cost of "charge now" / "no battery control" (one re-solve with that device pinned, cheap).
- **Honest savings** (connects to `savings/`):
  - Ex-post daily: replay the day's **measured** PV, base load, prices through `energy_plan::sim` with baseline policies (thermostat heating as today, inverter self-consumption, EV charge at plug-in at max power) → baseline €; actual € from meters (`energy.rs` TOU cost + export credit). Saving = baseline − actual − battery wear actually incurred.
  - Ledger: domain `energy` in `savings/days` (actual, baseline, wear, solar self-use kWh). Heating keeps its own baseline but in solar homes its saving is reported inside the energy total to avoid double counting (rule: if energy_plan active, savings report uses energy total; per-domain rows = attribution shares).
  - Forecast savings ("plan saves ~2.10 € today") labelled as estimate; ex-post number is the one in reports.
- **Daily brief**: morning "Today: sunny 18 kWh expected; car full by 07:00 from 01:00; battery saves evening peak; heating soaks sun 12–15." Evening: actual vs baseline, best move, any override/failure.
- **Approvals** (app-wide approval card, MCP elicitation) required for: battery discharge to grid (arbitrage), grid charging when first enabled, reserve below user floor, skipping/reducing EV target, PV curtailment, first control of a new device class, any plan whose expected cost > baseline by > 0.5 € (should never happen; signals bad data).
- **Undo**: per decision "Undo" = pin device to baseline behaviour for that block (charge now / battery auto / heating plan with raw tariff); global "Pause energy planner" (24 h) → all devices to vendor defaults; audit log entries per command (context ids `energy_plan:…`).
- **Shadow mode** (default first 7 days): plan + "would have saved" daily, no commands. Turns trust into evidence before control.

## 7. Data: needed vs available

| Need | Provided by | Gap |
|---|---|---|
| Import prices 15/60 min | Nord Pool, Tibber, Octopus, ENTSO-E, TOU tariff | Grid fees / VAT composition per tariff (only Nord Pool surcharge, Tibber total) |
| Export price | — | **Gap**: add `export` to `Tariff` (fixed / spot − fee / 0) |
| PV actual | Fronius, Enphase, SolarEdge (cloud, 300/day → 15 min) | Others (SMA, Huawei, GoodWe, Victron, Sungrow) via Modbus/SunSpec |
| PV forecast | — | **Gap**: new `solar_forecast` integration (Open-Meteo default, Forecast.Solar, Solcast opt-in) |
| Grid power per phase | Shelly EM/3EM (shelly.rs emeters), Enphase CTs, inverter meters | P1/HAN smart-meter reader (DSMR) missing |
| Battery state | Enphase IQ Battery (read), Fronius/SolarEdge storage values | — |
| Battery **control** | — | **Gap (largest)**: no integration writes battery modes. Candidates: generic Modbus TCP SunSpec (Fronius Gen24, SolarEdge local Modbus, SMA), Victron (MQTT/Modbus, well documented), Huawei SUN2000 Modbus, Tesla Powerwall local; requires new `modbus` core |
| EV charger control | go-e (local), Easee (cloud) | Wallbox, OCPP server (covers many chargers locally) |
| Car SoC | — | Gap: car integrations (cloud, privacy cost) → v1 energy-based targets; optional SoC entity from any integration/MQTT |
| Base load | solar `load_power` or grid+solar−battery; statistics | Derive + learn (new) |
| Heat load forecast | heating planner | — |
| Outdoor temp, cloud | met.no | — |
| Departure times | config, calendar entities | Learned departures from plug-out history (later) |

## 8. UI (Rivet, glance-first) + AI/MCP

- **Glance card "Energy"** (home + top of Energy page): one line now ("Sun 4.2 kW → house 1.1, car 3.1 · battery 82 % holding for evening"), next decision + why, today's € saved (estimate, ≈), mode chip (Shadow / Auto / Paused). Tap → timeline.
- **Plan timeline** (36 h, 15 min): stacked band per row — price line (import/export), PV forecast area (P10–P90 shade) vs actual, battery SoC line with reserve floor, EV blocks with departure flag + target, heating/DHW/buffer blocks (from heating plan), grid import vs limit. Hover/tap a block = why + saved + Undo. "Now" cursor; estimated tail greyed.
- No config forms beyond what exists (tariff editor); setup through Alfred chat (heating pattern). Smart charging panel keeps working; shows "Planned by Alfred" when energy_plan owns the charger.
- **Tools (`energy_plan.*`)**:

| Tool | Purpose | Who |
|---|---|---|
| `status` | Mode, now, next decisions, € today (estimate + ex-post yesterday) | anyone |
| `explain {hours?, device?}` | Decisions with why/saved/alternatives | anyone |
| `simulate {days, scenario?: sunny|winter|negative_prices, house?}` | Planner vs baseline on recorded or synthetic days | anyone |
| `what_if {pin:{device, behaviour}}` | Cost of an alternative ("what if I charge now?") | anyone |
| `set_ev {charger, departure?, target_pct?, capacity_kwh?, kwh?, solar_only?, charge_now?}` | Session/defaults | user |
| `set_battery {entity, reserve_pct?, cycle_cost?, grid_charge?, export?}` | Policy | admin (export → approval) |
| `set_site {fuse_a, phases, export_limit_kw, arrays:[…], forecast_source}` | Site limits + PV arrays | admin |
| `set_mode {shadow|auto|paused, hours?}` / `override {device, until}` / `undo {decision_id}` | Trust controls | user |
- `GET /api/energy_plan`, WS event `energy_plan_updated`; moves domain `energy` (battery) + `ev` (existing).

## 9. Phased plan

| Phase | Scope | Effort | Milestone |
|---|---|---|---|
| P0 Data | Tariff export price + grid fees; site config (fuse, phases, export limit, arrays); `solar_forecast` integration (Open-Meteo + Forecast.Solar); PV bias learning; base-load profile; **input recorder** (prices, PV fc/actual, load, outdoor → kv ring 60 days) | M, 2 wk | Forecast vs actual chart; recorded days for sim |
| P1 Electric core | `energy_plan` LP (good_lp + microlp), post-processing, greedy fallback, sim harness + baselines, shadow mode, EV via EV core (supersedes smart_charge per charger), fast guard (fuse + PV surplus follow) | M–L, 3 wk | Shadow mode live; EV planned charging + solar surplus charging; Pi 2 bench ≤ 1 s/LP |
| P2 Heating coupling | `Horizon.price_override` + `budget_kw`; effective price loop; DHW elements / buffer soak PV; combined baseline + ex-post ledger | M, 2 wk | Sunny-day sim: DHW + slab on PV; no regression without PV |
| P3 Battery | `integrations::battery` core + `modbus` core + first adapter (user's hardware; Victron or SunSpec as reference); approvals (grid charge/export); device-unresponsive handling | L, 3–4 wk | Battery holds for peak; grid charge on cheap nights |
| P4 Trust + UI | Glance card, timeline, brief lines, per-decision undo, MCP tools, savings report rows | M, 2 wk | Daily brief with ex-post € |
| P5 Later | Scenario LP (P10/50/90), DHW/buffer as LP storage, OCPP server, P1 meter, learned departures, multiple EVs, flexible appliances, §14a-style grid-operator dimming input | L | — |
- Total to useful (P0–P2 + P4 without battery): ~8–9 weeks; with battery: ~12.

## 10. Test strategy

- **LP unit tests**: hand-solvable cases (2-price day → battery charges cheap/discharges peak iff spread > losses + c_cycle; EV fills cheapest slots; PV surplus → EV before export when p_exp < p_imp).
- **Invariants (property tests over random inputs)**: import ≤ fuse − margin every slot; SoC within [reserve, max]; EV target met when feasible (else shortfall reported, never silent); no simultaneous ch/dis or imp/exp after post-processing; cost ≤ baseline on the forecast; deterministic output for same input.
- **Scenario sims** (`energy_plan::sim`, same style as heating `reference_week`): summer sunny, winter dark + heating, negative-price midday, price spike evening, EV plugged late (infeasible), forecast 50 % optimistic, battery offline mid-day, manual "charge now". Assertions on € vs baseline, comfort minutes (reuse heating `violation_minutes`), guarantees.
- **Replay**: recorded real days (P0 recorder) → planner with forecasts at the time vs actuals; regression corpus checked in as fixtures (anonymised: no coords, only series).
- **Regression**: no PV/battery/EV → heating plan bit-identical to today.
- **Demo**: extend `demo` integration with simulated PV (sun model), 10 kWh battery, go-e-like charger, so the public demo and UI show the planner.
- **Perf**: bench on real Pi 2 (release armv7); CI asserts op counts / iteration caps, not wall time.

## 11. Risks

| Risk | Mitigation |
|---|---|
| microlp too slow / numerically fragile on armv7 | Small LP, scaled units (kW, €); clarabel alternate; DP/greedy fallback; anytime plan reuse |
| Coupling loop oscillates (heating chases surplus it removes) | Damping, ≤ 3 passes, keep best total |
| Vendor battery control is quirky, needs Modbus writes, may void warranty / fight vendor cloud optimiser | Start read-only + shadow; timed commands; one reference adapter; document "turn off vendor tariff optimiser" |
| Cloud-only devices (Easee, SolarEdge) vs privacy pillar | Prefer local (go-e, Fronius, Enphase, Modbus, OCPP); cloud opt-in, labelled |
| Fuse trip | Independent guard loop, margin, conservative fallback without meter |
| Forecast error → EV not ready | P10 guarantee + must-charge deadline |
| Wrong cycle cost → battery churn for pennies | Conservative default, min spread threshold, explain wear in € |
| Savings overstated | Ex-post baseline on measured data, wear subtracted, estimates labelled |
| Scope creep vs Pi 2 CPU | Shared tick budget; planner low priority; skip replans under load |

## 12. Open questions (with recommended answers)

1. **Hardware now / planned?** PV (kWp, orientation, inverter brand), battery (brand, kWh), EV + charger (go-e/Easee/other), grid meter (Shelly 3EM / P1)? — *Rec*: build P0–P2 + P4 for what exists; battery adapter (P3) only for the brand you actually have.
2. **Tariff?** Fixed, TOU, or dynamic spot (Tibber/Nord Pool/ENTSO-E); feed-in fixed or spot; grid fees time-varying? — *Rec*: dynamic spot import + fixed feed-in as the design default; TOU works unchanged.
3. **Battery policy**: allow grid charging and battery export (arbitrage)? — *Rec*: grid charging yes when spread > losses + cycle cost (approve once); export-discharge off by default (approval per enable).
4. **Solar forecast source**: OK to call a public forecast API with rounded coords + array geometry? — *Rec*: Open-Meteo default (no key, ~1 km rounded coords), Forecast.Solar alternative, Solcast opt-in with your key; offline fallback from met.no.
5. **Rollout**: shadow first? — *Rec*: 7 days shadow with daily "would have saved", then auto for EV + DHW/heating coupling; battery control only after explicit approval.
