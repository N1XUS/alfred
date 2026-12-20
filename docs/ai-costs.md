# What the assistant costs

Code: `crates/alfred/src/ai/usage.rs` (counting, prices, estimate), limit in `ai/mod.rs`; UI: `ui/src/components/AiUsagePanel.tsx` (Settings → Assistant)

## Counting

- Every answered request: chat rounds, drafts, insights, savings tips, setup description, floor plans
- Tokens from the provider's answer (`usage`) × public list price, US dollars; no tax, discounts or regional surcharges. The provider's bill counts
- Cached input, cache writes and long-prompt prices included; a Claude request answered by a fallback model is priced per attempt
- Models at home (docs/ai-privacy.md "Where it goes"): not counted
- Custom servers and unknown models: requests and tokens, no price ("no known price"), not in the total or the limit
- Requests that fail or time out report no tokens → not counted
- kv `ai/usage`: 13 months per provider + model, today's cost; months follow the hub's time zone. Erased with the AI settings
- Prices are a table in `usage.rs` (date in its comment). New model → add it there; the test `model_ids_with_dates_have_a_price` covers the defaults

## Monthly limit

- `monthly_limit` in `/api/ai/config` (US dollars, above 0; absent = none)
- Checked before each request and each chat round; a message under way gets one last request to sum up, so the cost can pass the limit a little
- At the limit: nothing is sent. Commands work offline, other messages answer with the reason; drafts, tips and floor plans fail with the same text. Admins get one notification per month and limit
- Limit needs a known price: a model without one never reaches it

## Models

- New setups: `claude-haiku-5-5` (Anthropic), `gpt-6-luna` (OpenAI), `qwen3:4b` (Ollama); larger ones by choice
- Settings saved without a model before this: Claude stays on `claude-opus-5-5`; OpenAI moves from `gpt-4.1-mini` (shut down 2027-01-14) to `gpt-6-luna`
- `gpt-6-luna` and `gpt-6-sol` accept tools in Chat Completions only with reasoning off → sent as `reasoning_effort: none`
- Estimate in the model list (`monthly_cost`): 10 messages a day, 3 requests each, this home's instructions + tools + home data, no cache

## Evening summary

- "AI cost about $0.12 today, $2.98 this month.": from 1 cent a day; never a reason to send by itself
