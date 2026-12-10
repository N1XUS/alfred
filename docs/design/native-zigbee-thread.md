# Design: native Zigbee + Thread border router

> **Decision 2026-12-10:** hub stays on Raspberry Pi 2 (armv7, 32-bit, 1 GiB); no 64-bit upgrade. Plan for it.

Status: draft 2026-12-10. Roadmap item: Tier 1 "☐ Native radios: ZHA-style coordinator (EZSP/ZNP), Thread border router".
Scope: drive the Zigbee coordinator from Rust (no Z2M, no Mosquitto in the Zigbee path); make Alfred's Pi a Thread border router (TBR) so Matter-over-Thread devices (IKEA 2025-26 range: KAJPLATS, BILRESA, MYGGSPRAY, TIMMERFLOTTE, MYGGBETT, KLIPPBOK, GRILLPLATS, ALPSTUGA …) work.

## 1. Goal / non-goals

Goals
- `zigbee` integration: coordinator over TCP (SLZB-06 `:6638`) or serial; form/keep network, join, interview, entities, reporting, groups, binds, OTA, network map, backups.
- Zero-repair migration from today's `zigbee2mqtt` path: same network (no re-pairing), same entity ids, same Zigbee panel.
- Thread: TBR on/next to the Pi; Alfred manages dataset + shows TBR health; Matter controller reaches Thread nodes over IPv6.
- Pi 2 budget: Zigbee stack < 30 MB RSS (est.), no Node, no broker.

Non-goals (v1)
- Replacing Z2M's full device catalogue (6037 devices / 633 vendors per zigbee2mqtt.io, 2026-12). Target = generic ZCL + imported data for common devices; Z2M integration stays supported.
- Green Power, Touchlink, Zigbee sniffing, deCONZ/ConBee, CC2531/ZNP 1.2.
- Native Matter controller (python-matter-server stays; see §7.4).
- Zigbee + Thread concurrently on one radio (multiprotocol, §7.2).
- Mobile apps (deferred).

## 2. Why native vs keep Z2M

| | Keep Z2M | Native |
|---|---|---|
| Processes | Z2M (Node) + Mosquitto + Alfred | Alfred (+ otbr-agent for Thread) |
| Pi 2 | Z2M deprecated on 32-bit, **support ends April 2027** (Node 22 EOL; no armv7 Node 24 builds) — docs/zigbee.md | Rust cross-build armv7, already done for Alfred |
| RAM | Z2M few 100 MB RSS (est.) | tens of MB (est.) |
| Devices | ~6000 converters, quirks, Tuya DPs, OTA index — **its real value** | must import/port; long tail never complete |
| Failure modes | MQTT discovery lag, retained-topic drift, 3 updaters | one binary, one update path, signed releases |
| AI/MCP | sees MQTT-derived entities | direct ZCL access, LQI/neighbour tables, richer diagnostics (house-model "device proximity graph") |

Verdict: native is worth it **only** with a data-driven device layer that reuses Z2M's converter knowledge (MIT). Hand-porting converters = never finishes.

## 3. Hardware facts

| Model | Radio | Zigbee host protocol | Thread RCP | OTBR on device |
|---|---|---|---|---|
| SLZB-06 | TI CC2652P | ZNP (Z-Stack 3.x.0, MT) | yes per SMLIGHT ("all SLZB", core fw ≥ v2.1.0-dev) — unverified on P1 chip | no |
| SLZB-06P7 / P10 | CC2652P7 / CC2674P10 | ZNP | yes | no |
| SLZB-06M | EFR32MG21 | EZSP (EmberZNet ≥ 7.4 → EZSP ≥ v13) | yes; multiprotocol fw exists, deprecated | no |
| SLZB-06MG24 | EFR32MG24 | EZSP | yes | no |
| SLZB-06xU (e.g. MG24U) | as above | as above | yes | **yes** (SLZB-OS) |

- Network models: ESP32 serial-over-TCP bridge, port **6638**; one TCP client at a time; one radio firmware at a time (Zigbee coordinator **or** Thread RCP **or** router).
- Thread RCP over network: SMLIGHT docs give `IP:6638`, 460800 baud, no HW flow control. ot-br-posix only opens ttys → `socat pty,link=/dev/ttyOTBR tcp:<ip>:6638` (HA OTBR app does same).
- User's order "SLZB-06" → assume CC2652P → **ZNP first**. Confirm (Q1).

## 4. Architecture

```
                 ┌──────────────────── Alfred (one process) ───────────────────────┐
SLZB-06 :6638 ⇄ │ transport ⇄ ncp::{znp|ezsp} ⇄ stack (ZDO, APS/ZCL, devices) ⇄ map │⇄ entities / panel / MCP
 (TCP | tty)     │   (tokio)      trait Ncp        state: SQLite/JSON, backup         │
                 └─────────────────────────────────────────────────────────────────┘
MG24 RCP ⇄ socat ⇄ otbr-agent (systemd, REST :8081) ⇄ Alfred `otbr` integration (dataset, health)
Thread nodes ⇄ wpan0 ⇄ IPv6 route + SRP→mDNS ⇄ LAN ⇄ python-matter-server (64-bit host) ⇄ Alfred `matter`
```

Module layout (new, `crates/alfred/src/integrations/zigbee/`):
```
transport.rs   TcpStream | tokio-serial; reconnect + backoff; byte-level trace hook
ncp/mod.rs     trait Ncp; NcpEvent
ncp/znp/       MT codec, SREQ/SRSP correlation, AREQ stream, NV items, backup
ncp/ezsp/      wrapper over `ezsp` + `ashv2` crates (MIT, PaulmannLighting)
zdo.rs         ZDP requests/responses (node/simple/active desc, bind, mgmt_lqi/rtg, leave, permit)
zcl/           frame codec + generated cluster defs (codegen, §6.3)
device.rs      interview state machine, endpoints, attr cache, last_seen, availability
db/            device-definition runtime (fingerprint → exposes/extends/Tuya DPs) (§6.4)
entities.rs    expose → Alfred entity; Z2M-compatible unique_ids (§8)
ota.rs         OTA Upgrade cluster server; index from Koenkk/zigbee-OTA
backup.rs      open coordinator backup (read/write), nightly via existing backup job
```

NCP abstraction (sketch):
```rust
#[async_trait]
pub trait Ncp: Send + Sync {
    async fn startup(&self, cfg: &NetCfg, mode: StartMode) -> Result<NetInfo>; // Resume | FormIfBlank | Restore(Backup)
    async fn network_info(&self) -> Result<NetInfo>;          // channel, pan, ext_pan, nwk key, tc addr, fw
    async fn backup(&self) -> Result<OpenBackup>;             // zigpy/open-coordinator-backup v1
    async fn permit_join(&self, secs: u8, via: Option<Nwk>) -> Result<()>;
    async fn send_unicast(&self, dst: Nwk, aps: ApsFrame, payload: &[u8]) -> Result<TxStatus>;
    async fn send_group(&self, grp: u16, aps: ApsFrame, payload: &[u8]) -> Result<()>;
    async fn send_broadcast(&self, dst: Bcast, aps: ApsFrame, payload: &[u8]) -> Result<()>;
    async fn add_endpoint(&self, ep: SimpleDesc) -> Result<()>;
    async fn set_install_code(&self, ieee: Ieee, code: &[u8]) -> Result<()>;
    fn events(&self) -> broadcast::Receiver<NcpEvent>;       // Rx{src,aps,lqi,rssi,payload}, DeviceJoined/Left, NetworkDown
}
```

## 5. Radio protocol layer

### 5.1 ZNP (TI Z-Stack, MT) — first
- Frame: `0xFE | len | cmd0 (type<<5 | subsys) | cmd1 | data | FCS(xor)`. Types: SREQ/SRSP (sync, one in flight per subsystem in practice), AREQ (async). Subsystems used: SYS, AF, ZDO, UTIL, APP_CNF, (ZB/SAPI).
- Firmware: Koenkk Z-Stack 3.x.0 coordinator builds (CC2652P). 115200 baud on the stick; TCP bridge transparent.
- Startup (as zigpy-znp/herdsman): `SYS_PING` → `SYS_VERSION` → read NV (`NIB`, `PRECFGKEY`, `EXTENDED_PAN_ID`, `TCLK_SEED`, `NWK_ACTIVE_KEY_INFO`, address-manager/TCLK tables) → if network present: `ZDO_STARTUP_FROM_APP` (resume) — **never** `ZCD_NV_STARTUP_OPTION` clear unless user asks; else form from config/backup. Register endpoints (`AF_REGISTER`, ep 1 HA + ep 242 GP stub). Wait `ZDO_STATE_CHANGE_IND = 9` (coordinator).
- Data: `AF_DATA_REQUEST(_EXT)` / `AF_INCOMING_MSG(_EXT)`; `AF_DATA_CONFIRM` per TSN; ZDO via `ZDO_*_REQ` + `ZDO_MSG_CB_INCOMING` (register `ZDO_MSG_CB_REGISTER`).
- Backup: NV read → open backup format; Z-Stack specifics in `stack_specific.zstack` (`tclk_seed`). Restore = NV writes + reset.
- Crates: `znp-rs` (northernpaws) = tiny, 0 stars, **no license** → unusable. Write own (~1.5–2.5 kLOC est.). References: TI "Z-Stack Monitor and Test API" + "ZNP Interface Spec" (public PDFs), zigbee-herdsman `adapter/z-stack` (MIT). **Not** zigpy-znp (GPL-3.0; Alfred is Apache-2.0 — no code porting, keep clean).

### 5.2 EZSP (Silicon Labs EmberZNet) — second
- Layers: ASHv2 (UART framing: byte stuffing, CRC-CCITT, ACK/NAK window, RST/RSTACK) → EZSP frames (legacy 3-byte header < v8, extended 5-byte ≥ v8). Versions: EmberZNet 7.4.x = EZSP v13 (herdsman `ember` minimum); 8.x = EZSP v16+ (herdsman added 8.2 support 2025). Version negotiated by `version` command first.
- Crates: `ezsp` (actor model, tokio, transport-agnostic, MIT, very active — v24.0.0 on 2026-12-01; owner PaulmannLighting) + `ashv2` (MIT, optional `ezsp` adapter feature). Also `apis-saltans` workspace (MIT, ZCL/ZDP/APS/coordinator; "not production ready", 7 stars). Plan: depend on `ezsp`/`ashv2` pinned, wrap behind `Ncp`; evaluate `apis-saltans-zcl` vs own codegen (§6.3). Risk: fast semver churn (24 majors) → vendor/pin.
- Backup: `stack_specific.ezsp.hashed_tclk`; restore via `setInitialSecurityState` + token writes (herdsman `ember` approach, MIT ref; bellows GPL — don't port).

### 5.3 Transport
- TCP first (user's setup, no USB on Pi, no permissions): keep-alive, reconnect with backoff; on reconnect → re-run startup in Resume mode (NCP may have reset).
- Serial: `tokio-serial` (or `async-serialport`, MIT) behind same `AsyncRead+AsyncWrite`; `/dev/serial/by-id/…`.
- Every frame optionally teed to a trace ring (hex + direction + timestamp) → diagnostics download + test fixtures (§10).

## 6. Zigbee stack above the NCP

Honest size: zigpy core ≈ tens of kLOC Python; herdsman ≈ similar TS; converters ≈ the bulk of Z2M. NCP firmware does MAC/NWK/APS/security/trust center; host does ZDO orchestration, ZCL, device model, persistence, OTA. Estimate native Alfred: **15–25 kLOC Rust** for parity on common devices (excluding generated code).

### 6.1 Network lifecycle
- Config: channel, pan_id, ext_pan_id, network_key (`GENERATE` default), tx power. Stored in integration options + secrets.
- Start modes: `Resume` (NV has network = migration case), `FormIfBlank`, `Restore(backup)` (stick swap), `Reset` (explicit, typed confirmation).
- Backups: write `coordinator_backup.json` (open format v1, `metadata.source = "alfred@x.y"`) on start + nightly into existing nightly-backup bundle. Frame counter: on restore bump by +100 k (herdsman/zigpy practice) to stay ahead of devices.
- Channel change: ZDO `Mgmt_NWK_Update_req` broadcast, nwk_update_id++ (later phase).

### 6.2 Join / interview / ZDO
- Join: `permit_join` (all or via router), install codes optional. Events → `zigbee_event` (`device_joined`, `device_interview`, `device_announce`, `device_leave`) — same payloads as today's `zigbee2mqtt_event` so `ZigbeePairing.tsx` works.
- Interview state machine (retries, sleepy-device aware: issue reads right after announce / on any rx):
  1. `Node_Desc_req` (type, manufacturer code, power) → 2. `Active_EP_req` → 3. `Simple_Desc_req` per ep → 4. read Basic (0x0000: manufacturerName, modelIdentifier, powerSource, swBuildId, dateCode, appVersion…) → 5. IAS enroll if 0x0500 → 6. match definition (§6.4) → 7. `configure`: binds to coordinator + `Configure Reporting` per definition → done.
- ZDO also: `Mgmt_Lqi_req`/`Mgmt_Rtg_req` (network map, neighbour graph for house model), `Mgmt_Leave_req`, `Bind/Unbind_req`, `IEEE/NWK_addr_req`, `Device_annce` handling (nwk addr change).
- Availability: mains devices ping (read Basic attr) after N min silence; battery devices by last_seen vs expected check-in (Z2M defaults 10 min / 25 h).

### 6.3 ZCL layer
- Frame codec: FCF, manuf code, TSN, cmd; global cmds (read/write/report/configure reporting/discover/default rsp); all ZCL data types (incl. strings, arrays, structs, float16).
- Cluster defs **generated**, not hand-written. Source options:

| Source | License | Pros | Cons |
|---|---|---|---|
| zigbee-herdsman `src/zspec/zcl/definition/cluster.ts` | MIT | Exactly Z2M's names (needed for converter data, §6.4); incl. manufacturer-specific attrs | TS object literal → need a build-time extractor (Node, CI only) |
| Silicon Labs ZAP `zcl-builtin/silabs/*.xml` | Apache-2.0 (verify) | Official-ish XML | names differ from Z2M; no vendor clusters |
| `apis-saltans-zcl` crate | MIT | Rust today | partial, WIP |

  → Recommend herdsman `cluster.ts` → JSON (committed) → `build.rs`/`include!` codegen: `enum ClusterId`, attr id/type tables, command arg schemas. ~150 clusters, small binary cost if tables are static.

### 6.4 Device database / quirks — the hard part
Options:

| Option | Coverage | Effort | Notes |
|---|---|---|---|
| A. Hand-port converters | tiny | ∞ | rejected |
| B. ZHA quirks v2 | ZHA's set | high | Apache-2.0 but Python code + ZHA entity model; names ≠ Z2M → breaks entity ids |
| C. **Import Z2M definitions as data** + Rust interpreters | high for "modern extend" + Tuya DP devices | L, ongoing | MIT; keeps Z2M property names ⇒ same unique_ids |
| D. Generic ZCL auto-mapping only (Z2M `generateDefinition` style) | spec-compliant devices (IKEA, Hue, Sonoff basic, many Matter-era) | M | fallback for everything |

Plan = **D + C**:
- D first: endpoint clusters → exposes (OnOff→switch/light, LevelControl, ColorControl, TempMeasurement, RelHumidity, Occupancy, IAS Zone (by zoneType), PowerConfiguration, ElectricalMeasurement/Metering, Thermostat, WindowCovering, DoorLock, FanControl, PM2.5/CO2, Illuminance). Commands from client clusters → `action` events.
- C: build-time extractor (Node script in `tools/z2m-defs/`, runs in CI, never on Pi):
  - `require('zigbee-herdsman-converters')`, monkey-patch `modernExtend.*` exports to record `{name, args}` per definition;
  - dump per definition: fingerprints (`zigbeeModel`, `fingerprint[] {modelID, manufacturerName}`), `model`, `vendor`, `description`, recorded extends, static `exposes` (property names, units, ranges, enums, access bits), `meta.tuyaDatapoints` tables, `ota` flag, options;
  - flag definitions using legacy `fromZigbee/toZigbee` or function `exposes`/custom `configure` → `support: partial|none`.
  - Output: `zigbee-devices.json.zst` (est. few MB) shipped with release, updatable without new binary (signed like `release.json`).
- Rust interpreters: implement top extends first (`onOff, light, battery, temperature, humidity, pressure, illuminance, occupancy, iasZoneAlarm, electricityMeter, commandsOnOff/LevelCtrl/ColorCtrl (actions), identify, deviceTemperature, linkquality, windowCovering, thermostat subset, lock`) + Tuya DP engine (DP id → type → converter kind: raw/bool/enum/scale/divide).
- Coverage measurement: extractor reports % of definitions fully interpretable; target ≥ 70 % of definitions and ≥ 95 % of user's actual devices before Z2M cut-over (number unknown today — first extractor run decides go/no-go).
- Escape hatch: per-model Rust quirk module (`db/quirks/<vendor>.rs`) for top offenders (Aqara 0xFCC0 / xiaomi struct attr, Hue, IKEA STYRBAR, Danfoss Ally).
- License hygiene: herdsman/converters MIT → attribute in NOTICE; zigpy/bellows/zigpy-znp GPL-3.0 → reference behaviour only, no code.

### 6.5 Reporting, binding, groups
- Reporting: from definition (min/max/change); re-apply on `reconfigure`; track `configuredReportings` per ep/cluster.
- Binding: device→device (remote → bulb) and device→group; ZDO bind; UI = existing `bind/unbind` service shape.
- Groups: ZCL Groups cluster add/remove/view; group entities (light group) with multicast `send_group`; persisted; same `group_*` services.
- Device triggers: `action` values from client-cluster commands / definitions → device triggers with `type: action, subtype: <value>` (Z2M-compatible) — but published immediately (no "first use" lag).

### 6.6 OTA
- Coordinator acts as OTA Upgrade (0x0019) server: Image Notify → Query Next Image → Image Block/Page → Upgrade End.
- Index: Koenkk/zigbee-OTA `index.json` (manufacturerCode, imageType, fileVersion, url, sha512) — fetched by Alfred (opt-in, cached); local images dir supported.
- `update.*` entities same shape as today (`installed_version`, `latest_version`, `progress`, `remaining`).
- Pi 2: block responses are small; 1 concurrent OTA, rate-limited (mesh health).

### 6.7 Persistence
- `zigbee/devices.json` (or SQLite table if Alfred has one): ieee, nwk, node desc, endpoints, clusters, basic attrs, definition id, reporting state, binds, groups, interview state, friendly name. Atomic writes, batched (SD-wear policy: ≤ 60 s).
- Import of Z2M `database.db` (JSON lines: `ieeeAddr, nwkAddr, type, manufId, modelId, endpoints{profId,devId,inClusterList,outClusterList,binds,configuredReportings,clusters{…attributes}}, interviewCompleted, …`) + `configuration.yaml` `devices`/`groups` (friendly names, groups) → no re-interview.

## 7. Thread

### 7.1 What a Matter-capable TBR needs
- 802.15.4 radio as **RCP** (spinel/HDLC) + host stack (ot-br-posix: `otbr-agent` + OpenThread posix) — or NCP (OpenThread NCP mode, legacy; not used).
- Functions (Thread 1.3+ BR, required by Matter): form/keep Thread network (active dataset), advertise OMR prefix route via ICMPv6 RA + RIO on LAN, **SRP server** (Thread nodes register `_matter._tcp`), **advertising proxy** (republish SRP records as mDNS on LAN), border agent `_meshcop._udp` (commissioning, dataset share), optional NAT64, DHCPv6-PD, TREL, ingress firewall (iptables/ipset). mDNS backend: otbr built-in (OpenThread mDNS) or avahi.
- Host: IPv6 forwarding, `wpan0` tun, kernel ip6tables; LAN controller hosts must accept RIO (`accept_ra=2`, `accept_ra_rt_info_max_plen=64`) — already documented in docs/matter.md.

### 7.2 One SLZB-06 for Zigbee + Thread?
- **No.** One radio, one firmware. TI (CC2652P) has no concurrent Zigbee-coordinator + Thread-RCP firmware. Silicon Labs has "Concurrent Multiprotocol (CMP) Zigbee NCP + OpenThread RCP" (production in SiSDK since EmberZNet 7.5 / OT 2.4.7, still fixed in 2025-26 releases), but HA deprecated its multiprotocol add-on for instability and SMLIGHT labels it deprecated/not recommended; both protocols then share one channel. Not worth it.
- ⇒ **Second radio for Thread.**

### 7.3 Recommended topology (Pi 2)

| Option | HW | Pi load | Alfred control | Verdict |
|---|---|---|---|---|
| T1 | SLZB-06MG24 (or any MG24/MG21 RCP: SLZB-06M, ZBT-2/SkyConnect, ZBDongle-E with OT RCP fw) + `otbr-agent` sidecar on Pi (systemd, socat for TCP) | low CPU, ~10–20 MB RSS (est.), IPv6 forwarding on Pi | full (REST :8081, logs, updates via Alfred image) | **recommended** |
| T2 | SLZB-06xU running OTBR on device (SLZB-OS, ESP32) | zero | REST/web UI of device, less control | good fallback / "Kit" option |
| T3 | Existing Apple TV/HomePod TBR | zero | none | works today for Matter, no ownership; separate Thread network |
| T4 | Native Rust OpenThread host (bindings to `openthread` posix) | low | full | rejected: ot-br-posix is the certified reference; rewrite = years |

- ot-br-posix: BSD-3-Clause, active (2026-12), reference platform Raspberry Pi (Pi 3B, Raspberry Pi OS); builds on armv7 Debian. Ship as `.deb`/static build in Pi image, not Docker (Docker overhead on 1 GiB).
- Alfred `otbr` integration (new, small): REST client (`/node`, `/node/state`, `/node/dataset/active` (hex TLVs), `/node/dataset/pending`, `/node/ba-id`, diagnostics) → entities (role, partition, router count), "Create network" (channel ≠ Zigbee channel: e.g. Zigbee 15 / Thread 25), and **push active dataset to the Matter integration** (`set_thread_dataset`, already exists) automatically.
- Channel plan: Zigbee + Thread + Wi-Fi in 2.4 GHz → pick non-overlapping (Zigbee 15 or 20, Thread 25/26, Wi-Fi 1/6/11 accordingly).

### 7.4 How Alfred's Matter controller reaches Thread devices
- Today: Alfred = WS client of python-matter-server; server must be on a **64-bit host** (no armv7 CHIP wheels; docs/matter.md §6). TBR alone does not make Matter work on a Pi-2-only setup.
- Path: python-matter-server host learns OMR /64 route from Pi's RA (RIO) → unicast IPv6 to Thread node via Pi (`wpan0`); discovery: node registers via SRP on otbr → advertising proxy announces `_matter._tcp` on LAN → server resolves.
- Commissioning factory-new Thread device: BLE on controller host + `set_thread_dataset` (our otbr dataset) → device joins our Thread network. Or commission with phone app then Share (multi-admin) — but device then lives on the phone ecosystem's Thread network (Apple TBR) unless credentials are shared; Thread 1.4 credential sharing helps, not relied on.
- IKEA: KAJPLATS bulbs reportedly carry Zigbee + Thread radios (press reports, verify per SKU) → may also join native Zigbee directly; sensors (MYGGSPRAY, TIMMERFLOTTE…) are Matter-over-Thread only → need TBR + controller.
- Native Matter controller in Rust (`rs-matter`, Apache-2.0, controller side immature) = separate future design; would remove the 64-bit host need.

### 7.5 Pi 2 feasibility
- CPU (4× Cortex-A7 900 MHz): Zigbee host stack negligible; otbr-agent negligible at home-scale traffic.
- RAM 1 GiB: Alfred + native Zigbee + otbr-agent fits (est. < 150 MB total vs Z2M alone ~ few 100 MB). Drop Mosquitto if no other MQTT users.
- IPv6 forwarding + iptables on Raspberry Pi OS armhf: supported. Kernel must have `CONFIG_TUN`, ip6tables, ipset (stock RPi kernel: yes).
- Main constraint is not Pi CPU but Matter controller placement (above).

## 8. Migration from `zigbee2mqtt`

Constraints: one coordinator, one owner (TCP :6638 accepts one client). **True side-by-side on one stick is impossible.** Network lives in the stick's NV → native stack resumes it without restore.

Steps (UI wizard "Switch Zigbee to built-in"):
1. Preflight (Z2M still running): fetch Z2M `bridge/info` (coordinator type, channel, pan, ext pan), `bridge/devices`, `bridge/groups`, request Z2M backup (`bridge/request/backup` → zip with `coordinator_backup.json`, `database.db`, `configuration.yaml`); store in Alfred backup dir. Show coverage report: per device "fully supported / partial / generic only" from §6.4 db.
2. User stops Z2M (or Alfred via systemd if local). Alfred disables `zigbee2mqtt` integration (keeps config).
3. Native `zigbee` integration starts in `Resume`: verifies NV network == backup (channel/pan/ext pan/key); mismatch → abort, nothing written.
4. Import devices from `database.db` (no re-interview), friendly names + groups from YAML, binds/reportings as recorded.
5. Entity continuity:
   - Unique ids today: `<ieee>_<property>_zigbee2mqtt` (platform `mqtt`), devices `mqtt_zigbee2mqtt_<ieee>` (see `registry_device_id`).
   - Native emits the same `<ieee>_<property>_zigbee2mqtt`-derived ids by using Z2M property names (§6.4) → registry op `reassign_platform(mqtt→zigbee, uid filter)` keeps `entity_id`, area, name, history. Device ids: keep old id as alias or re-key in place.
   - Device triggers: same `action` subtypes; automations with `domain: mqtt, type: action` rewritten to `domain: zigbee` by migration (listed in report; undoable).
   - Entities without native mapping → stay as orphaned `unavailable` with Repairs issue "not supported natively yet: <model>".
6. Rollback: stop native, re-enable `zigbee2mqtt`, start Z2M. Safe because native never rewrites NV network params; devices joined under native are exported back as `database.db` lines (best-effort) or re-paired.
- Stick swap later (e.g. → EZSP): `Restore(backup)` from open backup; same format both directions (zigpy/herdsman/Alfred). Cross-vendor restore (ZNP → EZSP) works per format design, with community reports of edge cases (tclk handling) → test.
- Retained MQTT discovery topics from Z2M: purge option (`homeassistant/+/0x…/+/config`) so the `mqtt` integration does not resurrect duplicates.

Panel: keep `#/zigbee` UI; backend returns the same snapshot shape (`Z2mBridge`/`Z2mDevice` in `ui/src/api/zigbee.ts`) from either integration (`bridge.kind = "z2m" | "native"`); hide "open in Z2M frontend" for native. Rename TS types later.

## 9. Phased plan

| Phase | Deliverable | Size | Weeks (1 dev, est.) |
|---|---|---|---|
| 0 Spike | TCP transport, MT codec, `SYS_VERSION`, NV read → print network; parse Z2M backup + `database.db`; extractor prototype + **coverage report on real converters** (go/no-go gate) | S | 1–2 |
| 1 ZNP core | Resume/form, AF/ZDO, permit join, interview, persistence, open backup write, trace ring | M | 3–4 |
| 2 ZCL + generic | codegen from herdsman `cluster.ts`, generic mapping (D), entities, reporting configure, availability, events, panel snapshot | M | 4–6 |
| 3 Device DB | extractor in CI, signed data bundle, extend interpreters top ~20, Tuya DP engine, quirk modules for user's devices | L | 6–10 (+ongoing) |
| 4 Migration | wizard, Z2M import, registry re-platform, automation rewrite, rollback, purge discovery | M | 2–3 |
| 5 Groups/binds/OTA/map | groups + group entities, binds, OTA server + index, LQI/routing map | M | 3–5 |
| 6 EZSP | `ezsp`+`ashv2` behind `Ncp`, EZSP backup/restore, cross-restore tests | M | 3–4 |
| 7 Thread | otbr-agent in Pi image + socat unit, `otbr` integration, dataset → Matter auto-push, channel planner, docs | S–M | 2–3 |
| — later | channel change, install codes, Green Power, native Matter controller (`rs-matter`) | L | — |

- Total to "the reference house runs native, Thread online": phases 0–4 + 7 ≈ 18–28 weeks; full parity incl. EZSP/OTA ≈ 25–37 weeks.
- Gate after Phase 0: if extractor coverage < ~60 % of definitions, re-scope to "native for generic + top vendors, Z2M for the rest".

## 10. Test strategy (no hardware)

- **Frame codecs**: golden tests from spec examples + captured hex; property tests (encode∘decode = id, FCS/CRC).
- **Recorded traces**: herdsman debug logs (`zh:zstack:unpi`, `zh:ember:ash`) and zigpy-znp/bellows debug logs from public GitHub issues → fixtures (`fixtures/znp/*.trace`); replay harness asserts our host sends equivalent requests. Later own trace ring from user's stick (opt-in, keys redacted).
- **Fake NCP**: Rust `FakeZnp`/`FakeEzsp` (scripted responder implementing `Ncp` transport-side, like zigpy-znp's test server): simulated devices (Aqara motion, IKEA bulb, Tuya plug — reuse `zigbee2mqtt/fixtures/*` models) that answer ZDO/ZCL. Covers interview, reporting, OTA, availability, rejoin with new nwk.
- **Migration tests**: real-shaped Z2M `database.db` / `coordinator_backup.json` / discovery fixtures → assert same entity ids + registry continuity.
- **Device DB**: snapshot test of extractor output; interpreter tests per extend generated from converters' own test vectors where present.
- **Thread**: OpenThread simulation — `ot-rcp` simulated (posix sim platform) + `otbr-agent` in container with `spinel+hdlc+forkpty://` → REST client + dataset push tests; Matter end-to-end optional with `chip-all-clusters-app` over simulated Thread (CI-heavy, nightly only).
- **Soak** (needs hardware, later): 7-day run on user's SLZB-06, compare event counts vs Z2M baseline from traces.

## 11. Risks

| Risk | Impact | Mitigation |
|---|---|---|
| Device long tail (Tuya variants, Aqara custom attrs) | users lose features vs Z2M | data import + coverage gate; Z2M path stays supported |
| Z2M converter format churn (extends refactors) | extractor breaks | pinned converters version per bundle; CI alarm |
| NV corruption / accidental re-form | whole network re-pair | never write NV in Resume; backups before any write; typed confirm for reset |
| Frame-counter regression after restore | devices ignore coordinator | +100 k bump, test cross-restore |
| ZNP quirks (SRSP timeouts, `AF_DATA_CONFIRM` 0xCD/0xE9 retries, source-routing) | flaky commands | mirror herdsman retry policy (MIT), trace ring for diagnosis |
| `ezsp` crate API churn | rework | pin + thin wrapper |
| Thread needs 2nd radio + 64-bit Matter host | "works on Pi 2 alone" false for Matter | state clearly; T2 option; native Matter later |
| 2.4 GHz congestion (Wi-Fi + Zigbee + Thread) | drops | channel planner, energy scan via NCP |
| GPL contamination | license issue | reference zigpy only for behaviour; code refs MIT/BSD/spec only |
| Effort (6–9 months) vs other roadmap | delays | gate after Phase 0; Z2M on a 64-bit host is an acceptable long-term fallback |

## 12. Open questions (with recommendation)

1. **Exact SLZB-06 variant?** (label / SLZB web UI "Zigbee chip"). → If CC2652P: ZNP first (this plan). If 06M/MG24: swap phases 1 and 6 (EZSP first via `ezsp` crate).
2. **Ambition: replace Z2M fully, or native core + Z2M kept for long tail?** → Native core + imported Z2M data; Z2M integration stays first-class; decide full replacement after Phase 0 coverage gate.
3. **Thread hardware: second radio as RCP + otbr on Pi (T1) or SLZB-06MG24U with on-device OTBR (T2)?** → T1 (SLZB-06MG24 network RCP), Alfred owns otbr; T2 if Pi 2 IPv6/iptables setup proves fragile.
4. **Matter controller host: accept a 64-bit box (Pi 4/5, NAS) for python-matter-server, or fund a native Rust Matter controller?** → Accept 64-bit host now (Thread is useless for Matter without it); native controller as separate later design.
5. **Migration style: one-shot cutover keeping the network (short Zigbee downtime, Z2M kept installed for rollback) OK?** → Yes; no re-pairing, rollback by re-enabling Z2M within the first week.

## Sources
- SMLIGHT models / Thread setup: smlight.tech/manual/slzb-06/guide/slzb-models-overview/, smlight.tech/support/manuals/books/slzb-06xmrxmrxuultima-series/page/thread-setup-network-and-usb-connection
- Open coordinator backup: github.com/zigpy/open-coordinator-backup
- `ezsp` / `ashv2` / `apis-saltans`: docs.rs/crate/ezsp, docs.rs/crate/ashv2, github.com/PaulmannLighting
- Licenses (GitHub API, 2026-12-10): zigpy/bellows/zigpy-znp GPL-3.0; zha + zha-device-handlers Apache-2.0; zigbee-herdsman(+converters) MIT; ot-br-posix BSD-3-Clause; rs-matter Apache-2.0; znp-rs none
- Z2M device count: zigbee2mqtt.io/supported-devices (6037 / 633)
- Silicon Labs CMP release notes (EmberZNet 7.5.1, OpenThread 2.4.7 → 2.7.3); HA community on multiprotocol deprecation
- OTBR: openthread.io/guides/border-router; community socat workaround for TCP RCP
- IKEA Matter range: ikea.com newsroom 2025-11-06 + press
