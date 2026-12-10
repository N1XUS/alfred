# zigbee-extract

Build/CI-time tool. Never runs on the hub (no Node on the Pi). Loads every device definition from the published
[`zigbee-herdsman-converters`](https://www.npmjs.com/package/zigbee-herdsman-converters) npm package (MIT) and
dumps it as data. Feeds `docs/design/native-zigbee-coverage.md` (phase-0 go/no-go) and later the Rust device DB.

- Pinned: `zigbee-herdsman-converters@26.141.0` (`package.json` + `package-lock.json`).
- No network beyond `npm ci`; no device contact. `--ignore-scripts` is fine (package has no needed install scripts).
- Node ≥ 22 (tested on v26.5.1; package `engines` warns, works).

## Run

```sh
cd tools/zigbee-extract
npm ci --ignore-scripts
npm run extract        # -> defs.json (~18 MB, gitignored, do not commit)
npm run report         # -> out/report.md, out/summary.json (small, committed)
```

## How it works (`extract.js`)

- Wraps every exported function of `dist/lib/*.js` before device files load → each modernExtend object is tagged
  with `{name, args}`; inner tag kept, so vendor extends that just return a base block are recognised as aliases
  (shape signature check rejects wrappers that mutate the object).
- Wraps `tuya.valueConverterBasic.*` factories; named `tuya.valueConverter.*` whose closures share source with a
  factory = `named-basic`.
- Identity map of all named converters in `converters/*` and `lib/*` → `module:path` names.
- Fingerprint predicates (`(manufacturerName) => …`) in extend args are evaluated per fingerprint → lookup table.
- `configure` functions run against a recording mock device/endpoint (bind, configureReporting, read, write,
  command); anything else touched → "complex".
- `prepareDefinition()` then `exposes({isDummyDevice: true}, {})` → full exposes JSON.
- Inline converters/extends get a hash of their function sources (reuse across definitions = file-local helper).

Per definition: `zigbeeModel`, `fingerprint`, `whiteLabel`, `vendor`, `model`, `description`, `exposes`, `options`,
legacy `fromZigbee`/`toZigbee` names, `extend` (name, args, fn-args flag, alias), `tuyaDatapoints` (dp, key,
converter kind), `configure` (ops), `onEvent`, `ota`.

## Classification (`report.js`)

Worst component wins:

| cat | meaning |
|---|---|
| a | only generic converters from `converters/{fromZigbee,toZigbee}` + data-only configure |
| b | + base `lib/modernExtend` blocks (or pure aliases), no function-valued args |
| c | + Tuya DP tables/extends with basic value converters (lookup, scale, divideBy, raw, …) |
| d1 | needs a named vendor block/converter or a file-local helper reused ≥ 2× (finite set → Rust quirks) |
| d2 | per-definition JS (one-off inline converters/extends, fn args, inline onEvent, dynamic exposes, complex configure) |

`--models a,b,c` overrides the user-device list.
