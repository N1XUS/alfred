# Replace a device

A sensor dies, the new one takes its place: entity ids, names, rooms, history, automations, scenes, dashboards and learning carry on. Code: `crates/alfred/src/replace/`.

## Use

- Add the new device to Alfred first.
- Device page → "Replace with…" (admins) → pick the new device (same kind first) → see what moves → Replace → Undo in the toast.
- Assistant / MCP: `device.replace` with `dry_run`, then for real; undo with `undo_change`.
- Old device stays in Alfred under the new one's former name; remove it when done.

## How

- Everything is keyed by entity id; integrations find their entities by `(platform, unique_id)`.
- Matched registry entries swap hardware identity: `platform`, `unique_id`, `device_id`. Entity id, name, room, aliases, icon, labels, options stay.
- Displayed name without an override: pinned as the entity's name, else it would become what the new hardware calls it.
- Devices swap names, and rooms when the old one has a room. Kept as `name_by_user`: integrations registering the device again do not overwrite it.
- References to the device id (device triggers / conditions / actions, `target.device_id`, blueprint inputs, quoted ids in templates, dashboards) → new id. A step naming an entity that stays on the old device keeps its device.
- Energy meters (`state_class: total*`): history point with `meter_replaced` → statistics take the new meter's first reading as baseline, no false consumption.

## Matching

- Same domain + device class + unit (+ entity category when class and unit are missing).
- One of each → pair. Several → closest unique id / name, only when clearly best from both sides.
- Entity without a state (disabled): only by an identical unique-id part.
- Not matched, listed with a reason: `no_match`, `ambiguous` (with `candidates`), `no_unique_id` (cannot be told apart from its entity id).

## Order and crash safety

1. Stop integrations / plugins holding the entities. Entities not traceable to one entry (MQTT, ESPHome, Z-Wave…): every entry of that platform.
2. Registry write: entities, devices and the journal `registry/replace_pending` in one transaction.
3. States of both ids → `unavailable`; references rewritten; undo recorded; journal removed.
4. Integrations set up again; new hardware reports under the old ids.
- Crash before 2: nothing changed. After 2: step 3 finished at next start (not in safe mode: kept for the start after).
- Reference that cannot be saved: in `failed`, the rest goes on.

## Undo

- Same swap back, from the undo list (last 20 changes, docs/mcp.md).
- Edits made since are kept: names, rooms, automation parts (only the device id goes back).
- Refused when an entity was removed or moved to other hardware since; the change stays in the list.
- Readings taken meanwhile stay under the entity id that recorded them.

## Refused

- Same device, unknown device, nothing matches, one connected through the other (`via_device`), phones.

## Service

- `device.replace {old_device_id, new_device_id, dry_run?}` (admin) → response:
  - `dry_run`, `old`, `new`: `{id, name, area_id, manufacturer, model}` as before the replacement
  - `pairs`: `[{entity_id, name, new_entity_id, new_name}]` (`new_entity_id`: the new device's id until now, the old hardware's afterwards)
  - `not_matched`: `{old, new}` of `[{entity_id, name, reason, candidates?}]`
  - `references`: `{automations, scripts, dashboards}` of `[{id, name}]`
  - `new_in_use`: `[{kind, id, name}]`, built on the new device's entities already; they follow the old hardware
  - real run also: `failed`, `undo_id`, `summary`, `ui_hint`

## Limits

- Device triggers (buttons): the device id changes, the trigger's `type` / `subtype` do not; another model may send other ones.
- Automations on an MQTT topic or an event with a hardware address in it: not rewritten.
- The new device's history from before stays under its former entity ids.
- Helpers counting a meter (utility meter) can see one step.
- Replacing a bridge does not move the devices behind it.

## Not yet

- Alfred suggesting a replacement on its own (a device gone for days, a similar one added).
- Moving a person to a new phone.
- Pairing ambiguous entities by hand.
