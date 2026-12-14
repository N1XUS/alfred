# Templates

Jinja templates, Home Assistant flavour, rendered by the hub (`crates/alfred/src/template.rs`, minijinja).

## Engine

- Hub functions: `states`, `state_attr`, `is_state`, `is_state_attr`, `has_value`, `now`, `utcnow`, `as_timestamp`, `as_datetime`, `area_entities`, `area_name`, `iif`, `expand`; filters `float`/`int`/`bool` (HA defaults), `timestamp_custom`, `multiply`, `is_defined`; plus every minijinja builtin (functions, filters, tests).
- Globals: `states` (callable + `states.<domain>.<id>`), `trigger` (automations only).
- Values: state objects (`state`, `attributes`, `entity_id`, `last_changed`, `last_updated`), datetimes (`year` … `time`, `strftime()`, `isoformat()`, `timestamp()`).
- Not supported (vs HA): `area_id`, `floor_*`, `device_*`, `label_*`, `distance`, `closest`, `relative_time`, regex filters.
- Non-admins see only entities they may view (hidden = `unknown`).
- Errors carry a position: `TemplateError { message, line, range, msg }`; REST / WS add `line`, `start`, `end` (UTF-8 byte offsets in the template); limit errors add `i18n` (`template.limit.*`).

## Limits (`template/limits.rs`, #45)

| Limit | User-supplied (REST, WS, AI) | Hub (automations, scripts, scenes, dashboards) |
|---|---|---|
| Instructions (fuel) | 2 M | 2 M |
| Result | 256 KiB | 256 KiB |
| One string (incl. `{% set %}` captures) | 1 MiB | 4 MiB |
| One list / map, `range()` | 100 000 items | 100 000 items |
| Built in all (strings, list slots ×8 B, emitted text; counted when made) | 16 MiB | 64 MiB |
| Size / nesting checks (items visited) | 2 M | 8 M |
| Value nesting stored in a namespace | 64 levels | 64 levels |
| Macro / `loop()` recursion (minijinja depth, ~5 per macro call) | 150 | 150 |
| Source / concurrent renders / wall clock | 32 KiB / 2 / 5 s | — |

- How: the hub compiles each template itself and rewrites the bytecode: `*`, `+`, `~` check result size first (strings, repeated / joined lists; lazy list views copied out); raw text goes through the size-counting formatter; `{% set x %}` captures size-checked; `ns.x = …` stored values: lists copied out, nesting ≤64
- Literal-only operations (`'x' * 10**8`, `[0] * 10**8`) are folded by minijinja while compiling → sizes estimated from the syntax tree first
- Growing builtin filters estimated before they run: `join`, `replace`, `indent`, `format` (every number in the format string counts as a width), `tojson` (indent ≤64), `pprint`, `string`, `escape`, `batch` / `slice` (count), `split` / `lines` (pieces); every builtin filter's result checked (string length, list length)
- Hook names start with `alfred:` (not a valid identifier); variables with that prefix are dropped
- Compiled bytecode cached (LRU 128 by source, ≤8 KiB sources); an entry is reused only for limits its constants already passed; errors never cached (docs/event-pipeline.md)
- Error keys: `template.limit.work` (fuel, checks) · `output` · `memory` · `value` · `items` · `nesting` · `recursion` · `source` · `busy` (HTTP 429) · `timeout`

## Reference endpoint

- `GET /api/template/help` (any signed-in user): `{ entries: [{ kind, name, signature, example, returns, hub, alias_of?, description, i18n: { description } }] }`.
- `kind`: `function`, `filter`, `test`, `global`, `property`, `method`.
- Source: `crates/alfred/src/template/help.rs` `ENTRIES` — single source for editor completion, hover hints and the explain prompt.
- Descriptions: hub catalog keys `template.fn.*` (functions, globals), `template.filter.*`, `template.test.*`, `template.prop.*`, `template.method.*` in all 14 `hub.json`; aliases (`e`, `d`, `count`, `escaped`, `int` test, `equalto`, `lessthan`, `greaterthan`) share their target's key.
- Drift tests (`template::help::tests`): every engine global function (`ENV.globals()`) and every `env.add_filter` / `add_test` / `add_function` in `template.rs` is listed; every listed filter / test exists (`'x' is filter`); every key in every catalog, no braces.

## Editor (Developer tools › Template)

- `components/code/CodeEditor.tsx`: reusable CodeMirror 6 editor, lazy chunk (`cm.ts`), two-way `value` signal, `diagnostics`, `readOnly`, `onReady` handle (`insert`, `select`, `focus`). Line numbers, bracket matching + auto-close, undo/redo, active line, wrapping.
- Theme: app CSS tokens (`--field-background`, `--accent`, `--success`, `--muted`, `--danger`…) → light/dark follow the page. Content always `dir="ltr"`.
- Keyboard / a11y: labelled via `aria-labelledby`; hint under the editor (`aria-describedby`); Tab indents, **Esc then Tab** leaves; Ctrl+Space completion; **Ctrl/Cmd+I** shows the hint at the cursor; Esc hides it.
- Template mode (`components/code/jinja.ts`, StreamLanguage, no extra deps): highlights `{{ }}`, `{% %}`, `{# #}`, keywords, strings, numbers, calls, filters after `|`, tests after `is`, members.
- Completion (`lib/templateEditor.ts` `completionContext`, unit-tested):
  - names → functions + globals; after `|` → filters; after `is` / `is not` → tests; after `.` → properties / methods; `states.<domain>.<id>.` → state fields
  - entity ids inside `states('…')`, `is_state`, `state_attr`, `is_state_attr`, `has_value`, `area_name`, `expand('…', ['…'])` (detail: friendly name · state)
  - attributes of the first argument's entity in `state_attr(id, '…')`, `is_state_attr(id, '…')`
  - area ids in `area_entities('…')`; domains after `states.`; object ids after `states.<domain>.`
  - entities = the UI state store (already filtered by the hub to what the user may see)
- Hover hints: function / filter / test / member → signature, translated description, return type, example; entity id → friendly name, state, last changed (or "not found / not visible").
- Diagnostics: render error with range / line → squiggle + message (`errorRange`, byte → UTF-16 index); result panel unchanged.
- Helpers line: buttons insert snippets at the cursor (`states('')` with the cursor inside the quotes).
- Bundle (gzip / brotli), lazy, only on pages with an editor: core `@codemirror/*` ~94 / 81 KB, editor setup ~24 / 21 KB, template mode + helpers ~5 / 4 KB → ~122 / 106 KB; YAML mode +14 / 12 KB.
- Dashboard raw config modal (`RawConfigModal.tsx`) uses the same editor in YAML mode (`@codemirror/lang-yaml`); error line marked + "Go to line" selects it.

## Explain with Alfred

- Template tab question built by `templateExplainPrompt` (`lib/devExplain.ts`, unit-tested):
  - template, the hub's result or error
  - entities it names (quoted ids, `states.domain.id`) with friendly name, state, last change; ids the user can't see → "not found, or not visible to me"; `states.<domain>` → count + per-state summary + first 8 entities; cap 30 lines, rest counted
  - reference (signature + English description) of the functions / filters / tests it uses + list of other Alfred functions
  - asks: line-by-line meaning in this home with real names / values, mistakes and edge cases (unknown entity, unavailable states, text vs number, missing defaults), a fixed version, where to use it (automation triggers / conditions, notifications, template sensors, dashboards); answer in the UI language
- Other tabs keep the generic `explainPrompt`.
