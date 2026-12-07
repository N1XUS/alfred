//! `met`: weather for home from the Norwegian Meteorological Institute
//! (api.met.no Locationforecast 2.0, free, worldwide, no account). Set up by
//! default, like HA's "Forecast Home"; a second entry can follow another place.
//!
//! Privacy: only the coordinates leave the hub, rounded to 2 decimals (~1 km;
//! met.no's terms ask for ≤ 4) and with a generic User-Agent. Requests honour
//! `Expires` / `If-Modified-Since` (met.no terms), at most every 30 minutes.
//!
//! `weather.<name>`: state = HA condition; attributes temperature, humidity,
//! pressure, wind, cloud cover, dew point, UV; `weather.get_forecasts`
//! (`daily` / `hourly`) answers `{entity_id: {forecast: [...]}}`.

use super::{Integration, SetupCtx};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Timelike, Utc};
use chrono_tz::Tz;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const API: &str = "https://api.met.no/weatherapi/locationforecast/2.0/complete";
const ATTRIBUTION: &str = "Weather forecast from met.no, delivered by the Norwegian Meteorological Institute.";
const MIN_REFRESH: Duration = Duration::from_secs(30 * 60);
/// HA `WeatherEntityFeature`.
const FORECAST_DAILY: u64 = 1;
const FORECAST_HOURLY: u64 = 2;

pub struct Met;

#[async_trait]
impl Integration for Met {
    fn domain(&self) -> &'static str {
        "met"
    }
    fn name(&self) -> &'static str {
        "Weather (met.no)"
    }
    fn description(&self) -> &'static str {
        "Current weather and forecast for home (or another place) from the Norwegian Meteorological Institute; no account needed"
    }
    fn auto_setup(&self) -> bool {
        true
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "title": "Name", "default": "Home" },
                "latitude": { "type": "number", "title": "Latitude", "description": "Empty = home location" },
                "longitude": { "type": "number", "title": "Longitude", "description": "Empty = home location" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| "Home".into());
        let base = ctx.opt_str("x_base_url").unwrap_or_else(|| API.into());
        let id = ctx.add_entity("weather", "weather", &format!("Forecast {name}"), None, None, None);
        let w = Arc::new(Weather { hub: ctx.hub.clone(), id: id.clone(), owner: format!("met:{}", ctx.entry.entry_id), data: Mutex::new(None) });
        ctx.hub.services.set_owner(&id, w.clone());
        let (lat, lon) = (ctx.opt_f64("latitude"), ctx.opt_f64("longitude"));
        let hub = ctx.hub.clone();
        ctx.spawn(async move {
            let client = match reqwest::Client::builder().timeout(Duration::from_secs(30)).user_agent(concat!("alfred-hub/", env!("CARGO_PKG_VERSION"), " (self-hosted home hub)")).build() {
                Ok(c) => c,
                Err(e) => return tracing::error!("met: {e:#}"),
            };
            let mut last_modified: Option<String> = None;
            loop {
                let cfg = hub.core_config();
                let (la, lo) = (round2(lat.unwrap_or(cfg.latitude)), round2(lon.unwrap_or(cfg.longitude)));
                let wait = match fetch(&client, &base, la, lo, last_modified.as_deref()).await {
                    Ok(Fetched::New { body, last_modified: lm, expires }) => {
                        last_modified = lm;
                        match parse(&body) {
                            Ok(series) => {
                                *w.data.lock() = Some(series);
                                w.publish();
                            }
                            Err(e) => tracing::warn!("met: {e:#}"),
                        }
                        expires
                    }
                    Ok(Fetched::NotModified { expires }) => expires,
                    Err(e) => {
                        tracing::warn!("met: {e:#}");
                        if w.data.lock().is_none() {
                            w.hub.set_state(&w.id, crate::core::STATE_UNAVAILABLE, Attributes::new(), Context::new());
                        }
                        Some(Duration::from_secs(10 * 60))
                    }
                };
                // Re-publish each hour so "current" follows the clock between fetches.
                let wait = wait.unwrap_or(MIN_REFRESH).max(if cfg!(test) { Duration::from_millis(50) } else { MIN_REFRESH });
                let mut left = wait;
                while left > Duration::ZERO {
                    let step = left.min(Duration::from_secs(3600));
                    tokio::time::sleep(step).await;
                    left -= step;
                    w.publish();
                }
            }
        });
        Ok(())
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

enum Fetched {
    New { body: String, last_modified: Option<String>, expires: Option<Duration> },
    NotModified { expires: Option<Duration> },
}

async fn fetch(client: &reqwest::Client, base: &str, lat: f64, lon: f64, ims: Option<&str>) -> Result<Fetched> {
    let mut req = client.get(base).query(&[("lat", format!("{lat:.2}")), ("lon", format!("{lon:.2}"))]);
    if let Some(v) = ims {
        req = req.header("If-Modified-Since", v);
    }
    let resp = req.send().await?;
    let header = |k: &str| resp.headers().get(k).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let expires = header("expires").and_then(|e| DateTime::parse_from_rfc2822(&e).ok()).and_then(|e| (e.with_timezone(&Utc) - Utc::now()).to_std().ok());
    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(Fetched::NotModified { expires });
    }
    if !resp.status().is_success() {
        bail!("met.no answered {}", resp.status());
    }
    let last_modified = header("last-modified");
    let body = resp.text().await?;
    if body.len() > 4 * 1024 * 1024 {
        bail!("met.no response too large");
    }
    Ok(Fetched::New { body, last_modified, expires })
}

/// One timestep of the forecast (instant values + the next-hours summary).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Step {
    pub time: DateTime<Utc>,
    pub temperature: Option<f64>,
    pub humidity: Option<f64>,
    pub pressure: Option<f64>,
    pub wind_speed: Option<f64>,
    pub wind_gust: Option<f64>,
    pub wind_bearing: Option<f64>,
    pub cloud: Option<f64>,
    pub dew_point: Option<f64>,
    pub uv: Option<f64>,
    /// symbol_code of the next 1 h (else 6 h).
    pub symbol: Option<String>,
    /// mm in the next 1 h (else 6 h, with `precip_hours` = 6).
    pub precipitation: Option<f64>,
    pub precip_hours: u8,
    pub precip_probability: Option<f64>,
    pub temp_max_6h: Option<f64>,
    pub temp_min_6h: Option<f64>,
    pub symbol_6h: Option<String>,
    pub precipitation_6h: Option<f64>,
}

pub fn parse(body: &str) -> Result<Vec<Step>> {
    let v: Value = serde_json::from_str(body)?;
    let ts = v.pointer("/properties/timeseries").and_then(Value::as_array).ok_or_else(|| anyhow!("no timeseries in the met.no answer"))?;
    let mut out = Vec::with_capacity(ts.len());
    for t in ts {
        let Some(time) = t.get("time").and_then(Value::as_str).and_then(|s| DateTime::parse_from_rfc3339(s).ok()) else { continue };
        let d = |p: &str| t.pointer(p).and_then(Value::as_f64);
        let s = |p: &str| t.pointer(p).and_then(Value::as_str).map(str::to_owned);
        let inst = "/data/instant/details/";
        let (symbol, precipitation, precip_hours, prob) = match s("/data/next_1_hours/summary/symbol_code") {
            Some(sym) => (Some(sym), d("/data/next_1_hours/details/precipitation_amount"), 1, d("/data/next_1_hours/details/probability_of_precipitation")),
            None => (s("/data/next_6_hours/summary/symbol_code"), d("/data/next_6_hours/details/precipitation_amount"), 6, d("/data/next_6_hours/details/probability_of_precipitation")),
        };
        out.push(Step {
            time: time.with_timezone(&Utc),
            temperature: d(&format!("{inst}air_temperature")),
            humidity: d(&format!("{inst}relative_humidity")),
            pressure: d(&format!("{inst}air_pressure_at_sea_level")),
            wind_speed: d(&format!("{inst}wind_speed")).map(|ms| (ms * 3.6 * 10.0).round() / 10.0),
            wind_gust: d(&format!("{inst}wind_speed_of_gust")).map(|ms| (ms * 3.6 * 10.0).round() / 10.0),
            wind_bearing: d(&format!("{inst}wind_from_direction")),
            cloud: d(&format!("{inst}cloud_area_fraction")),
            dew_point: d(&format!("{inst}dew_point_temperature")),
            uv: d(&format!("{inst}ultraviolet_index_clear_sky")),
            symbol,
            precipitation,
            precip_hours,
            precip_probability: prob,
            temp_max_6h: d("/data/next_6_hours/details/air_temperature_max"),
            temp_min_6h: d("/data/next_6_hours/details/air_temperature_min"),
            symbol_6h: s("/data/next_6_hours/summary/symbol_code"),
            precipitation_6h: d("/data/next_6_hours/details/precipitation_amount"),
        });
    }
    if out.is_empty() {
        bail!("empty met.no forecast");
    }
    Ok(out)
}

/// met.no `symbol_code` → HA condition.
pub fn condition(symbol: &str) -> &'static str {
    let (base, variant) = symbol.split_once('_').unwrap_or((symbol, ""));
    if base.contains("thunder") {
        return "lightning-rainy";
    }
    match base {
        "clearsky" if variant == "night" => "clear-night",
        "clearsky" => "sunny",
        "fair" | "partlycloudy" => "partlycloudy",
        "cloudy" => "cloudy",
        "fog" => "fog",
        b if b.starts_with("heavyrain") => "pouring",
        b if b.contains("sleet") => "snowy-rainy",
        b if b.contains("snow") => "snowy",
        b if b.contains("rain") => "rainy",
        _ => "exceptional",
    }
}

fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// The step covering `now` (latest not after it, else the first).
fn current(series: &[Step], now: DateTime<Utc>) -> Option<&Step> {
    series.iter().rev().find(|s| s.time <= now).or_else(|| series.first())
}

pub fn hourly(series: &[Step], now: DateTime<Utc>) -> Vec<Value> {
    let start = now - chrono::Duration::minutes(59);
    series
        .iter()
        .filter(|s| s.time >= start && s.precip_hours == 1)
        .take(48)
        .map(|s| {
            json!({
                "datetime": s.time.to_rfc3339(),
                "condition": s.symbol.as_deref().map(condition),
                "temperature": s.temperature,
                "humidity": s.humidity,
                "pressure": s.pressure,
                "wind_speed": s.wind_speed,
                "wind_gust_speed": s.wind_gust,
                "wind_bearing": s.wind_bearing,
                "cloud_coverage": s.cloud,
                "dew_point": s.dew_point,
                "uv_index": s.uv,
                "precipitation": s.precipitation,
                "precipitation_probability": s.precip_probability,
            })
        })
        .collect()
}

/// Local-day aggregation: max/min temperature, summed precipitation, the
/// condition around midday (or the day's first), strongest wind.
pub fn daily(series: &[Step], now: DateTime<Utc>, tz: Tz) -> Vec<Value> {
    let today = now.with_timezone(&tz).date_naive();
    let mut days: BTreeMap<NaiveDate, Vec<&Step>> = BTreeMap::new();
    for s in series {
        let d = s.time.with_timezone(&tz).date_naive();
        if d >= today {
            days.entry(d).or_default().push(s);
        }
    }
    days.into_iter()
        .filter(|(_, steps)| steps.len() >= 2)
        .take(10)
        .map(|(d, steps)| {
            let temps: Vec<f64> = steps.iter().flat_map(|s| [s.temperature, s.temp_max_6h, s.temp_min_6h]).flatten().collect();
            let max = temps.iter().cloned().fold(f64::NAN, f64::max);
            let min = temps.iter().cloned().fold(f64::NAN, f64::min);
            // Precipitation: hourly steps when present, else the 6-hour blocks starting that day.
            let hourly_mm: Vec<f64> = steps.iter().filter(|s| s.precip_hours == 1).filter_map(|s| s.precipitation).collect();
            let precip = if hourly_mm.len() >= 12 {
                hourly_mm.iter().sum::<f64>()
            } else {
                steps.iter().filter(|s| s.time.with_timezone(&tz).hour() % 6 == 0).filter_map(|s| s.precipitation_6h).sum::<f64>()
            };
            let midday = steps.iter().min_by_key(|s| (s.time.with_timezone(&tz).hour() as i32 - 12).abs());
            let sym = midday.and_then(|s| s.symbol_6h.clone().or_else(|| s.symbol.clone()));
            let prob = steps.iter().filter_map(|s| s.precip_probability).fold(None, |a: Option<f64>, p| Some(a.map_or(p, |x| x.max(p))));
            let wind = steps.iter().filter_map(|s| s.wind_speed).fold(None, |a: Option<f64>, w| Some(a.map_or(w, |x| x.max(w))));
            let start = d.and_hms_opt(0, 0, 0).and_then(|n| n.and_local_timezone(tz).earliest()).map(|t| t.with_timezone(&Utc).to_rfc3339());
            json!({
                "datetime": start,
                "condition": sym.as_deref().map(condition),
                "temperature": (!max.is_nan()).then(|| r1(max)),
                "templow": (!min.is_nan()).then(|| r1(min)),
                "precipitation": r1(precip),
                "precipitation_probability": prob,
                "wind_speed": wind,
            })
        })
        .collect()
}

struct Weather {
    hub: Arc<Hub>,
    id: String,
    owner: String,
    data: Mutex<Option<Vec<Step>>>,
}

impl Weather {
    fn publish(&self) {
        let Some(series) = self.data.lock().clone() else { return };
        let now = Utc::now();
        let Some(c) = current(&series, now) else { return };
        let mut a: Map<String, Value> = Map::new();
        let mut put = |k: &str, v: Option<f64>| {
            if let Some(v) = v {
                a.insert(k.into(), json!(v));
            }
        };
        put("temperature", c.temperature);
        put("humidity", c.humidity);
        put("pressure", c.pressure);
        put("wind_speed", c.wind_speed);
        put("wind_gust_speed", c.wind_gust);
        put("wind_bearing", c.wind_bearing);
        put("cloud_coverage", c.cloud);
        put("dew_point", c.dew_point);
        put("uv_index", c.uv);
        for (k, v) in [("temperature_unit", "°C"), ("pressure_unit", "hPa"), ("wind_speed_unit", "km/h"), ("precipitation_unit", "mm"), ("attribution", ATTRIBUTION)] {
            a.insert(k.into(), json!(v));
        }
        a.insert("supported_features".into(), json!(FORECAST_DAILY | FORECAST_HOURLY));
        if let Some(n) = self.hub.states.get(&self.id).and_then(|s| s.attributes.get("friendly_name").cloned()) {
            a.insert("friendly_name".into(), n);
        }
        let st = c.symbol.as_deref().map(condition).unwrap_or(crate::core::STATE_UNKNOWN);
        self.hub.set_state(&self.id, st, a, Context::new());
    }
}

#[async_trait]
impl EntityOwner for Weather {
    fn owner_name(&self) -> String {
        self.owner.clone()
    }
    async fn handle_service(&self, hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        if call.service != "get_forecasts" {
            bail!("weather.{} is not supported", call.service);
        }
        let series = self.data.lock().clone().ok_or_else(|| anyhow!("no forecast yet"))?;
        let now = Utc::now();
        let forecast = match call.get_str("type").unwrap_or("daily") {
            "daily" => daily(&series, now, hub.core_config().tz()),
            "hourly" => hourly(&series, now),
            t => bail!("forecast type '{t}' is not supported (daily, hourly)"),
        };
        let mut out = Map::new();
        for id in &call.entity_ids {
            out.insert(id.clone(), json!({ "forecast": forecast }));
        }
        Ok(Value::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::helpers_ext::testutil::*;

    /// 3 days of hourly steps then 6-hourly, like met.no.
    fn sample(start: DateTime<Utc>) -> String {
        let mut ts = vec![];
        for h in 0..60 {
            let t = start + chrono::Duration::hours(h);
            let sym = if h < 6 { "clearsky_day" } else if h < 30 { "rain" } else { "heavyrainandthunder" };
            ts.push(json!({"time": t.to_rfc3339(), "data": {
                "instant": {"details": {"air_temperature": 10.0 + (h % 24) as f64 / 4.0, "relative_humidity": 70.0, "air_pressure_at_sea_level": 1012.3, "wind_speed": 5.0, "wind_from_direction": 225.0, "cloud_area_fraction": 40.0}},
                "next_1_hours": {"summary": {"symbol_code": sym}, "details": {"precipitation_amount": if sym == "rain" { 0.5 } else { 0.0 }}},
                "next_6_hours": {"summary": {"symbol_code": sym}, "details": {"air_temperature_max": 16.0, "air_temperature_min": 9.0, "precipitation_amount": 3.0}}
            }}));
        }
        for k in 0..8 {
            let t = start + chrono::Duration::hours(60 + 6 * k);
            ts.push(json!({"time": t.to_rfc3339(), "data": {
                "instant": {"details": {"air_temperature": 5.0}},
                "next_6_hours": {"summary": {"symbol_code": "snow"}, "details": {"air_temperature_max": 6.0, "air_temperature_min": -1.0, "precipitation_amount": 2.0}}
            }}));
        }
        json!({"type": "Feature", "properties": {"timeseries": ts}}).to_string()
    }

    #[test]
    fn conditions() {
        assert_eq!(condition("clearsky_night"), "clear-night");
        assert_eq!(condition("clearsky_day"), "sunny");
        assert_eq!(condition("fair_polartwilight"), "partlycloudy");
        assert_eq!(condition("heavyrainshowers_day"), "pouring");
        assert_eq!(condition("lightrainshowersandthunder_day"), "lightning-rainy");
        assert_eq!(condition("lightsleet"), "snowy-rainy");
        assert_eq!(condition("heavysnowshowers_night"), "snowy");
        assert_eq!(condition("lightrain"), "rainy");
        assert_eq!(condition("fog"), "fog");
        assert_eq!(round2(52.37654), 52.38);
    }

    #[test]
    fn forecasts() {
        let start = "2026-12-07T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let series = parse(&sample(start)).unwrap();
        let now = start + chrono::Duration::minutes(130);
        let c = current(&series, now).unwrap();
        assert_eq!(c.time, start + chrono::Duration::hours(2));
        assert_eq!(c.wind_speed, Some(18.0), "m/s → km/h");
        let h = hourly(&series, now);
        assert_eq!(h.len(), 48);
        assert_eq!(h[0]["condition"], "sunny");
        let d = daily(&series, now, chrono_tz::UTC);
        assert_eq!(d[0]["condition"], "rainy", "midday condition");
        assert_eq!(d[0]["temperature"], json!(16.0));
        assert_eq!(d[0]["precipitation"], json!(9.0), "18 rainy hours × 0.5 mm");
        assert_eq!(d[1]["condition"], "lightning-rainy");
        assert_eq!(d.last().unwrap()["condition"], "snowy");
        assert!(parse("{}").is_err());
    }

    #[tokio::test]
    async fn entity_and_service() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = sample(Utc::now() - chrono::Duration::hours(1));
        let seen = Arc::new(Mutex::new(String::new()));
        let s2 = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                *s2.lock() = String::from_utf8_lossy(&buf[..n]).into_owned();
                let resp = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nlast-modified: Mon, 07 Dec 2026 10:00:00 GMT\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let (h, _d) = hub();
        let _c = setup(&h, &Met, "met", "m1", json!({"x_base_url": format!("http://127.0.0.1:{port}/forecast"), "latitude": 52.376543, "longitude": 4.894321})).await.unwrap();
        wait_for(|| state(&h, "weather.forecast_home") != "<none>" && state(&h, "weather.forecast_home") != "unknown", "weather state").await;
        assert_eq!(state(&h, "weather.forecast_home"), "sunny");
        assert_eq!(attr(&h, "weather.forecast_home", "wind_speed_unit"), json!("km/h"));
        let req = seen.lock().clone();
        assert!(req.contains("lat=52.38") && req.contains("lon=4.89") && req.contains("alfred-hub/"), "{req}");
        let r = call(&h, "weather", "get_forecasts", json!({"entity_id": "weather.forecast_home", "type": "hourly"})).await.unwrap();
        assert!(!r.response["weather.forecast_home"]["forecast"].as_array().unwrap().is_empty());
        assert!(call(&h, "weather", "get_forecasts", json!({"entity_id": "weather.forecast_home", "type": "twice_daily"})).await.is_err());
    }
}
