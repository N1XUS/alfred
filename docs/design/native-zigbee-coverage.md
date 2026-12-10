# Native Zigbee: device-database coverage (phase 0 go/no-go)

Status: measured 2026-12-10. Parent: [native-zigbee-thread.md](native-zigbee-thread.md) §6.4, §9 phase-0 gate.
Question: how much of Z2M's device DB can Alfred reuse as **data** interpreted by Rust (no JS at runtime, Pi 2 armv7/1 GiB)?

## TL;DR

- Pure data (generic ZCL + base modernExtend blocks + Tuya DP tables): **50.1 %** of 4765 definitions (2386). Below the 60 % gate on its own.
- Plus a finite Rust quirk library: **top 10 named vendor blocks → 70.3 %**, top 20 → 71.7 %, top 60 → 75.9 %; all named/reused blocks (776) → 87.4 %.
- Never portable as data (per-definition JS): **12.6 %** of definitions (17.9 % weighted by white-labels; Tuya-heavy).
- User's devices: **1/6 pure data** (SNZB-02P); **6/6 with 7 Rust blocks** (3 Lumi, 1 Hue, IKEA light, Tuya on/off + its metering converter).
- Lights 45.5 % data → **92.8 %** with top-20 blocks (Hue/Ledvance/IKEA light wrappers). Weak even with top-20: climate/TRV 28 %, plugs w/ metering 48 %, remotes 49 %, energy meters 32 %.
- **Recommendation: GO, re-scoped** = native core + imported Z2M data + small Rust quirk library; Z2M integration stays for the long tail (§6).

## 1. Method

| Item | Value |
|---|---|
| Package | `zigbee-herdsman-converters@26.141.0` (npm `latest` 2026-12-10, MIT), deps `zigbee-herdsman ^11.4.0` |
| Install | `npm ci --ignore-scripts` in scratch; only network = npm registry; no device contact |
| Runtime | Node v26.5.1 (package `engines` warns ≤ 26.2; no effect) |
| Tool | `tools/zigbee-extract/extract.js` (dump), `report.js` (classify); outputs `tools/zigbee-extract/out/{report.md,summary.json}` |
| Dump | `defs.json` 17.6 MB raw / 1.3 MB gzip / 0.63 MB zstd-19 (not committed) |

Extraction (details: `tools/zigbee-extract/README.md`)
- Wrap every `dist/lib/*` export before loading `dist/devices/*` → each modernExtend object tagged `{name, args}`; inner tag kept → vendor extends that just return a base block (`lumi.addManuSpecificLumiCluster → m.deviceAddCustomCluster`) count as base; wrappers that mutate the object (`philips.m.light`) don't.
- Named converter identity map over `converters/*` + `lib/*`; inline converters hashed by function source.
- Tuya: `valueConverterBasic.*` factories wrapped; named `valueConverter.*` built from a factory detected by closure source.
- `(manufacturerName) => bool` args evaluated per fingerprint → lookup table (e.g. TS011F feature flags).
- `configure` run against a recording mock device: only bind/unbind/configureReporting/read/write/command → "data ops"; 1051/1074 configure fns are data-only.
- `prepareDefinition()` + `exposes({isDummyDevice:true})` → full exposes JSON.

Per-definition fields: `zigbeeModel`, `fingerprint`, `whiteLabel`, `vendor`, `model`, `description`, `exposes`, `options`, legacy fz/tz names, `extend` (name, args, fn-arg flag, alias), `tuyaDatapoints` (dp, key, converter kind), `configure` ops, `onEvent`, `ota`.

## 2. Categories (worst component wins)

| cat | rule | defs | % | % weighted (1+white-labels) |
|---|---|---|---|---|
| a | generic ZCL: only `converters/{fromZigbee,toZigbee}` converters + data-only configure | 468 | 9.8 | 8.5 |
| b | + base `lib/modernExtend` blocks (or pure aliases), no fn-valued args | 1613 | 33.9 | 29.8 |
| c | + Tuya DP tables / DP extends with basic converters (lookup, scale, divideBy, raw, …) | 305 | 6.4 | 6.5 |
| **a+b+c** | **portable as data** | **2386** | **50.1** | 44.8 |
| d1 | needs a named vendor block/converter, or a file-local helper reused ≥ 2× → finite Rust quirk set | 1780 | 37.4 | 37.3 |
| d2 | per-definition JS | 599 | 12.6 | 17.9 |

- Total 4765 definitions, 6075 incl. white-labels, 7756 zigbeeModel+fingerprint entries; 846 with OTA.
- No install-base data offline → all definitions weigh 1; white-label weighting shown as proxy.

d2 reasons (a definition can have several)

| reason | defs |
|---|---|
| inline one-off converter | 249 |
| inline Tuya DP converter (non-trivial `from`/`to`) | 133 |
| fn-valued extend arg (`m.poll` 30, `m.numeric.fzConvert` 24, `m.electricityMeter` 20, `tuyaOnOff` 17, `m.enumLookup` 10) | 131 |
| function `exposes` (endpoint-dependent) | 84 |
| one-off inline extend | 71 |
| inline `onEvent` | 27 |
| complex configure (device-specific logic) | 23 |

## 3. Quirk library curve (d1 → portable, greedy)

| blocks ported | last added | total coverage |
|---|---|---|
| 0 | — | 50.1 % |
| 1 | `philips.m.light` (588 defs) | 62.4 % |
| 2 | `ledvance.ledvanceLight` | 64.5 % |
| 3 | `tuya.modernExtend.tuyaOnOff` | 66.6 % |
| 4 | `ikea.ikeaLight` | 68.0 % |
| 5 | `tuya.modernExtend.tuyaLight` | 68.7 % |
| 10 | … `lumiZigbeeOTA`, Yale local lock helper, `tuya.vc.coverPosition`, `lumiLight`, `tuya.vc.tubularMotorDirection` | 70.3 % |
| 20 | … `lumi_specific`, `sunricher.externalSwitchType`, `tuya.fz.on_off_action`, `sunricher.minimumPWM`, `lumiPreventReset`, `lumi_action_multistate`, `lumi_basic`, `lumiOnOff`, `lumiElectricityMeter`, `develco.readGenBasicPrimaryVersions` | 71.7 % |
| 30 | | 73.2 % |
| 60 | | 75.9 % |
| all 776 | | 87.4 % |

- Knee at ~5–10 blocks (the light wrappers). After 20: ~5 defs per block → diminishing.
- 776 distinct blocks incl. file-local helpers; Aqara alone 140, Tuya platform 270.

## 4. Vendors

| vendor | defs | a | b | c | d1 | d2 | a+b+c % | +top-20 % | +all d1 % |
|---|---|---|---|---|---|---|---|---|---|
| IKEA | 101 | 0 | 16 | 0 | 84 | 1 | 15.8 | 81.2 | 99.0 |
| Philips/Signify | 613 | 0 | 2 | 0 | 610 | 1 | 0.3 | 95.9 | 99.8 |
| Aqara/Xiaomi | 195 | 0 | 6 | 0 | 181 | 8 | 3.1 | 26.7 | 95.9 |
| Tuya (vendor = Tuya) | 453 | 12 | 19 | 131 | 174 | 117 | 35.8 | 53.4 | 74.2 |
| Tuya platform (`_TZ*`/`TS0*`, any vendor) | 943 | 20 | 48 | 286 | 359 | 230 | 37.5 | 54.5 | 75.6 |
| Sonoff | 69 | 2 | 28 | 0 | 8 | 31 | 43.5 | 43.5 | 55.1 |
| Innr | 120 | 0 | 119 | 0 | 0 | 1 | 99.2 | 99.2 | 99.2 |
| Ledvance/Osram | 99 | 3 | 6 | 0 | 88 | 2 | 9.1 | 92.9 | 98.0 |
| Bosch | 19 | 1 | 1 | 0 | 14 | 3 | 10.5 | 10.5 | 84.2 |
| Danfoss | 3 | 0 | 0 | 0 | 0 | 3 | 0 | 0 | 0 |
| Schneider | 76 | 6 | 37 | 0 | 21 | 12 | 56.6 | 56.6 | 84.2 |
| Heiman | 84 | 36 | 13 | 1 | 28 | 6 | 59.5 | 59.5 | 92.9 |
| Moes | 51 | 0 | 4 | 10 | 25 | 12 | 27.5 | 47.1 | 76.5 |

- IKEA/Hue/Ledvance: d1 almost entirely = one light wrapper each (`ikeaLight` 66, `philips.m.light` 588, `ledvanceLight` 85) over `m.light` → cheap.
- Aqara: wide, shallow (140 blocks); top: `lumiZigbeeOTA` 131, `lumi_specific` 71, `lumiPreventReset` 60, `lumi_action_multistate` 51, `lumi_switch_power_outage_memory` 39, `lumi_basic` 37 → the 0xFCC0 / 0xFF01 TLV decoder is the core quirk (doc §6.4 escape hatch confirmed).
- Tuya: DP engine covers 131/453 strictly; 117 one-off JS (inline DP converters, dynamic exposes) = permanent gap. Schedules/thermostats dominate.
- Danfoss Ally (014G2461): d2 (inline converters + fn args) → hand-written Rust quirk if ever needed.
- Sonoff: d2 = file-local extends in `devices/sonoff.js` + `m.numeric` with `fzConvert`; SNZB-02P is clean b.

## 5. Device types (classified from exposes)

| type | defs | a+b+c % | +top-20 % | +all d1 % |
|---|---|---|---|---|
| light | 1759 | 45.5 | **92.8** | 97.4 |
| switch/relay | 712 | 54.8 | 68.1 | 87.5 |
| remote/button | 421 | 45.1 | 49.4 | 81.5 |
| plug w/ metering | 316 | 41.1 | 48.4 | 80.4 |
| temp/humidity/air | 293 | 77.5 | 77.8 | 87.7 |
| climate/TRV/thermostat | 255 | 28.2 | 28.2 | 58.0 |
| motion/presence | 229 | 69.4 | 70.3 | 83.4 |
| cover | 174 | 35.1 | 51.7 | 80.5 |
| contact | 124 | 68.5 | 72.6 | 92.7 |
| smoke/CO/gas | 94 | 61.7 | 61.7 | 85.1 |
| water leak | 69 | 78.3 | 82.6 | 91.3 |
| lock | 54 | 31.5 | 70.4 (Yale helper) | 79.6 |
| energy meter | 53 | 30.2 | 32.1 | 54.7 |

- Top-5 types (3501 defs = 73 %): 49.6 % data → ~77 % with top-20 blocks → 91.1 % with all d1.

## 6. User's devices

| device | definition | cat | blocks needed beyond data |
|---|---|---|---|
| SLZB-06 | coordinator, not in DB | — | ZNP layer (design §5.1) |
| Sonoff SNZB-02P | `sonoff#28` | **b** | none: `deviceAddCustomCluster(0xFC11)`, `battery`, `temperature`, `humidity`, `bindCluster(genPollCtrl)`, 2× `numeric` (calibration) |
| Aqara MCCGQ11LM (contact) | `lumi#68` | d1 | `lumi_basic` (0xFF01 TLV: battery/voltage/temp), `lumi_contact` |
| Aqara RTCGQ11LM (motion) | `lumi#60` | d1 | `lumi_basic`, `lumi_illuminance`; generic `occupancy_with_timeout` |
| Hue dimmer 324131092621 | `philips#379` | d1 | `philips.fz.hue_dimmer_switch` (manuSpecificPhilips 0xFC00 button events) |
| IKEA LED1545G12 | `ikea#0` | d1 | `ikea.ikeaLight` (= `m.light` + IKEA defaults) |
| Tuya TS011F_plug_1 (`_TZ3000_gjnozsaz`) | `tuya#245` | d1 | `tuya.modernExtend.tuyaOnOff` (+ `tuya.fz.TS011F_electrical_measurement`); fingerprint flags extracted as data |

- 7 blocks → 6/6 (100 %) of the user's devices; 3 of them in the global top-20 anyway.

## 7. Rust work for a + b + c (est.)

| component | covers | est. LOC |
|---|---|---|
| Definition matcher (zigbeeModel, fingerprint modelID/manufacturerName/endpoints, whiteLabel) + bundle loader (index → lazy load matched defs) | all | 300 |
| Expose model → Alfred entities (binary/numeric/enum/text/switch/light/cover/climate/lock/fan/composite, access bits, Z2M property names = unique_ids) | all | 1000–1300 |
| Configure-ops executor (bind, configureReporting, read, write, command) + reporting state | a, b | 250 |
| Generic converter table: 182 distinct `converters/*` names → shared Rust impls (most are thin aliases of block logic below; `ignore_*` = no-op) | a | 1000–1500 |
| `light` (onOff+level+color: brightness, color_temp, xy/hs, enhanced hue, transitions, color_mode, startup, level config, effects) | 864 | 800–1000 |
| `onOff` (+multi-endpoint, power_on_behavior), `identify` | 522 / 999 | 200 |
| `battery`, `deviceTemperature` | 513 | 150 |
| Measurement family: `temperature, humidity, pressure, illuminance, co2, pm25, soilMoisture, flow, windSpeed, occupancy` (measuredValue × scale) | ~650 | 250 |
| Generic attribute blocks `numeric, enumLookup, binary, text, actionEnumLookup` (cluster/attr/scale/lookup from args = data) | 405 / 383 / 281 | 400 |
| `iasZoneAlarm` (zoneStatus bits per zoneType), `iasWarning`, IAS ACE responses | 181 / 19 | 350 |
| `electricityMeter` (haElectricalMeasurement + seMetering, multiplier/divisor, phases), `gasMeter` | 237 | 400 |
| `commandsOnOff/LevelCtrl/ColorCtrl/Scenes/WindowCovering` → `action` events/device triggers | ~250 | 300 |
| `windowCovering` | 51 | 200 |
| `thermostat`, `thermostatUi`, `customLocalTemperatureCalibrationRange` | 42 | 500 |
| `lock` (+pin codes) | 5 (+20 legacy) | 300 |
| `fanControl`, `lightingBallast` | few | 120 |
| Infra blocks: `deviceEndpoints, deviceAddCustomCluster` (runtime custom cluster from data), `bindCluster, forcePowerSource, forceDeviceType, quirkCheckinInterval, quirkAddEndpointCluster, poll*, skipDefaultResponse, ignoreClusterReport, reconfigureReportingsOnDeviceAnnounce, writeTimeDaily, customTimeResponse, linkQuality` | ~900 | 400 |
| Tuya DP engine: manuSpecificTuya frames (dataRequest/Response/Report, types raw/bool/value/string/enum/bitmap, seq), time sync, magic packet, query; converters `lookup` (1011 uses), `divideBy/multiplyBy/scale/raw/trueFalse/thresholdBlocks/twosComplement` + named-basic (4382 DP uses) | 305 + DP part of d1 | 1200–1800 |
| **Total a+b+c** | **50.1 %** | **~7.5–10 kLOC** |
| Top-20 quirk blocks (Hue light ~400 incl. 0xFC03 native/effects; Ledvance/IKEA light ~100; tuyaOnOff ~300; tuyaLight ~150; Lumi 0xFCC0/0xFF01 TLV + actions + OTA ~500; Tuya cover/motor converters ~100; Sunricher/Develco ~150) | → 71.7 % | ~2–2.5 kLOC |
| User's remaining blocks (`lumi_contact`, `lumi_illuminance`, `hue_dimmer_switch`, `TS011F_electrical_measurement`) | user 6/6 | ~250 |

- 48 distinct base modernExtend blocks used; top 20 by use: identify 999, light 864, deviceAddCustomCluster 838, onOff 522, battery 513, deviceEndpoints 423, numeric 405, enumLookup 383, binary 281, temperature 239, electricityMeter 237, iasZoneAlarm 181, humidity 158, commandsOnOff 127, illuminance 123, forcePowerSource 102, commandsLevelCtrl 86, quirkCheckinInterval 62, occupancy 52, windowCovering 51.
- ZCL clusters needed (implicit in blocks + explicit in portable defs): genBasic, genPowerCfg, genDeviceTempCfg, genIdentify, genGroups, genScenes, genOnOff, genOnOffSwitchCfg, genLevelCtrl, genAlarms, genTime, genAnalog/Binary/Multistate Input/Output/Value, genPollCtrl, genOta, closuresDoorLock, closuresWindowCovering, hvacThermostat, hvacFanCtrl, hvacUserInterfaceCfg, lightingColorCtrl, lightingBallastCfg, msIlluminanceMeasurement, msTemperatureMeasurement, msPressureMeasurement, msFlowMeasurement, msRelativeHumidity, msOccupancySensing, msSoilMoisture, msCO2, pm25Measurement, msFormaldehyde, ssIasZone, ssIasAce, ssIasWd, seMetering, haElectricalMeasurement, haDiagnostic, manuSpecificTuya (+ ~40 vendor custom clusters as data via `deviceAddCustomCluster`). Matches the herdsman `cluster.ts` codegen plan (design §6.3).
- Consistent with design §6 estimate (15–25 kLOC total stack); device layer ≈ 10–12.5 kLOC of it.

## 8. Go / no-go

Thresholds (from design §6.4/§9, made concrete)

| gate | threshold | measured | verdict |
|---|---|---|---|
| Phase-0 re-scope trigger | data-only coverage ≥ 60 % | 50.1 % | **miss** (pure data) |
| Phase-0 re-scope trigger, with ≤ 20 Rust quirk blocks | ≥ 60 % | 71.7 % | pass |
| Phase-3 exit: definitions | ≥ 70 % | 70.3 % @ 10 blocks | reachable |
| Phase-3 exit: user's devices | ≥ 95 % (now: 100 %) | 6/6 @ 7 blocks | reachable |
| Phase-3 exit: lights | ≥ 90 % | 92.8 % @ 20 blocks | reachable |
| Long tail never as data (d2) | ≤ 20 % | 12.6 % (17.9 % weighted) | acceptable only with Z2M kept |

**Recommendation: GO, re-scoped (design Q2 answer = "native core + imported Z2M data, Z2M stays first-class").**
- Proceed to phase 1 (ZNP core). Phase 3 scope = a+b+c interpreters + top-20 quirk blocks + user's 4 extra blocks.
- Do **not** promise Z2M replacement: TRVs/thermostats (28 % @ top-20, 58 % even with every named block), energy meters (32 %), Tuya platform (55 % @ top-20), Danfoss, newer Sonoff devices stay on Z2M (Z2M can run on a 64-bit host after April 2027).
- Per-device support badge from the bundle: `native` (a/b/c or ported block), `partial` (d1 with missing block — generic ZCL fallback), `z2m-only` (d2).
- No-go triggers to re-check at next converter bump: a+b+c < 45 % or top-20 coverage < 65 % (format churn), or user-device blocks rewritten into one-off JS.

## 9. Caveats

- Equal weight per definition; real installs skew to IKEA/Hue/Aqara/Tuya → user-weighted coverage likely higher for lights, lower for Tuya.
- "b" ≠ free: Rust must match Z2M semantics of each block (rounding, precision options, calibration) to keep entity values identical.
- Configure analysis = one mock path; branches on read results unexplored. 23 complex configures flagged.
- Dynamic exposes evaluated on a dummy device (268 defs); per-endpoint variants may differ on real devices.
- File-local helper detection = identical function source; renamed copies count as one-off (d2 overstated, slightly).
- Tuya `lookup` with function maps counted as data (rare). Fn args other than `manufacturerName` predicates not evaluated.
- Category "a" includes `ignore_*` no-op converters; fine for coverage.

## 10. Next steps

1. Commit `tools/zigbee-extract` (done) → CI job on converter bumps: rerun, diff `out/summary.json`, fail on > 2 pt coverage drop.
2. Bundle schema v0: definitions (a/b/c/d1 only) + fingerprint index; zstd ≈ 0.6 MB for the full dump; Pi loads index, lazy-decodes matched definitions (1 GiB budget).
3. Extractor improvements: evaluate `m.numeric.fzConvert`/`scale` fns where pure (24+ defs), name file-local helpers by enclosing const, emit block-arg schemas for Rust codegen tests.
4. Phase 2 generic ZCL first (design option D) — also the fallback for d1 devices with missing blocks.
5. Phase 3 order: light → onOff/identify → battery/measurements → numeric/enum/binary → IAS → electricityMeter → commands* → Tuya DP engine → quirks (Hue, IKEA, Ledvance, Lumi TLV, tuyaOnOff/tuyaLight) → user's 4 blocks.
6. Test vectors: reuse converters' own test fixtures (MIT) per block; snapshot extractor output.
7. Still open from parent design: confirm SLZB-06 chip (CC2652P → ZNP).

Licensing: zigbee-herdsman-converters MIT — extracted data + behaviour reference OK, attribute in NOTICE when bundled. No zigpy/ZHA (GPL) material used.
