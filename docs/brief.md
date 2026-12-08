# Daily brief ("What Alfred did")

Goal (pillars 2 + 3): what Alfred does on its own is visible, explained and undoable; repeated overrides become a question, not silent annoyance.

## What's in it
- Last 24 h of automation runs that changed something (incl. learned `learned_*` routines), newest first, max 20. Each: what changed ("Turned on Floor lamp and Kitchen spots, closed Blinds"), why (automation description, else trigger in words: "Scheduled for 07:00", "Hall motion changed", "At sunset"), time, Undo.
- Left out: runs that changed nothing, runs started by hand (`automation.trigger`, source `manual`), heating/schedule commands (counted only).
- Heating line (when heating is set up): today's cost and saving vs keeping every room at target all day, adjustments in 24 h.
- Attention: an automation overridden ≥2× in 7 days (Undo here, or changed back by hand within 30 min) → "Pause it" / "Tell Alfred what to change" (prefills the composer) / "Keep it" (stops asking 30 days).
- `new` = items after the user's last look (`brief/seen` per user); opening the card marks seen.

## How runs are tracked (`crates/alfred/src/brief.rs`)
- Bus listener: `automation_triggered` (context = run) → pending entry. `call_service` in that context or a child links the call + remembers targets. `state_changed` in a linked context, or on a target within 20 s in a context with no user (device reporting back), records `from` (scene-format snapshot for undo) / `to`.
- A person's change never links by target (only by context), so a quick manual switch-back counts as a revert, not as part of the run.
- Undo = `apply_scene_states` with the before-snapshots in the user's context; only within 24 h, once.
- kv: `brief/log` (7 days, ≤300 entries), `brief/seen`, `brief/keep`. Pending runs in memory (lost on restart; runs in flight then are not listed).

## Interfaces
- Services (AI/MCP tools): `brief.get`, `brief.undo {id}`, `brief.seen`, `brief.pause {automation}`, `brief.keep {automation}`. `undo` / `pause` count as sensitive for the AI (undo can unlock / open); `undo` / `pause` / `keep` admin-only on `/api/services`.
- REST: `docs/api.md` → `/api/brief`.
- UI: summary line part "Alfred did N things" (new items) / "Alfred has a question" (attention); row "What Alfred did" in the summary card → `BriefCard` (`ui/src/components/home/BriefCard.tsx`, `ui/src/lib/brief.ts`), refreshed every 2 min.

## Not yet
- Per-decision € for heating (planner decisions aren't logged; only today's total saving).
- Push / evening notification of the brief; AI conversation opening with it.
- Learned-routine override detection (`learning`) and this one are separate counters.
