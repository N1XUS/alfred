# Daily brief ("What Alfred did")

Goal (pillars 2 + 3): what Alfred does on its own is visible, explained and undoable; repeated overrides become a question, not silent annoyance.

## What's in it
- Last 24 h of automation runs that changed something (incl. learned `learned_*` routines), newest first, max 20. Each: what changed ("Turned on Floor lamp and Kitchen spots, closed Blinds"), why (automation description, else trigger in words: "Scheduled for 07:00", "Hall motion changed", "At sunset"), time, Undo.
- Also what people asked for (trust timeline): actions of Alfred's chat assistant (LLM tools or offline intents) and MCP clients. One entry per chat message ("Turned on Hall light and Porch light"), why = "You asked: “…”" — the words only for the person who asked; others see "Dana asked Alfred" / "Asked through Claude Desktop". Chat icon (assistant) / plug (MCP). Headline counts them ("…, 2 of them on request").
- Left out: runs that changed nothing, runs started by hand (`automation.trigger`, source `manual`), heating/schedule commands (counted only).
- Heating line (when heating is set up): today's cost and saving vs keeping every room at target all day, adjustments in 24 h.
- Smart moves (`docs/moves.md`): `moves {moves, saved, best}` = last 24 h from every feature (heating, EV charging, …); card lists each with its why; headline "Alfred timed N things for a better price." when nothing else happened. Evening summary adds "Best move: Garage charged the car 01:00–04:00 in the cheapest hours, ≈1.80 € saved." (biggest money saving today); a best move alone is enough to send. Sundays add "This week Alfred saved …", "About X went to waste, mostly …" (≥ 0.5) and the biggest savings tip (`docs/savings.md`); that alone is enough to send too.
- Attention: an automation overridden ≥2× in 7 days (Undo here, or changed back by hand within 30 min) → "Pause it" / "Tell Alfred what to change" (prefills the composer) / "Keep it" (stops asking 30 days).
- `new` = items after the user's last look (`brief/seen` per user); opening the card marks seen.

## Evening summary
- Once a day at `at` (default 20:00, hub time zone; skipped if the hub was off and it's >3 h late) → `notify.notify` (app + every configured target: ntfy, Telegram, Pushover, webhook) or one chosen `notify.<target>`.
- Text: "Alfred did 6 things today, 2 on request." + heating line (when heating used energy today) + first attention question + AI cost today and this month (from 1 cent a day, docs/ai-costs.md; never a reason to send). Title "Today at home" (+ "· Alfred has a question").
- Sent only when something happened today or a question is open; never filler. Counts and automation names only, never chat words (targets are outside services).
- Settings in kv `brief/evening` {enabled, at, service, last_sent}; on by default. UI: bottom of the brief card (admins): switch, time, target, tonight's preview, "Send now".

## How runs are tracked (`crates/alfred/src/brief.rs`)
- Bus listener: `automation_triggered` (context = run) → pending entry. `call_service` in that context or a child links the call + remembers targets. `state_changed` in a linked context, or on a target within 20 s in a context with no user (device reporting back), records `from` (scene-format snapshot for undo) / `to`.
- A person's change never links by target (only by context), so a quick manual switch-back counts as a revert, not as part of the run.
- Agents: `Toolbox::execute` fires `agent_action` (`brief::announce`) before any non-read tool (not `brief.*` / `ai.*`, not app-UI calls) in the call's context; the assistant gives every tool call of one message the same context (`Grant.call_ctx`, plus `Grant.request` = the message). Offline intents announce too. The message text never goes on the bus (any user can subscribe to events): handed over through an in-memory table keyed by context. Pending entry like a run; linked the same way.
- A person's change, by hand or through an agent they asked, also checks for reverts: asking Alfred to turn off what an automation just turned on counts as an override. Agent entries never raise attention themselves.
- Undo = `apply_scene_states` with the before-snapshots in the user's context; only within 24 h, once.
- kv: `brief/log` (7 days, ≤300 entries), `brief/seen`, `brief/keep`. Pending runs in memory (lost on restart; runs in flight then are not listed).

## Interfaces
- Services (AI/MCP tools): `brief.get`, `brief.undo {id}`, `brief.seen`, `brief.pause {automation}`, `brief.keep {automation}`, `brief.set_evening {enabled?, at?, service?}`, `brief.send_evening`. `undo` / `pause` / `send_evening` count as sensitive for the AI (undo can unlock / open; send messages outside); `undo` / `pause` / `keep` / `set_evening` / `send_evening` admin-only on `/api/services`.
- REST: `docs/api.md` → `/api/brief`.
- UI: summary line part "Alfred did N things" (new items) / "Alfred has a question" (attention); row "What Alfred did" in the summary card → `BriefCard` (`ui/src/components/home/BriefCard.tsx`, `ui/src/lib/brief.ts`), refreshed every 2 min.

## Not yet
- Undo is admin-only, also for what a non-admin asked for themselves.
- Config changes by agents (automations, areas, …) keep their own undo (`/api/ai/undo`, chat chip), not listed here.
- Tapping the evening message doesn't open the brief (no hub URL known to targets; no web push yet). AI conversation doesn't open with the brief.
- Learned-routine override detection (`learning`) and this one are separate counters.
