# Event pipeline — cost per state change (Pi 2)

Every `states.set` fans out to ~10 subscribers (automations, recorder, websocket, learning, brief, HomeKit, climate schedule, voice grammar, plugins). On a Pi 2 the per-change CPU + allocations matter.

## State changes
- `StateMachine` keeps `Arc<State>`; `state_changed` carries a typed `StateChange { entity_id, old_state, new_state: Option<Arc<State>> }` (shared with the machine, no copies) — `Event::state_changed`
- No JSON under the states write lock: `Event::data` (`EventData`) reads like a `serde_json::Value` (`ev.data["x"]`, `.get()`, `.to_value()`), built lazily, once per event, from the typed change
- `Event::state_change()` → `Option<&StateChange>` (borrow; one-time decode for events built from JSON, e.g. plugins / tests); `Event::changed_entity_id()` → entity without decoding
- Subscribers check the entity first (automation listeners, climate schedule, recorder exclude)
- Wire format unchanged, byte for byte: pinned by `core::states::tests::state_changed_wire_format_is_pinned` (struct form and the sorted `json!(event)` form)
- `StateMachine` helpers without cloning everything: `with(id, |s| …)`, `get_f64`, `filter`, `filter_map`, `snapshot` (shared `Arc`s), `domains`, `change_count`

## Websocket
- `Event::to_json()`: the event serialized once (`json!(event)` bytes), cached on the shared event
- `subscribe_events`: visibility check without serializing (`may_see`); message = cached text + id; only a viewer whose location privacy strips coordinates gets an own redacted copy
- `subscribe_entities`: state cloned only when it must be redacted; removed ids in a `HashSet`

## Automations
- `bus_listener`: per trigger `id` / `idx` computed once; state changes of entities no trigger reads dropped before any work (`state_filter`; any `event` trigger on `state_changed` / `*`, or a template without entity references, disables the filter)
- Template triggers + `wait_for_trigger`: referenced entities as a `HashSet`, computed once; other changes skip the render
- Definitions shared as `Arc<Automation>`; `trigger_with` locks once
- MQTT trigger topics: RAII `TriggerTopics`, per automation runtime (released on edit / disable / delete) and per `wait_for_trigger` (released when the run is aborted)
- Time trigger in the spring-forward gap → first instant after the gap (`local_instant`); time / sun / calendar listeners track the last fired instant instead of post-fire sleeps / clearing the calendar set at 2000

## Templates, MQTT
- Compiled templates: LRU of 128 by source (`template::cache`, sources ≤8 KiB); entry remembers the `Limits` its constants passed; other limits re-check; errors not cached; per-render guard / fuel / output limits unchanged
- MQTT discovery: `discovery::Payload` builds `value` / `value_json` once per message for all entities, availability sources and device triggers on the topic

## Recorder, storage
- Attribute size: estimated without serializing (`json_len_below`, stops at 512 B)
- Minute snapshot: states written only when `change_count` moved (heartbeat always); serialize + write in `spawn_blocking`; `snapshot_states()` (shutdown / backups) always writes
- Purge: history deleted entity by entity by key range (`purge_per_entity`, shared with `stats_short_purge`); logbook by range; no-op purge skips the commit

## Timing
- `cargo test -p alfred --release bench_state_changes -- --ignored --nocapture` (`automation/bench.rs`): 10k state changes (4 attrs), 20 automations (state + numeric_state + sentinel triggers, every 4th a template trigger), until all listeners have seen them
- Mac, release w/o LTO: before 1.43 s total (143 µs / change, `set()` 26 ms); after 54–65 ms (5.4–6.5 µs / change, `set()` 11–12 ms) → ~22× less work per change; biggest win = entity filter before decoding (most changes touch no automation), then no JSON under the lock
