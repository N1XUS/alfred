# Templates

Jinja templates, Home Assistant flavour, rendered by the hub (`crates/alfred/src/template.rs`, minijinja).

## Engine

- Hub functions: `states`, `state_attr`, `is_state`, `is_state_attr`, `has_value`, `now`, `utcnow`, `as_timestamp`, `as_datetime`, `area_entities`, `area_name`, `iif`, `expand`; filters `float`/`int`/`bool` (HA defaults), `timestamp_custom`, `multiply`, `is_defined`; plus every minijinja builtin (functions, filters, tests).
- Globals: `states` (callable + `states.<domain>.<id>`), `trigger` (automations only).
- Values: state objects (`state`, `attributes`, `entity_id`, `last_changed`, `last_updated`), datetimes (`year` … `time`, `strftime()`, `isoformat()`, `timestamp()`).
- Not supported (vs HA): `area_id`, `floor_*`, `device_*`, `label_*`, `distance`, `closest`, `relative_time`, regex filters.
- Limits for user-supplied templates (REST, WS, AI): 2 M instructions (fuel), 256 KiB output, 5 s. Non-admins see only entities they may view (hidden = `unknown`).
- Errors carry a position: `TemplateError { message, line, range }`; REST / WS add `line`, `start`, `end` (UTF-8 byte offsets in the template).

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
