# openweather (Python)

Weather + outdoor sensors from [Open-Meteo](https://open-meteo.com) — free, no API key.

Entities:
- `weather.home_weather` — condition (`sunny`, `cloudy`, `rainy`, …) + attrs `temperature`, `humidity`, `pressure`, `wind_speed`, `wind_bearing`, 5-day `forecast`
- `sensor.outdoor_temperature` (°C, `device_class: temperature`)
- `sensor.outdoor_humidity` (%, `device_class: humidity`)

Service: `openweather.update` — fetch now; response `{ "temperature" }`.

Config:

| key | type | default | |
|---|---|---|---|
| `latitude` | number | – | required |
| `longitude` | number | – | required |
| `interval` | integer | 600 | seconds, min 60 |

Network errors → all entities `unavailable` until next successful poll.

## Try it

```sh
python3 sdk/testing/fake_hub.py plugins/examples/openweather \
  -c '{"latitude": 52.52, "longitude": 13.41}' \
  -e 'wait-entities 3' -e 'sleep 2' -e 'call openweather.update' -e 'states'
```

## Install

Copy `sdk/python/alfred_plugin.py` into this folder (plugin is self-contained then), then `POST /api/plugins/install {"source": "<path or git url>"}` or drop the folder into `<config_dir>/plugins/openweather/`.
