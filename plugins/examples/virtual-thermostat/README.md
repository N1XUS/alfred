# virtual-thermostat (Node.js)

Turns any temperature sensor + any heater switch into a `climate` entity (bang-bang control with hysteresis).

- Subscribes to `state_changed`; on sensor change → recompute; heater on when `current ≤ target − cold_tolerance`, off when `current ≥ target + hot_tolerance`.
- Drives the heater with hub service calls `switch.turn_on` / `switch.turn_off`.
- Target + mode persisted in the plugin store (survive restarts).
- On shutdown the heater is switched off (fail-safe).
- Scope in `plugin.toml`: `call_services` switch on/off, `read_states` sensor + switch, `subscribe_events` state_changed (a heater in another domain, e.g. `input_boolean`, needs those entries added).

Entity `climate.<name>`: state = hvac mode (`off` | `heat`); attrs `current_temperature`, `temperature` (target), `hvac_action` (`off` | `idle` | `heating`), `hvac_modes`, `min_temp`, `max_temp`, `target_temp_step`.

Services (routed because the plugin owns the entity):
- `climate.set_temperature` `{ temperature, hvac_mode? }`
- `climate.set_hvac_mode` `{ hvac_mode: "off" | "heat" }`
- `climate.turn_on` / `climate.turn_off`

Config:

| key | type | default |
|---|---|---|
| `sensor` | entity_id | required |
| `heater` | entity_id (switch) | required |
| `name` | string | `Virtual thermostat` |
| `cold_tolerance` / `hot_tolerance` | number °C | 0.3 / 0.3 |
| `min_temp` / `max_temp` | number °C | 7 / 30 |

## Try it

The fake hub emulates `switch.turn_on/off` for entities it owns, so a fake sensor + fake switch is enough:

```sh
python3 sdk/testing/fake_hub.py plugins/examples/virtual-thermostat \
  -c '{"sensor": "sensor.room", "heater": "switch.heater"}' \
  -e 'state sensor.room 19.0' -e 'state switch.heater off' -e 'wait-entities 1' \
  -e 'call climate.set_temperature climate.virtual_thermostat {"temperature": 21, "hvac_mode": "heat"}' \
  -e 'wait switch.heater on' -e 'state sensor.room 21.5' -e 'wait switch.heater off' -e 'states'
```

Install: copy `sdk/node/alfred-plugin.mjs` into this folder, then install like any plugin. Requires Node ≥ 18.
