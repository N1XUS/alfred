# openweather (Python, SDK v2)

Weather + outdoor sensors from [Open-Meteo](https://open-meteo.com) — free, no API key. One config entry per location (`multi_entry`), added through a setup flow.

Per location (device = location name, `has_entity_name`):
- `weather.<location>_weather` — condition (`sunny`, `cloudy`, `rainy`, …) + attrs `temperature`, `humidity`, `pressure`, `wind_speed`, `wind_bearing`, 5-day `forecast`
- `sensor.<location>_temperature` (°C, `device_class: temperature`, `state_class: measurement`)
- `sensor.<location>_humidity` (%, `device_class: humidity`, `state_class: measurement`)

Service: `openweather.update` — fetch now for every location; response `{ "locations" }`.

Entry options:

| key | type | default | |
|---|---|---|---|
| `latitude` | number | – | required, -90..90 |
| `longitude` | number | – | required, -180..180 |
| `interval` | integer | 600 | seconds, min 60 |

- Flow: one form (name + coordinates); range errors per field; same coordinates → abort `already_configured`.
- Upgrade from 1.x: old options become the first entry; existing entity ids are kept.
- Network errors → the location's entities `unavailable` until next successful poll.
- Diagnostics: last update / condition / error per location.
- `OPEN_METEO_URL` env overrides the API base (tests).

## Try it

```sh
python3 sdk/testing/fake_hub.py plugins/examples/openweather \
  -e 'flow' -e 'flow-step user {"name": "Berlin", "latitude": 52.52, "longitude": 13.41}' \
  -e 'wait-entities 3' -e 'sleep 2' -e 'diag' -e 'states'
```

## Install

Copy `sdk/python/alfred_plugin.py` into this folder (plugin is self-contained then), then `POST /api/plugins/install {"source": "<path or git url>"}` or drop the folder into `<config_dir>/plugins/openweather/`. Add locations under Integrations → Add → OpenWeather.
