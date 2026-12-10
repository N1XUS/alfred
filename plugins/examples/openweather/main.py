"""OpenWeather example plugin (SDK v2): weather + sensors from Open-Meteo (no
API key), one config entry per location, with a setup flow and diagnostics."""

import asyncio
import json
import os
import sys
import time
import urllib.parse
import urllib.request

# SDK lookup: vendored copy next to this file first, then the repo's sdk/.
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path[:0] = [HERE, os.path.join(HERE, "..", "..", "..", "sdk", "python")]
from alfred_plugin import Flow, Plugin  # noqa: E402

p = Plugin()

# WMO weather code -> Home-Assistant-style condition
WMO = {
    0: "sunny", 1: "sunny", 2: "partlycloudy", 3: "cloudy", 45: "fog", 48: "fog",
    51: "rainy", 53: "rainy", 55: "rainy", 56: "snowy-rainy", 57: "snowy-rainy",
    61: "rainy", 63: "rainy", 65: "pouring", 66: "snowy-rainy", 67: "snowy-rainy",
    71: "snowy", 73: "snowy", 75: "snowy", 77: "snowy", 80: "rainy", 81: "rainy",
    82: "pouring", 85: "snowy", 86: "snowy", 95: "lightning-rainy", 96: "lightning-rainy",
    99: "lightning-rainy",
}


# Tests point this at a local fake.
BASE_URL = os.environ.get("OPEN_METEO_URL", "https://api.open-meteo.com")


def fetch(lat: float, lon: float) -> dict:
    q = urllib.parse.urlencode({
        "latitude": lat, "longitude": lon,
        "current": "temperature_2m,relative_humidity_2m,weather_code,wind_speed_10m,"
                   "wind_direction_10m,pressure_msl,is_day",
        "daily": "weather_code,temperature_2m_max,temperature_2m_min,precipitation_sum",
        "timezone": "auto", "forecast_days": 5,
    })
    req = urllib.request.Request(f"{BASE_URL}/v1/forecast?{q}",
                                 headers={"User-Agent": "alfred-openweather-example"})
    with urllib.request.urlopen(req, timeout=20) as r:
        return json.load(r)


async def update(entry) -> None:
    ents = entry.data["entities"]
    try:
        data = await asyncio.to_thread(fetch, float(entry.options["latitude"]), float(entry.options["longitude"]))
    except Exception as e:  # network down, bad coords, ...
        p.log.warn(f"{entry.title}: Open-Meteo request failed: {e}")
        entry.data["last_error"] = str(e)
        await p.set_states([(e, "unavailable") for e in ents.values()])
        return

    cur, daily = data["current"], data["daily"]
    cond = WMO.get(cur["weather_code"], "exceptional")
    if cond == "sunny" and not cur.get("is_day", 1):
        cond = "clear-night"
    forecast = [
        {"datetime": d, "condition": WMO.get(c, "exceptional"), "temperature": hi, "templow": lo,
         "precipitation": pr}
        for d, c, hi, lo, pr in zip(daily["time"], daily["weather_code"], daily["temperature_2m_max"],
                                    daily["temperature_2m_min"], daily["precipitation_sum"])
    ]
    weather = dict(
        temperature=cur["temperature_2m"], humidity=cur["relative_humidity_2m"],
        pressure=cur["pressure_msl"], wind_speed=cur["wind_speed_10m"],
        wind_bearing=cur["wind_direction_10m"], temperature_unit="°C", wind_speed_unit="km/h",
        forecast=forecast, attribution="Weather data by Open-Meteo.com",
    )
    # One batched call for all three entities.
    await p.set_states([
        (ents["weather"], cond, weather),
        (ents["temperature"], cur["temperature_2m"]),
        (ents["humidity"], cur["relative_humidity_2m"]),
    ])
    entry.data.update(last_update=time.time(), last_condition=cond, last_error=None)
    p.log.info(f"{entry.title}: {cond}, {cur['temperature_2m']} °C, {cur['relative_humidity_2m']} %")


@p.on_setup_entry
async def setup(entry):
    device = {"id": f"location_{entry.entry_id}", "name": entry.title, "manufacturer": "Open-Meteo",
              "model": "Forecast API", "sw_version": "2.0.0", "configuration_url": "https://open-meteo.com"}
    common = dict(device=device, has_entity_name=True)
    entry.data["entities"] = {
        "weather": await entry.entity("weather", "weather", "Weather", icon="weather-partly-cloudy", **common),
        "temperature": await entry.entity("sensor", "temperature", "Temperature", device_class="temperature",
                                          unit_of_measurement="°C", state_class="measurement", **common),
        "humidity": await entry.entity("sensor", "humidity", "Humidity", device_class="humidity",
                                       unit_of_measurement="%", state_class="measurement", **common),
    }
    entry.every(max(60, int(entry.options.get("interval", 600))), lambda: update(entry))


# ---- setup flow: one form, validated here (ranges, duplicates)

SCHEMA = {
    "type": "object",
    "required": ["name", "latitude", "longitude"],
    "properties": {
        "name": {"type": "string", "title": "Location name", "default": "Home"},
        "latitude": {"type": "number", "title": "Latitude", "minimum": -90, "maximum": 90},
        "longitude": {"type": "number", "title": "Longitude", "minimum": -180, "maximum": 180},
        "interval": {"type": "integer", "title": "Update interval (seconds)", "minimum": 60, "default": 600},
    },
}


@p.flow_step("user")
async def user(flow, data):
    if data is None:
        return Flow.form("user", SCHEMA, description="Weather for any place: give it a name and coordinates.",
                         last_step=True)
    errors = {}
    try:
        lat, lon = float(data.get("latitude")), float(data.get("longitude"))
    except (TypeError, ValueError):
        lat = lon = None
    if lat is None or not -90 <= lat <= 90:
        errors["latitude"] = "Latitude must be between -90 and 90"
    if lon is None or not -180 <= lon <= 180:
        errors["longitude"] = "Longitude must be between -180 and 180"
    if errors:
        return Flow.form("user", SCHEMA, errors=errors, last_step=True)
    if any(e["options"].get("latitude") == lat and e["options"].get("longitude") == lon for e in flow.entries):
        return Flow.abort("already_configured", "This location is already set up.")
    interval = max(60, int(data.get("interval") or 600))
    return Flow.create_entry(str(data.get("name") or "Home").strip() or "Home",
                             {"latitude": lat, "longitude": lon, "interval": interval})


@p.on_diagnostics
async def diagnostics(entry):
    entries = [entry] if entry else list(p.entries.values())
    return {"entries": [{
        "title": e.title,
        "interval": e.options.get("interval"),
        "last_update": e.data.get("last_update"),
        "last_condition": e.data.get("last_condition"),
        "last_error": e.data.get("last_error"),
    } for e in entries]}


@p.service("openweather", "update", description="Fetch fresh weather data now for every location")
async def on_update(call):
    for e in list(p.entries.values()):
        await update(e)
    return {"locations": len(p.entries)}


p.run()
