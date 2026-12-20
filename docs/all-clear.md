# House check ("All clear")

Is the house in order when everyone left or went to sleep? Code: `crates/alfred/src/all_clear.rs` (`look.rs` what, `track.rs` when). UI: home summary → "House check" (`ui/src/components/home/CheckCard.tsx`).

## What it looks at

- `lock`: lock not `locked` (also jammed, opening) → fix `lock.lock`.
- `cover`: cover of class garage / gate / door not `closed` → fix `cover.close_cover`.
- `opening`: door / window / garage_door / opening sensor `on`. No fix. Skipped when an open cover on the same device says the same.
- `plug`: switch `on` with ≥ 100 W on a power sensor of the same device → `switch.turn_off`. Same exclusions as the waste log (`docs/savings.md`): fridge, router, heating, chargers, …
- `light`: on → `light.turn_off`.
- `media`: playing, only when away → turn off, else stop, else pause (what the player supports).
- `alarm`: disarmed, only when away. Information, no fix.
- `unavailable`: lock, door / window sensor or garage / gate / door cover that does not answer: cannot tell, so never "all clear".
- Not looked at: blinds, water valves, groups (their members are), disabled entities, entities left out.
- Never unlocks, opens or disarms.

## By itself

- 5 min after the house became away or sleeping; once per departure, once per night.
- House: someone `home` → home (sleeping if `sensor.learned_house_state` says so); every person known and out → away; a person unknown, or no persons → the learned state. Unknown → nothing starts or ends.
- Home again = at least 2 min (GPS jitter is no return).
- Our own fix is not a return: "home" within 3 min of a fix, with no tracked person home, must last 50 min to count (the learned state takes a closing garage door for a person, for about 30 min).
- Hub restart: state kept in kv, no second message; a check still due waits its 5 min again (devices reconnect first). Very first reading ever = baseline, no message.
- Nothing found → silence. Found → one notification: inbox, phones, notification targets (ntfy, Telegram, …).
- Learned sleep is noticed about 20 min after the last activity; the message comes 5 min after that.

## Who is told what

- People who may see `sensor.learned_house_state` (an empty house is not news for guests). Each person: only what they may see, buttons only for what they may control.
- Notification targets (outside services): only "House check: 2 things to check. Details are in Alfred." Not that the house is empty, not which door is open. Nothing left to check → nothing sent there.
- Phone buttons: one per kind, 4 at most (lock, cover, plug, light, media). Valid 12 h, only for the latest notice and the entities it named. Fix runs as the phone's user; the phone then gets the result.
- Pushes and targets are English; inbox and card follow the reader's language.

## Fixing

- As the caller, through the normal permission path (`docs/security.md`); one call per entity, so one refusal does not stop the rest.
- Waits up to 20 s for the states, then reports: `fixed`, `failed` with `not_allowed` / `error` / `no_effect`.

## Services

- `house.check {mode?: away|sleeping}` → `{mode, all_clear, text, findings:[{kind, entity_id, name, area, state, watts, fix}], settings}` (`settings`: admins). Without `mode`: as the house is now.
- `house.fix {entities?, kinds?, mode?}` → `{ok, fixed, failed, skipped, left}`. Without entities / kinds: everything the caller may control. Through AI / MCP: sensitive, asks first.
- `house.check_settings {away?, sleeping?, exclude?, auto_fix?}` (admin) → settings. Without fields: read.
- `house.check` / `house.fix` need access to the whole home: people limited to some rooms have no house check.

## Settings

- On the card, admins only: when everyone left / when the house goes to sleep (both on), fix without asking per kind (none by default; only for the check that runs by itself), leave out per entity.
- kv: `house/all_clear/settings`, `track`, `last`.
