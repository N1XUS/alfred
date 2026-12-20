//! What the AI providers are asked for and what it costs (docs/ai-costs.md).
//!
//! Every successful answer passes [`Meter::record`] (called by [`super::provider::complete`]'s requests), so
//! chat, drafts, savings tips, setup and floor plans all count. Costs are estimates: the token counts the
//! provider reports times its public list price, in US dollars. Models at home cost nothing and are not
//! counted; a custom server or an unknown model counts requests and tokens without a price.

use crate::core::Hub;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

const K_USAGE: &str = "ai/usage";
/// Months kept, the current one included.
const KEEP_MONTHS: usize = 13;

/// US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Price {
    input: f64,
    cached: f64,
    cache_write: f64,
    output: f64,
}

/// Prompts longer than `over` tokens cost `input` × (cache too) and `output` × the normal price.
#[derive(Debug, Clone, Copy)]
struct Long {
    over: u64,
    input: f64,
    output: f64,
}

const OPENAI_LONG: Long = Long { over: 272_000, input: 2.0, output: 1.5 };

/// Public list prices, checked 2026-12-20:
/// <https://platform.claude.com/docs/en/about-claude/pricing>, <https://developers.openai.com/api/docs/pricing>.
fn price_of(kind: &str, model: &str) -> Option<(Price, Option<Long>)> {
    // (input, cached input, output); a cache write costs 1.25 × input where it is billed.
    let p = |input: f64, cached: f64, output: f64| Price { input, cached, cache_write: input * 1.25, output };
    let m = undated(model);
    Some(match kind {
        "anthropic" => match m {
            "claude-fable-5-2" | "claude-mythos-5-2" => (p(8.0, 0.2, 40.0), None),
            "claude-fable-5-1" | "claude-mythos-5-1" => (p(10.0, 0.25, 50.0), None),
            "claude-fable-5" | "claude-mythos-5" => (p(10.0, 1.0, 50.0), None),
            "claude-opus-5-5" => (p(4.0, 0.2, 20.0), None),
            "claude-opus-5" | "claude-opus-4-8" | "claude-opus-4-7" | "claude-opus-4-6" | "claude-opus-4-5" => (p(5.0, 0.5, 25.0), None),
            "claude-sonnet-5-5" => (p(2.0, 0.1, 10.0), None),
            "claude-sonnet-5" => (p(2.0, 0.2, 10.0), None),
            "claude-sonnet-4-6" => (p(3.0, 0.3, 15.0), None),
            "claude-haiku-5-5" => (p(0.1, 0.01, 0.5), Some(Long { over: 100_000, input: 5.0, output: 5.0 })),
            "claude-haiku-4-5" => (p(1.0, 0.1, 5.0), None),
            _ => return None,
        },
        "openai" => match m {
            "gpt-6.3-astra" | "gpt-6.2-astra" => (p(8.0, 0.4, 40.0), Some(OPENAI_LONG)),
            "gpt-6-astra" => (p(10.0, 1.0, 50.0), Some(OPENAI_LONG)),
            "gpt-6.2-sol" | "gpt-6.1-sol" => (p(2.0, 0.1, 10.0), Some(OPENAI_LONG)),
            "gpt-6-sol" => (p(2.0, 0.2, 10.0), Some(OPENAI_LONG)),
            "gpt-6.1-terra" => (p(1.0, 0.05, 5.0), Some(OPENAI_LONG)),
            "gpt-6-luna" => (p(0.1, 0.01, 0.5), Some(OPENAI_LONG)),
            "gpt-5.6-sol" => (p(5.0, 0.5, 30.0), Some(OPENAI_LONG)),
            "gpt-5.6-terra" => (p(2.0, 0.2, 12.0), Some(OPENAI_LONG)),
            "gpt-5.6-luna" => (p(0.2, 0.02, 1.2), Some(OPENAI_LONG)),
            "gpt-5.5" => (p(5.0, 0.5, 30.0), Some(OPENAI_LONG)),
            "gpt-5.4" => (p(2.5, 0.25, 15.0), Some(OPENAI_LONG)),
            "gpt-5.4-mini" => (p(0.75, 0.075, 4.5), None),
            "gpt-5.4-nano" => (p(0.2, 0.02, 1.25), None),
            "gpt-5.2" => (p(1.75, 0.175, 14.0), None),
            "gpt-5.1" => (p(1.25, 0.125, 10.0), None),
            "gpt-4.1" => (p(2.0, 0.5, 8.0), None),
            "gpt-4.1-mini" => (p(0.4, 0.1, 1.6), None),
            "gpt-4o" => (p(2.5, 1.25, 10.0), None),
            "gpt-4o-mini" => (p(0.15, 0.075, 0.6), None),
            _ => return None,
        },
        _ => return None,
    })
}

/// A model id without its snapshot date (`-20251001`, `-2026-05-01`).
fn undated(model: &str) -> &str {
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    if let Some((head, d)) = model.rsplit_once('-') {
        if digits(d, 8) {
            return head;
        }
        if let Some((rest, (y, m))) = head.rsplit_once('-').and_then(|(h, m)| h.rsplit_once('-').map(|(r, y)| (r, (y, m)))) {
            if digits(d, 2) && digits(m, 2) && digits(y, 4) {
                return rest;
            }
        }
    }
    model
}

/// Tokens one model was billed for in one answer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tokens {
    pub model: String,
    /// Whole prompt, the cached parts included.
    pub input: u64,
    pub cached: u64,
    pub cache_write: u64,
    /// Thinking included.
    pub output: u64,
}

impl Tokens {
    fn cost(&self, kind: &str) -> Option<f64> {
        let (p, long) = price_of(kind, &self.model)?;
        let (mi, mo) = long.filter(|l| self.input > l.over).map_or((1.0, 1.0), |l| (l.input, l.output));
        let plain = self.input.saturating_sub(self.cached + self.cache_write) as f64;
        let input = plain * p.input + self.cached as f64 * p.cached + self.cache_write as f64 * p.cache_write;
        Some((input * mi + self.output as f64 * p.output * mo) / 1e6)
    }
}

/// Read the tokens of a provider's answer. Anthropic may run a declined request again on another model:
/// each attempt is its own entry, at that model's price.
pub fn tokens_of(kind: &str, asked: &str, answer: &Value) -> Vec<Tokens> {
    let n = |v: &Value, p: &str| v.pointer(p).and_then(Value::as_u64).unwrap_or(0);
    let model = answer.get("model").and_then(Value::as_str).filter(|m| !m.is_empty()).unwrap_or(asked);
    let Some(usage) = answer.get("usage").filter(|u| u.is_object()) else {
        return vec![Tokens { model: model.into(), ..Default::default() }];
    };
    if kind != "anthropic" {
        return vec![Tokens {
            // Keep the id asked for when the answer names something without a price (an alias' snapshot, a proxy).
            model: if price_of(kind, model).is_some() { model } else { asked }.into(),
            input: n(usage, "/prompt_tokens"),
            cached: n(usage, "/prompt_tokens_details/cached_tokens"),
            cache_write: n(usage, "/prompt_tokens_details/cache_write_tokens"),
            output: n(usage, "/completion_tokens"),
        }];
    }
    let one = |u: &Value, model: &str| {
        let (cached, cache_write) = (n(u, "/cache_read_input_tokens"), n(u, "/cache_creation_input_tokens"));
        Tokens { model: model.into(), input: n(u, "/input_tokens") + cached + cache_write, cached, cache_write, output: n(u, "/output_tokens") }
    };
    let blocks = answer.get("content").and_then(Value::as_array);
    // Why a model declined: its `fallback` block, or the final refusal.
    let declined = |m: &str| -> Option<Option<&str>> {
        let hop = blocks
            .into_iter()
            .flatten()
            .find(|b| b["type"] == "fallback" && b.pointer("/from/model").and_then(Value::as_str) == Some(m))
            .map(|b| b.pointer("/trigger/category").and_then(Value::as_str));
        hop.or_else(|| (answer["stop_reason"] == "refusal" && m == model).then(|| answer.pointer("/stop_details/category").and_then(Value::as_str)))
    };
    let attempts: Vec<Tokens> = match usage.get("iterations").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        Some(a) => a.iter().map(|u| one(u, u.get("model").and_then(Value::as_str).unwrap_or(model))).collect(),
        None => vec![one(usage, model)],
    };
    attempts
        .into_iter()
        // A refusal before any output is billed for these categories only.
        .filter(|t| t.output > 0 || declined(&t.model).is_none_or(|c| matches!(c, Some("bio" | "frontier_llm" | "reasoning_extraction"))))
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
struct ModelUse {
    /// Who got the requests ([`super::share::sent_to`]).
    provider: String,
    model: String,
    requests: u64,
    input: u64,
    output: u64,
    cost: f64,
    /// Requests without a known price (not in `cost`).
    #[serde(default)]
    unpriced: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Month {
    /// `YYYY-MM` in the hub's time zone.
    month: String,
    models: Vec<ModelUse>,
}

impl Month {
    fn cost(&self) -> f64 {
        self.models.iter().map(|m| m.cost).sum()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Log {
    /// Oldest first.
    #[serde(default)]
    months: Vec<Month>,
    #[serde(default)]
    day: String,
    #[serde(default)]
    day_cost: f64,
    /// The month and limit people were told about.
    #[serde(default)]
    told: String,
}

impl Log {
    fn month(&self, month: &str) -> Option<&Month> {
        self.months.iter().find(|m| m.month == month)
    }
}

pub struct Meter {
    hub: Arc<Hub>,
    log: Mutex<Log>,
}

fn now(hub: &Hub) -> (String, String) {
    let t = hub.now_local();
    (t.format("%Y-%m").to_string(), t.format("%Y-%m-%d").to_string())
}

impl Meter {
    pub fn new(hub: Arc<Hub>) -> Arc<Self> {
        let log = hub.storage.get(K_USAGE).ok().flatten().unwrap_or_default();
        Arc::new(Self { hub, log: Mutex::new(log) })
    }

    /// Count one answer. `list_price`: the request went to the provider's own address, so its prices apply.
    pub fn record(&self, provider: &str, kind: &str, list_price: bool, tokens: &[Tokens]) {
        let (month, day) = now(&self.hub);
        let mut log = self.log.lock();
        if log.day != day {
            (log.day, log.day_cost) = (day, 0.0);
        }
        if log.month(&month).is_none() {
            log.months.push(Month { month: month.clone(), models: vec![] });
            let extra = log.months.len().saturating_sub(KEEP_MONTHS);
            log.months.drain(..extra);
        }
        for t in tokens {
            let cost = if list_price { t.cost(kind) } else { None };
            log.day_cost += cost.unwrap_or(0.0);
            let Some(m) = log.months.iter_mut().find(|m| m.month == month) else { continue };
            let i = m.models.iter().position(|u| u.provider == provider && u.model == t.model).unwrap_or_else(|| {
                m.models.push(ModelUse { provider: provider.into(), model: t.model.clone(), ..Default::default() });
                m.models.len() - 1
            });
            let u = &mut m.models[i];
            u.requests += 1;
            u.input += t.input;
            u.output += t.output;
            u.cost += cost.unwrap_or(0.0);
            u.unpriced += u64::from(cost.is_none());
        }
        if let Err(e) = self.hub.storage.set(K_USAGE, &*log) {
            tracing::warn!("ai: saving usage: {e:#}");
        }
    }

    /// Spent this month, in US dollars.
    pub fn month_cost(&self) -> f64 {
        self.log.lock().month(&now(&self.hub).0).map_or(0.0, Month::cost)
    }

    /// Whether people still have to be told that this limit is reached this month (true once per limit).
    pub fn tell(&self, limit: f64) -> bool {
        let key = format!("{} {limit:.2}", now(&self.hub).0);
        let mut log = self.log.lock();
        if log.told == key {
            return false;
        }
        log.told = key;
        if let Err(e) = self.hub.storage.set(K_USAGE, &*log) {
            tracing::warn!("ai: saving usage: {e:#}");
        }
        true
    }

    /// `GET /api/ai/usage`.
    pub fn view(&self, limit: Option<f64>) -> Value {
        let (month, day) = now(&self.hub);
        let log = self.log.lock();
        let this = log.month(&month).cloned().unwrap_or_default();
        let cost = this.cost();
        let mut models = this.models;
        models.sort_by(|a, b| b.cost.total_cmp(&a.cost).then(b.requests.cmp(&a.requests)));
        json!({
            "month": month,
            "currency": "USD",
            "cost": cost,
            "today": if log.day == day { log.day_cost } else { 0.0 },
            "limit": limit,
            "limit_reached": limit.is_some_and(|l| cost >= l),
            "unpriced": models.iter().map(|m| m.unpriced).sum::<u64>(),
            "models": models,
            "earlier": log.months.iter().rev().filter(|m| m.month != month).map(|m| json!({ "month": m.month, "cost": m.cost() })).collect::<Vec<_>>(),
        })
    }
}

/// Cost (today, this month) for the evening brief; `None` when today cost less than a cent.
pub fn today_and_month(hub: &Hub) -> Option<(f64, f64)> {
    let log: Log = hub.storage.get(K_USAGE).ok().flatten()?;
    let (month, day) = now(hub);
    (log.day == day && log.day_cost >= 0.005).then(|| (log.day_cost, log.month(&month).map_or(0.0, Month::cost)))
}

/// "$1.20"
pub fn usd(v: f64) -> String {
    format!("${v:.2}")
}

/// Assumptions of [`monthly_estimate`]: messages a day, provider requests per message (look-ups), and per
/// request the conversation and looked-up data sent along and the tokens written.
pub const EST_MESSAGES_A_DAY: u64 = 10;
const EST_REQUESTS: u64 = 3;
const EST_CONTEXT: u64 = 2_000;
const EST_OUTPUT: u64 = 400;

/// Rough monthly cost of a model for a home that sends [`EST_MESSAGES_A_DAY`] messages a day, when every
/// request carries `fixed` characters of instructions, tools and home data. `None`: no known price.
pub fn monthly_estimate(kind: &str, model: &str, fixed: usize) -> Option<f64> {
    // About 3 characters per token with current tokenizers (JSON heavy text).
    let t = Tokens { model: model.into(), input: fixed as u64 / 3 + EST_CONTEXT, output: EST_OUTPUT, ..Default::default() };
    t.cost(kind).map(|c| c * (EST_MESSAGES_A_DAY * 30 * EST_REQUESTS) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }
    fn cost(kind: &str, model: &str, v: Value) -> f64 {
        tokens_of(kind, model, &v).iter().map(|t| t.cost(kind).unwrap()).sum()
    }

    #[test]
    fn anthropic_cache_and_plain_input_are_separate() {
        let v = json!({ "model": "claude-opus-5-5", "stop_reason": "end_turn", "content": [], "usage":
            { "input_tokens": 1_000_000, "cache_read_input_tokens": 1_000_000, "cache_creation_input_tokens": 1_000_000, "output_tokens": 1_000_000 } });
        close(cost("anthropic", "claude-opus-5-5", v), 4.0 + 0.2 + 5.0 + 20.0);
    }

    #[test]
    fn openai_input_includes_the_cached_part() {
        let v = json!({ "model": "gpt-4.1-mini-2025-04-14", "usage":
            { "prompt_tokens": 1_000_000, "completion_tokens": 1_000_000, "prompt_tokens_details": { "cached_tokens": 500_000 } } });
        close(cost("openai", "gpt-4.1-mini", v), 0.2 + 0.05 + 1.6);
    }

    #[test]
    fn long_prompts_cost_more() {
        let t = |input| Tokens { model: "claude-haiku-5-5".into(), input, output: 1000, ..Default::default() }.cost("anthropic").unwrap();
        close(t(100_000), 0.01 + 0.0005);
        close(t(100_001), 100_001.0 * 0.5 / 1e6 + 0.0025);
    }

    #[test]
    fn declined_attempts_follow_the_billing_rules() {
        let answer = |category: &str| {
            json!({ "model": "claude-opus-4-8", "stop_reason": "end_turn",
                "content": [{ "type": "fallback", "from": { "model": "claude-opus-5-5" }, "to": { "model": "claude-opus-4-8" }, "trigger": { "type": "refusal", "category": category } }],
                "usage": { "input_tokens": 400, "output_tokens": 200, "iterations": [
                    { "type": "message", "model": "claude-opus-5-5", "input_tokens": 500, "output_tokens": 0 },
                    { "type": "fallback_message", "model": "claude-opus-4-8", "input_tokens": 400, "output_tokens": 200 }] } })
        };
        let models = |c| tokens_of("anthropic", "claude-opus-5-5", &answer(c)).into_iter().map(|t| t.model).collect::<Vec<_>>();
        assert_eq!(models("cyber"), ["claude-opus-4-8"], "not billed before output");
        assert_eq!(models("bio"), ["claude-opus-5-5", "claude-opus-4-8"]);
        // No fallback: the refusal stands, and is free.
        let refused = json!({ "model": "claude-haiku-5-5", "stop_reason": "refusal", "stop_details": { "category": null }, "content": [], "usage": { "input_tokens": 400, "output_tokens": 0 } });
        assert!(tokens_of("anthropic", "claude-haiku-5-5", &refused).is_empty());
    }

    #[test]
    fn model_ids_with_dates_have_a_price() {
        assert_eq!(undated("claude-haiku-4-5-20251001"), "claude-haiku-4-5");
        assert_eq!(undated("gpt-4o-2024-08-06"), "gpt-4o");
        assert_eq!(undated("claude-opus-5-5"), "claude-opus-5-5");
        assert!(price_of("openai", "my-own-model").is_none() && price_of("ollama", "qwen3:4b").is_none());
        for p in ["anthropic", "openai"] {
            assert!(price_of(p, super::super::default_model(p)).is_some(), "the default model of {p} needs a price");
        }
    }

    #[test]
    fn counts_per_month_and_model() {
        let (st, d) = crate::core::storage::Storage::temp();
        let hub = Hub::new(st, d.path().to_owned()).unwrap();
        // A year and more of earlier months: only the newest are kept.
        let old: Vec<Value> = (1..=14).map(|i| json!({ "month": format!("2001-{i:02}"), "models": [] })).collect();
        hub.storage.set(K_USAGE, &json!({ "months": old })).unwrap();
        let m = Meter::new(hub.clone());
        let t = |model: &str| Tokens { model: model.into(), input: 1_000_000, output: 0, ..Default::default() };
        assert!(today_and_month(&hub).is_none());
        m.record("Anthropic", "anthropic", true, &[t("claude-opus-5-5")]);
        m.record("Anthropic", "anthropic", true, &[t("claude-opus-5-5")]);
        // The same model behind someone else's server: no list price.
        m.record("proxy.example", "anthropic", false, &[t("claude-opus-5-5")]);
        let v = Meter::new(hub.clone()).view(Some(5.0));
        close(v["cost"].as_f64().unwrap(), 8.0);
        close(v["today"].as_f64().unwrap(), 8.0);
        assert_eq!((v["limit_reached"].as_bool(), v["unpriced"].as_u64()), (Some(true), Some(1)));
        assert_eq!(v["models"].as_array().unwrap().len(), 2);
        assert_eq!((v["models"][0]["requests"].as_u64(), v["models"][0]["input"].as_u64()), (Some(2), Some(2_000_000)));
        assert_eq!(v["earlier"].as_array().unwrap().len(), KEEP_MONTHS - 1);
        assert_eq!(today_and_month(&hub), Some((8.0, 8.0)));
        assert!(m.tell(5.0) && !m.tell(5.0) && m.tell(10.0), "told once per limit");
    }
}
