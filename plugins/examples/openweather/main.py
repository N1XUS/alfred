"""OpenWeather example plugin: weather + sensors from Open-Meteo (no API key)."""

import asyncio
import json
import os
import sys
import urllib.parse
import urllib.request

# SDK lookup: vendored copy next to this file first, then the repo's sdk/.
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path[:0] = [HERE, os.path.join(HERE, "..", "..", "..", "sdk", "python")]
from alfred_plugin import Plugin  # noqa: E402

p = Plugin()
ents = {}

# WMO weather code -> Home-Assistant-style condition
WMO = {
    0: "sunny", 1: "sunny", 2: "partlycloudy", 3: "cloudy", 45: "fog", 48: "fog",
    51: "rainy", 53: "rainy", 55: "rainy", 56: "snowy-rainy", 57: "snowy-rainy",
    61: "rainy", 63: "rainy", 65: "pouring", 66: "snowy-rainy", 67: "snowy-rainy",
    71: "snowy", 73: "snowy", 75: "snowy", 77: "snowy", 80: "rainy", 81: "rainy",
    82: "pouring", 85: "snowy", 86: "snowy", 95: "lightning-rainy", 96: "lightning-rainy",
    99: "lightning-rainy",
}


def fetch(lat: float, lon: float) -> dict:
    q = urllib.parse.urlencode({
        "latitude": lat, "longitude": lon,
        "current": "temperature_2m,relative_humidity_2m,weather_code,wind_speed_10m,"
                   "wind_direction_10m,pressure_msl,is_day",
        "daily": "weather_code,temperature_2m_max,temperature_2m_min,precipitation_sum",
        "timezone": "auto", "forecast_days": 5,
    })
    req = urllib.request.Request(f"https://api.open-meteo.com/v1/forecast?{q}",
                                 headers={"User-Agent": "alfred-openweather-example"})
    with urllib.request.urlopen(req, timeout=20) as r:
        return json.load(r)


async def update() -> None:
    cfg = p.config
    try:
        data = await asyncio.to_thread(fetch, float(cfg["latitude"]), float(cfg["longitude"]))
    except Exception as e:  # network down, bad coords, ...
        p.log.warn(f"Open-Meteo request failed: {e}")
        for e in ents.values():
            await e.set("unavailable")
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
    await ents["weather"].set(
        cond,
        temperature=cur["temperature_2m"], humidity=cur["relative_humidity_2m"],
        pressure=cur["pressure_msl"], wind_speed=cur["wind_speed_10m"],
        wind_bearing=cur["wind_direction_10m"], temperature_unit="°C", wind_speed_unit="km/h",
        forecast=forecast, attribution="Weather data by Open-Meteo.com",
    )
    await ents["temperature"].set(cur["temperature_2m"])
    await ents["humidity"].set(cur["relative_humidity_2m"])
    p.log.info(f"updated: {cond}, {cur['temperature_2m']} °C, {cur['relative_humidity_2m']} %")


@p.on_init
async def init(config):
    if "latitude" not in config or "longitude" not in config:
        raise ValueError("latitude and longitude are required")
    device = {"id": "openweather", "name": "Open-Meteo weather", "manufacturer": "Open-Meteo",
              "model": "Forecast API", "sw_version": "1.0.0"}
    ents["weather"] = await p.entity(domain="weather", unique_id="weather", name="Home weather",
                                     device=device, icon="weather-partly-cloudy")
    ents["temperature"] = await p.entity(domain="sensor", unique_id="temperature",
                                         name="Outdoor temperature", device=device,
                                         device_class="temperature", unit_of_measurement="°C",
                                         state_class="measurement")
    ents["humidity"] = await p.entity(domain="sensor", unique_id="humidity", name="Outdoor humidity",
                                      device=device, device_class="humidity",
                                      unit_of_measurement="%", state_class="measurement")
    p.every(max(60, int(config.get("interval", 600))), update)


@p.service("openweather", "update", description="Fetch fresh weather data now")
async def on_update(call):
    await update()
    return {"temperature": ents["temperature"].state}


@p.on_config_updated
async def reconfigured(config):
    await update()


p.run()
