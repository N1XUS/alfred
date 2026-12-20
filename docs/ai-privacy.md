# What the assistant sends

Code: `crates/alfred/src/ai/share.rs` (levels, destination, preview); UI: `ui/src/components/AiSharePanel.tsx` (Settings → Assistant)

## Where it goes

- `sent_to` in `/api/ai/config`, on replies and stored messages: "Anthropic", "OpenAI" or the host name of a custom `base_url`; absent / null = stays home
- At home: Ollama default address, loopback, private network addresses, host names without a dot or ending in `.local`, `.localhost`, `.lan`, `.home.arpa`, `.internal`
- Ollama models with a cloud tag (`…:cloud`, `…-cloud`) count as "Ollama Cloud", also through a local server
- Unknown hosts count as outside
- Provider fails and the offline engine answers: `local` **and** `sent_to`, because the failed request may have arrived

## What goes out

| When | Sent |
|---|---|
| Every chat message | Instructions (incl. owner's extra instructions, local time), message + attachments, conversation so far, `<home_data>` with units and device counts, results of the tools the model calls |
| …with `share_overview` on, or a model at home | `<home_data>` also with home name, time zone, areas, up to 250 entities (id, name, state, area), learned summary |
| Automation draft | Request + entity ids, names, areas; no states |
| Insights (API only) | Areas, entities with states, automation names, logbook of the last 48 h |
| Savings tips | Energy figures, tariff, weather; no people or addresses; weekly while kept (docs/savings.md) |
| Setup interview | Typed home description |
| Floor plan reading | Picture or PDF + hint |

- `share_overview`: default off, also for settings saved before it existed
- Tool results respect the caller's permissions; credentials are removed
- Never sent: sentences answered by a `conversation` trigger, offline-only voice pipelines, anything when no provider is set
- External AI apps over MCP: own tokens and scopes, see docs/mcp.md

## Preview

- `GET /api/ai/preview` (admin): the real texts for the saved settings, built by the functions that send them
- New prompt with home data → build it in `share.rs` or add it to `preview`, and to the table above
