# HomeKit Bridge (`homekit`)

Expose Alfred entities to Apple Home / Siri over HAP (HomeKit Accessory Protocol, IP transport). Like HA's `homekit` integration.

## Pairing an iPhone
- Integrations → HomeKit Bridge → Set up → name, port (default 21064), mode `bridge`, optional filters → Add
- Persistent notification shows the setup code; QR + code: QR icon on the entry (admins only)
- iPhone (same LAN / VLAN with mDNS): Home → + → Add Accessory → scan QR, or "More options…" → pick bridge → type code → "Add Anyway" on the uncertified warning → assign rooms
- Paired: `sf=0` in mDNS, entry dialog lists controllers; other Apple devices of the Home share the pairing (iOS adds them via `/pairings`)
- TVs: bridge lists them under "TVs need their own accessory" → Create accessory → new `accessory`-mode entry on the next free port (21065…) with its own code → add separately in Home
- Reset pairing (entry dialog): removes all controllers, new pairing id + Ed25519 key + setup code, drops open sessions; remove the stale bridge from the Home app

## Options
- `name`, `port`, `mode` (`bridge` | `accessory`), `entity_id` (accessory mode), `act_as` (user id, see Security)
- Filter (bridge): `include_domains` / `exclude_domains`, `include_entities` / `exclude_entities`, `include_areas` / `exclude_areas` (area id or name; device area as fallback)
- Semantics: no includes = all supported except sensitive (below); entity include beats every exclude; entity exclude beats domain/area include; hidden/disabled registry entities skipped
- Sensitive accessories (`mapping::sensitive`): `lock`, `alarm_control_panel`, `valve`, `script`, `scene`, covers with `device_class` garage / gate / door (hub table `auth::perm::sensitive` + scripts / scenes) — exposed only on explicit opt-in:
  - entity in `include_entities`, or a wholly sensitive domain (`lock`, `alarm_control_panel`, `valve`, `script`, `scene`) named in `include_domains`; accessory mode (names its entity)
  - never via area includes, the empty filter or `include_domains: [cover]`
  - matched but not opted in → `withheld` (status, admins), listed in the panel as "Not exposed (need opt-in)"
- Multiple bridges = multiple entries (distinct ports); limit 150 accessories per bridge (bridge counts) — extras reported as `truncated`
- Options change → entry reload; port rebind retried (SO_REUSEADDR) while the old listener closes

## Mapping (entity → HAP service)
- `light` → Lightbulb: On, Brightness (non-onoff modes), Hue+Saturation (hs/rgb/rgbw/rgbww/xy; reads `hs_color` or converts `rgb_color`), ColorTemperature (mired range from min/max kelvin); partial hue/sat writes paired with last value
- `switch`, `input_boolean` → Switch; `switch` with `device_class: outlet` → Outlet (+OutletInUse); `media_player` (non-TV, turn_on/off) → Switch
- `fan` → Fan v2: Active, RotationSpeed (step = `percentage_step`), RotationDirection, SwingMode (oscillate)
- `cover` garage/gate → GarageDoorOpener (current/target door state); others → WindowCovering (position, target, position state; open/close if no SET_POSITION)
- `lock` → LockMechanism (locking/unlocking/jammed mapped)
- `climate` → Thermostat: current/target heating-cooling state (valid values from `hvac_modes`; auto → `heat_cool` else `auto`), current/target temp, heating/cooling thresholds (TARGET_TEMPERATURE_RANGE), current humidity, display units; °F entities converted (HAP is °C)
- `sensor` by device_class: temperature, humidity, illuminance (LightSensor), carbon_dioxide (CO2 level + detected >1000 ppm), aqi/pm25/pm10/voc/no2/ozone (AirQuality, PM2.5 density), battery (BatteryService, low <20 %)
- `binary_sensor`: motion, door/window/garage_door/opening/lock → Contact, moisture → Leak, smoke, carbon_monoxide/gas → CO, other classes → Occupancy (battery/problem/connectivity/… skipped)
- `alarm_control_panel` → SecuritySystem (home/away/night/disarm, triggered)
- `valve` → Valve (Active, InUse, type irrigation for `device_class: water`)
- `button`, `input_button`, `script`, `scene` → stateless Switch (press / turn_on, resets to off after 1 s)
- `media_player` `device_class: tv` → Television (accessory mode): Active, ActiveIdentifier ↔ `source_list` (InputSource services, ≤40), RemoteKey → `remote.send_command` on the TV's remote entity (same device: UP/DOWN/LEFT/RIGHT/ENTER/BACK/EXIT/INFO/REWIND/FAST_FORWARD), play/pause/next/prev → media_player services, PowerModeSelection → `SETTINGS` key, TelevisionSpeaker (mute, volume up/down, absolute volume if VOLUME_SET)
- `remote` with ACTIVITY feature (no TV sibling) → Television with `activity_list` inputs; TV remotes (webostv/samsungtv) fold into their TV
- Skipped: camera, other domains
- Unavailable entities keep last values (HAP has no "unavailable")

## Protocol / implementation (`crates/alfred/src/integrations/homekit/`)
- `tlv.rs` TLV8 (fragmentation, separators) · `srp.rs` SRP-6a (3072-bit, g=5, SHA-512, HAP M1/M2/K) · `crypto.rs` HKDF-SHA512, ChaCha20-Poly1305 labels + session frames (≤1024 B, LE length AAD, counter nonce)
- `pairing.rs` pair-setup M1–M6, pair-verify M1–M4, `/pairings` add/remove/list (admin only; last admin removed → unpaired); one pair-setup at a time (Busy)
- `server.rs` HTTP/1.1 over TCP → encrypted after verify; `/accessories`, `/characteristics` GET (meta/perms/type/ev) / PUT (values + `ev` subscriptions, 204/207 statuses), `EVENT/1.0` notifications (not echoed to the writing session), `/identify` (unpaired only), `/prepare`; 470 before verify; ≤32 connections
- `bridge.rs` accessory DB from states, value cache, writes → service calls (async), events on `state_changed`, debounced (3 s) rebuild when exposed entities appear/vanish/change structure
- `advertise.rs` `_hap._tcp` via mdns-sd (own responder): `c#` `ff=0` `id` `md` `pv=1.1` `s#=1` `sf` `ci` `sh`; instance `<name> <last 4 of id>`; re-announced on `c#`/`sf` change
- Stable AIDs per entity persisted (`aids`, never reused); IIDs sequential per accessory (info service = 1); `c#` = bump when structure hash changes
- Crates: `chacha20poly1305`, `hkdf`, `ed25519-dalek`, `x25519-dalek`, `num-bigint` (RustCrypto / dalek; `curve25519-dalek` + `chacha20poly1305` were already in the tree via `snow`)

## Security
- Controller writes act as the `act_as` user ("HomeKit acts as"; `Principal::check_call`, same gate as REST / WS / voice): role, scope, sensitive grants, admin-only entities; refused → HAP `-70401` (Insufficient Privileges), value not echoed
- `act_as` unset: hub acts for ordinary accessories (lights, switches… keep working with no setup); sensitive ones refused; `act_as` set but user deleted / expired → every write refused (fail closed)
- Recommended: dedicated member (e.g. "Apple Home") with sensitive grants for just the opted-in locks / doors
- No step-up from HomeKit (Apple Home remote access via a home hub looks local): opt-in warning in the panel says so; everyone in the Apple Home (shared members too) acts with the same identity
- Access log (`service_call`): sensitive actions (`perm::audited_targets`: unlock, disarm, open garage / valve…) Ok / Failed + every refusal (rate-limited 1/min per bridge + action + entity); `surface` + `source` = `homekit`, user = `act_as` or the bridge name; logbook context carries the user id
- Migration (#48): sensitive accessories exposed only by the old defaults (empty filter / area / `cover` domain) vanish at the first start; explicit `include_entities` / sensitive `include_domains` keep them (but their writes need `act_as`); one admin notification per bridge (`homekit_withheld_<entry>`, only when a withheld entity had an AID); AIDs persisted → opting back in restores the same accessory id (Apple Home room / scenes)- Pairing data (pairing id, Ed25519 LTSK, setup code, controller LTPKs, AIDs) in storage key `homekit/<entry_id>`, not in entry options; `Persist` has no `Debug`; never logged
- API: `GET /api/homekit/{entry_id}` (setup code, `X-HM://` URI, controllers only for admins), `POST /api/homekit/{entry_id}/reset` (admin), `POST /api/homekit/accessory {entity_id}` (admin; creates accessory-mode entry)
- "HomeKit setup code" notification while unpaired / after reset: points to Integrations → HomeKit; never contains the code (notifications + logbook readable by non-admins)
- Pair-setup: wrong-code attempts counted in `Persist.failed_setups` (persisted); ≥ 100 → M1 answers MaxTries until reset pairing (new code); success resets the counter
- Connections without completed pair-verify closed after 30 s idle; pair-setup lock (`setup_owner`) released on connection drop (stalled client can't block pairing)
- SRP big-int math is not constant-time (num-bigint), like HA's Python HAP-python

## Testing
- Security (#48): `sensitive_accessories_need_explicit_opt_in`, `writes_act_as_a_user_and_are_audited`, `upgrade_notice_once_for_previously_exposed_sensitive_accessories`
- Unit: TLV8, SRP RFC 5054 Appendix B vectors (SHA-1/1024 via generic impl), HAP SRP vector cross-checked with aiohomekit 4.0.1, framing, mapping round-trips (light, thermostat °F, covers, lock, fan, alarm, valve, stateless, sensors, TV), filter, stable AIDs/`c#`, 150 limit, redaction
- In-process TCP: full pair-setup (wrong code → Authentication), pair-verify (unknown controller rejected), encrypted `/accessories`, GET/PUT, subscription + EVENT on hub state change, `/pairings` add/list/remove + session kick, last-admin removal unpairs
- E2E (manual): Python `aiohomekit` controller — mDNS discovery, pair with code, list accessories, toggle demo light, receive event, list/remove pairing; accessory-mode TV pairing (category 31, InputSource/Speaker linked)

## Not done / limits
- No HomeKit cameras, no HAP over BLE/Thread, no Siri remote/target-control, no "Activity" remote mapping beyond inputs
- No per-entity HomeKit name/type overrides (e.g. switch → faucet), no linked battery services on non-battery accessories
- RemoteKey without a remote entity on the TV device is a no-op
