# Alfred for iPhone

Native SwiftUI companion app: pairs with the hub, shares presence (location, zones, battery), shows the hub UI. Contract: `docs/mobile-api.md`.

## Facts

- iOS 17+, Swift 6 (strict concurrency), iPhone only. Apple frameworks only (SwiftUI, CryptoKit, CoreLocation, VisionKit, WebKit, Security). No packages.
- Project: XcodeGen spec `project.yml`; generated `Alfred.xcodeproj` is committed (Xcode alone is enough). After editing `project.yml` or adding files: `xcodegen generate` in `apps/ios`.
- Bundle id placeholder `pro.alfred.app`; your own values go in `Config/Signing.local.xcconfig` (git-ignored, see below).
- No push in this build (free Apple ID). No entitlements file, no capabilities except Background Modes › Location.

## Install on your iPhone (free Apple ID)

- Xcode › Settings › Accounts › add your Apple ID → a "Personal Team" appears.
- `cp Config/Signing.local.xcconfig.example Config/Signing.local.xcconfig`, then set:
  - `ALFRED_TEAM_ID` = your Personal Team id (10 chars; shown in Signing & Capabilities after picking the team, or in Keychain Access › your "Apple Development" certificate › Organizational Unit).
  - `ALFRED_BUNDLE_ID` = something unique to you, e.g. `com.yourname.alfred` (free teams can't use an id someone else registered).
  - Alternative: open the project, target Alfred › Signing & Capabilities › Team = Personal Team, edit Bundle Identifier there (changes the committed project file).
- Open `Alfred.xcodeproj`, plug in the iPhone (or same Wi-Fi with pairing set up), pick it as run destination, Run (⌘R).
- First run on the phone: Settings › General › VPN & Device Management › your Apple ID › Trust. iOS 16+: also turn on Settings › Privacy & Security › Developer Mode (restart).
- Free-account limits: app expires after 7 days → re-run from Xcode weekly (data and pairing survive; the Keychain is kept). Max 3 sideloaded apps per device; 10 app ids per 7 days.
- Pair: hub web UI › Settings › Phones › Add phone → scan the QR in the app, or app › Enter code → hub address → the 8-character code under the QR → compare the check code → Matches. Long form still there: Copy code in the dialog → app › Paste pairing text.
- Location: allow "While Using", then accept iOS's later "Change to Always Allow" prompt (or iOS Settings › Alfred › Location › Always). Precise location on.

## What v1 does

- Pairing: QR (VisionKit) or pasted text (smart quotes tolerated) → confirm hub name / addresses → `POST /api/mobile/register` with a fresh X25519 key → pinned `hub_pub` checked against the reply.
- Short code (`UI/EnterCodeView.swift`, `Core/ShortCode.swift`; docs/mobile-api.md › Short code): 1 hub address (prefilled `alfred.local:8123`; IP / `[v6]` / `http(s)://`; probed before step 2; unreachable → tips: same Wi-Fi, try the IP) → 2 eight boxes (4 – 4) over one hidden `.oneTimeCode` field: auto-advance, backspace empties the last box, paste / autofill of a whole code (any case, dash / spaces) fills all; I L O U 0 1 and non-Latin keys refused with shake (off with Reduce Motion) + haptic + hint; boxes always LTR; VoiceOver "character n of 8"; Dynamic Type (`@ScaledMetric`); auto-lookup when complete → 3 check code + "Does the hub show the same check code?" → Matches → confirm / Doesn't match → alert, back to welcome. Errors: invalid / expired, too many attempts (wait from `Retry-After`, hub-wide lock), hub unreachable, old hub (404).
- Navigation: welcome screen owns a `NavigationStack(path:)` of `PairRoute` (abort = clear the path).
- No Bonjour: the hub advertises no mDNS service of its own (HomeKit's `_hap._tcp` only), so the address is typed.
- Storage: one Keychain item (token, webhook id, device id, hub key, phone private key) + the counter item; `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly` (background launches work, never in backups / other devices). Offline queue file: `completeUntilFirstUserAuthentication`.
- Address: `local_url` (2 s), else `remote_url` (6 s, https only), each only if it proves to be the paired hub (`hub_info`, `HubClient.check`; docs/mobile-api.md › Hub identity); re-checked every 2 min, on foreground, network change and after network errors. Hub too old to prove itself → "Update your hub", sealed reports only.
- Webhook: ChaCha20-Poly1305 per `docs/mobile-api.md`; counter persisted before each send (never reused, survives kill / reinstall); reset only on a new pairing.
- Location: significant-change + visits (background), standard updates in foreground (throttle 30 s / 100 m), region monitoring with `CLMonitor` for `get_zones` (≤ 20, by priority; refresh on foreground ≥ 15 min, after big moves ≥ 1 h). Zone enter/exit → `zone_event` + `source: region`. Fixes worse than the hub's `min_accuracy_m` dropped unless a zone event.
- Offline queue: newest 50 fixes, zone events kept first, > 12 h dropped, sent oldest first; stops at the first transient error; 404 → "Phone removed" screen.
- Sensors: `battery_level`, `battery_state` (on change ≥ 5 % / state), `tracking_paused` (Settings toggle; pausing stops location, clears regions and queue).
- Home tab: the hub web UI in a WKWebView, signed in by injecting the phone token into the UI's `localStorage` (non-persistent web data store; only the hub's pages load, other links → Safari). Plain http: closed in the background and on a network change (`AppModel.baseURL` → `HubWebView.Page.close`), back on the same page after a new proof. The UI's own "Sign out" is intercepted (it would revoke the phone token) → hint to use the app's Sign out.
- Settings: hub, connection (home / remote / unreachable), user, location permission + upgrade, last sent + hub state, zones watched, queue, send now, privacy text, debug log (tokens / ids / coordinates redacted), pair again (local forget), sign out (`DELETE /api/mobile/devices/<own id>` with the phone token + wipe).
- Localization (short-code strings added 2026-12-13, machine-translated): String Catalogs `Localizable.xcstrings` + `InfoPlist.xcstrings` (purpose strings), en + es uk ru zh-Hans zh-Hant hi he pt pl ro it ja ar; machine-translated, terms aligned with the hub UI's catalogs; RTL (he / ar) via SwiftUI layout. Portuguese follows the hub (European); Xcode code is `pt`.

## Not in v1 (and why)

- Wi-Fi SSID: `NEHotspotNetwork.fetchCurrent` needs the Access WiFi Information entitlement; untested whether Personal Teams may use it → not sent (hub's home-SSID hint unused). To try: add the capability + a `wifi_ssid` field in `SensorPayload`.
- Next alarm: no iOS API. Activity (CoreMotion): extra permission prompt, skipped.
- Push / notification actions: needs a paid account (below).
- Native fallback view: not needed — the hub UI accepts the phone token.

## Push later (paid Apple Developer account)

- `Signing.local.xcconfig`: `ALFRED_FLAGS = ALFRED_PUSH` (compiles `Push/PushSupport.swift`: APNs registration → `register_push`, action taps → `notification_action`).
- Target › Signing & Capabilities › + Push Notifications (adds `aps-environment`). Never add it with a free team: provisioning fails.
- Wire `PushCoordinator` into an `UIApplicationDelegateAdaptor` (`didRegisterForRemoteNotificationsWithDeviceToken` → `didRegister`); register category `ALFRED_ACTIONS` from `data.actions`.
- Hub: Settings › Phones › APNs: `.p8` key, Key ID, Team ID, bundle id, environment `sandbox` for Xcode builds / `production` for TestFlight.
- End-to-end text (`push_e2e: true`, hub default): add a Notification Service Extension target (`UNNotificationServiceExtension`): read keys from a shared Keychain access group (move the credentials item there), `MobileCrypto.openPush(alfred_enc, keys:, deviceID:)` → set title / body / attachment; on failure keep the localized `ALFRED_FALLBACK_TITLE` / `ALFRED_FALLBACK_BODY`.

## Develop / test

- Unit tests (crypto vectors from the hub, message encoding, counter, address choice, queue, filters, HTTP errors / cancellation via a stub `URLProtocol`, persistence):
  `xcodebuild test -project Alfred.xcodeproj -scheme Alfred -sdk iphonesimulator -destination 'platform=iOS Simulator,name=<iPhone>' CODE_SIGNING_ALLOWED=NO`
- Unsigned simulator builds have no Keychain (`errSecMissingEntitlement`): the app falls back to a file store (`SimulatorFileStore`, simulator-only code); the Keychain unit test skips.
- E2E against your own hub (127.0.0.1, other port, discovery off, `ui_dir` pointing at a built `ui/dist`): DEBUG simulator builds read launch env (`E2EHooks.swift`): `SIMCTL_CHILD_ALFRED_E2E_PAIR='<qr json>'`, `SIMCTL_CHILD_ALFRED_E2E_AUTOPAIR=1`, `SIMCTL_CHILD_ALFRED_E2E_TAB=settings`; `xcrun simctl privacy <dev> grant location-always <bundle id>`; move with `xcrun simctl location <dev> set lat,lon`; check `device_tracker.*` via REST.
  - Short-code flow: `SIMCTL_CHILD_ALFRED_E2E_ENTER=1` (open Enter code), `…_ADDRESS=127.0.0.1:<port>`, `…_CODE=<short code or part>`, `…_ADVANCE=1` (continue past prefilled steps; lookup when complete), `…_MATCH=1` (answer Matches); `-AppleLanguages '(he)'` for RTL. simctl key injection drops repeated keys and keys right after `-` (typing artifact, not the app).
- `CLMonitor` names must be alphanumeric (it asserts otherwise) and only one instance per name may exist: `ZoneMonitor` creates it single-flight; tests use their own name (the test host is the app).
