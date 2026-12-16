//! AI savings tips: a compact summary of the home's energy data goes to the configured AI provider,
//! which answers with up to 5 tips backed by that data (each with a monthly estimate when it can make
//! one, and a request the user can hand to Alfred to act on it).
//!
//! Sent: the last 30 days of the savings ledger (heating cost vs a plain thermostat, per-room cost,
//! target and outdoor means, smart-move savings per feature), the tariff, the average grid use per
//! hour of day and per tracked device (14 days), the biggest power draws right now (names + watts),
//! chargers, the weather forecast for the next 7 days (per day: low / high temperature, rain, wind,
//! condition; from the first `weather.*` entity) and the tips the built-in rules already give. No
//! addresses, people or presence.
//!
//! Run on request (`savings.analyze`, admin) and then again weekly while the result is kept
//! (`savings/ai`). Tips join the report's list as kind `ai` and can be hidden like the others.

use super::*;
use crate::core::statistics::{self, Period};
use anyhow::bail;
use futures::future::BoxFuture;
use parking_lot::Mutex;

pub const K_AI: &str = "savings/ai";
const REFRESH_DAYS: i64 = 7;
const MAX_TIPS: usize = 5;

/// `(system, prompt) → JSON` with the configured AI provider (set by `main`).
pub type Analyst = Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<Value>> + Send + Sync>;
static ANALYST: Mutex<Option<Analyst>> = Mutex::new(None);

pub fn set_analyst(a: Analyst) {
    *ANALYST.lock() = Some(a);
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stored {
    pub at: Option<DateTime<Utc>>,
    pub tips: Vec<AiTip>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiTip {
    pub title: String,
    pub why: String,
    pub monthly: Option<f64>,
    pub ask: String,
}

pub fn stored(hub: &Hub) -> Stored {
    hub.storage.get(K_AI).ok().flatten().unwrap_or_default()
}

fn id_of(title: &str) -> String {
    let h = title.to_lowercase().bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("ai:{:08x}", h as u32)
}

/// Stored AI tips as report tips.
pub fn tips(hub: &Hub, unit: &str) -> Vec<Tip> {
    stored(hub)
        .tips
        .into_iter()
        .map(|t| Tip {
            id: id_of(&t.title),
            kind: "ai".into(),
            title: t.title,
            why: t.why,
            monthly: t.monthly,
            unit: unit.to_owned(),
            action: super::action(super::ask_alfred(), Some(crate::integrations::heating::said::Said { en: t.ask, ..Default::default() }), None),
            i18n: Value::Null,
        })
        .collect()
}

pub const SYSTEM: &str = "You are the energy analyst of Alfred, a home assistant that runs a private home. \
You get a JSON summary of one home's energy data. Find the best ways for this household to spend less, \
backed by numbers in the data. Rules:\n\
- At most 5 tips, biggest saving first. Fewer is fine; none is fine when the data shows nothing.\n\
- Each tip must follow from the data: name the room, device or hours it is about and quote the numbers in `why`.\n\
- Never repeat or reword a tip listed in `existing_tips`.\n\
- `monthly`: estimated money saved per month in the given currency, from the data (show the arithmetic briefly in `why`); null when it cannot be estimated honestly.\n\
- `ask`: one short request the user can send to Alfred to act on the tip (e.g. \"Turn the dehumidifier off from 23:00 to 07:00\").\n\
- Plain words for a non-technical reader, no jargon, no hedging, one or two sentences in `why`.\n\
- Use `forecast` (next days' weather) for tips about the coming week: a cold spell (heat ahead in the cheaper hours, check draughty rooms), mild or sunny days (lower targets, run big loads at midday), rain (no watering). Compare it with `avg_outdoor_c` of the past days.\n\
- Do not invent devices, rooms or prices that are not in the data.\n\
Reply with ONLY a JSON object: {\"tips\": [{\"title\": \"…\", \"why\": \"…\", \"monthly\": number|null, \"ask\": \"…\"}]}";

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// What the AI sees (see the module docs).
pub fn summary(hub: &Hub, now: DateTime<Utc>) -> Value {
    let tz = hub.core_config().tz();
    let today = now.with_timezone(&tz).date_naive();
    let from = (today - Duration::days(30)).to_string();
    let days: Vec<Day> = load(hub).into_iter().filter(|d| d.date >= from).collect();
    let unit = days.iter().rev().find_map(|d| d.heating.as_ref().map(|h| h.unit.clone())).unwrap_or_else(|| "€".into());

    let daily: Vec<Value> = days
        .iter()
        .map(|d| {
            let feats: BTreeMap<&str, f64> = d
                .moves
                .iter()
                .filter(|(k, _)| k.as_str() != "heating")
                .map(|(k, m)| (k.as_str(), r2(m.saved.iter().filter(|a| a.money).map(|a| a.value).sum())))
                .collect();
            json!({"date": d.date, "heating_kwh": d.heating.as_ref().map(|h| r1(h.kwh)), "heating_cost": d.heating.as_ref().map(|h| r2(h.cost)),
                "plain_thermostat_cost": d.heating.as_ref().map(|h| r2(h.baseline)), "other_savings": feats})
        })
        .collect();

    // room id → (name, [(cost, kWh, target, outdoor) per day])
    type Room = (String, Vec<(f64, f64, f64, f64)>);
    let mut rooms: BTreeMap<String, Room> = BTreeMap::new();
    for d in &days {
        for (id, z) in d.heating.iter().flat_map(|h| &h.zones) {
            if z.n > 0 {
                rooms.entry(id.clone()).or_insert_with(|| (z.name.clone(), vec![])).1.push((z.cost, z.kwh, z.target, z.outdoor));
            }
        }
    }
    let rooms: Vec<Value> = rooms
        .values()
        .map(|(name, v)| {
            let k = v.len() as f64;
            let avg = |f: fn(&(f64, f64, f64, f64)) -> f64| v.iter().map(f).sum::<f64>() / k;
            json!({"room": name, "days": v.len(), "cost_per_day": r2(avg(|x| x.0)), "kwh_per_day": r1(avg(|x| x.1)), "avg_target_c": r1(avg(|x| x.2)), "avg_outdoor_c": r1(avg(|x| x.3))})
        })
        .collect();

    let tariff = crate::integrations::heating::runtime().map(|r| r.config().tariff);
    let energy = crate::energy::config(hub);
    let start = statistics::floor_hour(now) - Duration::days(14);
    let per_hour = |ids: &[String]| -> Option<Vec<f64>> {
        if ids.is_empty() {
            return None;
        }
        let stats = statistics::query(hub, ids, start, now, Period::Hour).ok()?;
        let mut sum = [0.0; 24];
        let mut n = [0u32; 24];
        for id in ids {
            for r in stats.get(id).and_then(Value::as_array).into_iter().flatten() {
                let (Some(s), Some(c)) = (r.get("start").and_then(Value::as_str), r.get("change").and_then(Value::as_f64)) else { continue };
                let Ok(t) = DateTime::parse_from_rfc3339(s) else { continue };
                let h = chrono::Timelike::hour(&t.with_timezone(&tz)) as usize;
                sum[h] += c;
                n[h] += 1;
            }
        }
        let days = (n.iter().max().copied().unwrap_or(0) / ids.len().max(1) as u32).max(1) as f64;
        (n.iter().any(|x| *x > 0)).then(|| sum.iter().map(|s| (s / days * 100.0).round() / 100.0).collect())
    };
    let name = |id: &str| {
        hub.states.get(id).and_then(|s| s.attributes.get("friendly_name").and_then(Value::as_str).map(str::to_owned)).unwrap_or_else(|| id.to_owned())
    };
    let devices: Vec<Value> = energy
        .devices
        .iter()
        .filter_map(|d| per_hour(std::slice::from_ref(d)).map(|h| json!({"device": name(d), "kwh_per_day": r2(h.iter().sum()), "kwh_by_hour": h})))
        .collect();

    let mut power: Vec<(String, f64)> = hub
        .states
        .domain("sensor")
        .into_iter()
        .filter_map(|s| {
            let u = s.attributes.get("unit_of_measurement").and_then(Value::as_str)?;
            let v = s.state.parse::<f64>().ok()?;
            let w = match u {
                "W" => v,
                "kW" => v * 1000.0,
                _ => return None,
            };
            (w >= 5.0).then(|| (s.attributes.get("friendly_name").and_then(Value::as_str).unwrap_or(&s.entity_id).to_owned(), w.round()))
        })
        .collect();
    power.sort_by(|a, b| b.1.total_cmp(&a.1));
    power.truncate(12);

    let smart: Vec<String> = hub
        .storage
        .get::<Vec<crate::smart_charge::Charger>>(crate::smart_charge::K_CONFIG)
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.switch)
        .collect();
    let chargers: Vec<Value> = hub
        .states
        .domain("switch")
        .into_iter()
        .filter(|s| s.entity_id.ends_with("_charging"))
        .map(|s| json!({"charger": name(&s.entity_id), "smart_charging": smart.contains(&s.entity_id)}))
        .collect();

    let existing: Vec<String> = rule_tips(hub, now).into_iter().map(|t| t.title).collect();
    json!({
        "currency": unit, "today": today.to_string(), "timezone": tz.name(),
        "tariff": tariff.map(|t| json!({"kind": t.kind, "standard_price": t.price, "cheaper_hours": t.windows, "unit": t.unit})),
        "heating_days": daily, "heating_rooms": rooms,
        "grid_kwh_by_hour_of_day": per_hour(&energy.grid_import), "devices": devices,
        "power_now_watts": power.into_iter().map(|(n, w)| json!({"name": n, "watts": w})).collect::<Vec<_>>(),
        "chargers": chargers, "existing_tips": existing,
    })
}

/// Daily forecast for the next 7 days from the first weather entity: daily when the entity offers it,
/// else its hourly forecast folded into local days.
pub async fn forecast(hub: &Arc<Hub>, now: DateTime<Utc>) -> Option<Value> {
    let tz = hub.core_config().tz();
    let entity = hub.states.domain("weather").into_iter().map(|s| s.entity_id).min()?;
    let get = |kind: &'static str| {
        let entity = entity.clone();
        async move {
            let mut data = serde_json::Map::new();
            data.insert("type".into(), json!(kind));
            let r = hub
                .call_service("weather", "get_forecasts", crate::core::Target::entities(vec![entity.clone()]), data, crate::core::Context::new())
                .await
                .ok()?;
            r.response.get(&entity)?.get("forecast")?.as_array().cloned().filter(|l| !l.is_empty())
        }
    };
    let f = |x: &Value, k: &str| x.get(k).and_then(Value::as_f64);
    let at = |x: &Value| x.get("datetime").and_then(Value::as_str).and_then(|t| DateTime::parse_from_rfc3339(t).ok()).map(|t| t.with_timezone(&tz));
    let today = now.with_timezone(&tz).date_naive();
    let days: Vec<Value> = if let Some(list) = get("daily").await {
        list.iter()
            .filter_map(|x| {
                let d = at(x)?.date_naive();
                (d >= today).then(|| json!({"date": d.to_string(), "low_c": f(x, "templow"), "high_c": f(x, "temperature"), "rain_mm": f(x, "precipitation"), "wind_kmh": f(x, "wind_speed"), "condition": x.get("condition")}))
            })
            .take(7)
            .collect()
    } else {
        let list = get("hourly").await?;
        // date → (low, high, rain, wind, condition counts)
        type DayWx = (f64, f64, f64, f64, BTreeMap<String, u32>);
        let mut by: BTreeMap<NaiveDate, DayWx> = BTreeMap::new();
        for x in &list {
            let (Some(t), Some(temp)) = (at(x), f(x, "temperature")) else { continue };
            let e = by.entry(t.date_naive()).or_insert((f64::INFINITY, f64::NEG_INFINITY, 0.0, 0.0, BTreeMap::new()));
            e.0 = e.0.min(temp);
            e.1 = e.1.max(temp);
            e.2 += f(x, "precipitation").unwrap_or(0.0);
            e.3 = e.3.max(f(x, "wind_speed").unwrap_or(0.0));
            if let Some(c) = x.get("condition").and_then(Value::as_str) {
                *e.4.entry(c.to_owned()).or_default() += 1;
            }
        }
        by.into_iter()
            .filter(|(d, _)| *d >= today)
            .take(7)
            .map(|(d, e)| json!({"date": d.to_string(), "low_c": r1(e.0), "high_c": r1(e.1), "rain_mm": r1(e.2.max(0.0)), "wind_kmh": r1(e.3), "condition": e.4.into_iter().max_by_key(|c| c.1).map(|c| c.0)}))
            .collect()
    };
    (!days.is_empty()).then(|| json!(days))
}

/// Keep the well-formed tips of an AI answer (at most `MAX_TIPS`).
pub fn parse(v: &Value) -> Result<Vec<AiTip>> {
    let list = v.get("tips").and_then(Value::as_array).ok_or_else(|| anyhow!("the answer has no tips list"))?;
    let s = |t: &Value, k: &str, max: usize| {
        t.get(k).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty() && x.chars().count() <= max).map(str::to_owned)
    };
    let out: Vec<AiTip> = list
        .iter()
        .filter_map(|t| {
            let monthly = match t.get("monthly") {
                None | Some(Value::Null) => None,
                Some(m) => Some(m.as_f64().filter(|x| x.is_finite() && (0.0..100_000.0).contains(x))?),
            };
            Some(AiTip { title: s(t, "title", 100)?, why: s(t, "why", 600)?, monthly: monthly.map(r2), ask: s(t, "ask", 240)? })
        })
        .take(MAX_TIPS)
        .collect();
    if out.is_empty() && !list.is_empty() {
        bail!("none of the tips in the answer were usable");
    }
    Ok(out)
}

/// Ask the AI for tips now and keep them.
pub async fn analyze(hub: &Arc<Hub>, now: DateTime<Utc>) -> Result<Stored> {
    let analyst = ANALYST.lock().clone().ok_or_else(|| anyhow!("AI is not set up. Pick a provider in Settings → AI to get tips from your data."))?;
    let mut data = summary(hub, now);
    data["forecast"] = forecast(hub, now).await.unwrap_or(Value::Null);
    let prompt = format!("Home energy data (JSON):\n{}", serde_json::to_string(&data)?);
    let answer =
        tokio::time::timeout(std::time::Duration::from_secs(180), analyst(SYSTEM.to_owned(), prompt)).await.map_err(|_| anyhow!("the AI took too long"))??;
    let s = Stored { at: Some(now), tips: parse(&answer)? };
    hub.storage.set(K_AI, &s)?;
    Ok(s)
}

/// Weekly refresh, only after someone asked once (a kept result exists).
pub async fn refresh_if_due(hub: &Arc<Hub>, now: DateTime<Utc>) {
    let due = stored(hub).at.is_some_and(|at| now - at >= Duration::days(REFRESH_DAYS));
    if due && ANALYST.lock().is_some() {
        if let Err(e) = analyze(hub, now).await {
            tracing::info!("savings: weekly AI tips skipped: {e:#}");
        }
    }
}

#[cfg(test)]
pub(crate) fn clear_analyst() {
    *ANALYST.lock() = None;
}
