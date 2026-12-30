# Firmware updates

Device firmware as HA `update` entities (`device_class: firmware`, `entity_category: config`). Nothing installs automatically, on a schedule or in a nightly window: only an explicit `update.install` call (UI Install button + confirm, automation, AI on request).

## Entity

- State `on` = newer version offered and not skipped; `off` = current / skipped; `unknown` until both versions are known.
- Attributes: `installed_version`, `latest_version`, `title`, `release_summary`, `release_url`, `in_progress` (bool), `update_percentage` (0–100 while installing, when reported), `auto_update` (always `false`), `skipped_version`, `supported_features` (HA bits: INSTALL 1, SPECIFIC_VERSION 2, PROGRESS 4, BACKUP 8, RELEASE_NOTES 16), `entity_picture`.
- Shared helper: `crates/alfred/src/core/firmware.rs` (`Firmware` → attributes/state, `skip`, `apply_skip`, `check_install`, `mark_installing`, `list`).
- Hub self-update stays separate: `update.alfred` (`helpers_ext/update.rs`, Settings › System › Update).

## Services

- `update.install` (`version`, `backup` optional): refused when nothing is offered, already installing, or `version` given without SPECIFIC_VERSION (no integration supports it yet; `backup` ignored).
- `update.skip`: remembers the offered `latest_version`; `update.clear_skipped`: offers it again. Persisted per entity (storage key `firmware/skipped`); survives restarts and re-announcements. A newer release than the skipped one is offered again.

## Per integration

| Integration | Entity | Install | Progress | Release notes | Notes |
|---|---|---|---|---|---|
| Shelly Gen2+ | `update.<device>_firmware` | `Shelly.Update?stage=stable` | in_progress until `/shelly` `ver` changes (15 min cap) | link to Gen2 changelog | offered = `sys.available_updates.stable`; beta ignored |
| Shelly Gen1 | `update.<device>_firmware` | `/ota?update=true` | `update.status == updating` | link to Gen1 changelog | `/status` `update.{has_update,new_version,old_version}` |
| ESPHome | from the device's own `update:` component (e.g. `http_request`) | `UpdateCommandRequest` (install) | `%` when the device reports it | `release_summary` / `release_url` from the device | no ESPHome-dashboard ("compile & flash") updates; version also in device `sw_version` |
| Zigbee2MQTT | `update.<device>` from Z2M MQTT discovery | `bridge/request/device/ota_update/update` | `update.progress` % | none (Z2M sends none) | check: `zigbee2mqtt.ota_check`; also Zigbee panel OTA buttons |
| Other MQTT discovery `update` | as announced | `payload_install` | `in_progress` / `update_percentage` | `release_summary` / `release_url` | |
| TP-Link Tapo hubs (H100/H200/H500) | `update.<hub>_firmware` | `fw_download` | `get_fw_download_state.download_progress` % | `release_note` → release summary | latest via `get_latest_firmware` every 6 h; children: version on device only |
| ESP32 boards with Alfred's firmware | `update.<board>_firmware` | file from the signed release (or `<config>/firmware`), size and SHA-256 checked, sent over ESPHome's encrypted update protocol | % sent, then until the board is back | — | not a boot into the new version → board returns to the old one by itself, notification; boards set up by hand: none |
| Tuya (local) | — | — | — | — | not supported: local protocol has no firmware version or OTA; updates only via the Tuya/Smart Life app |

## Surfaces

- Repairs: one Info issue `firmware:updates` ("N firmware updates are available", device names), fix link `#/settings/system/firmware`; goes away when installed or skipped; ignorable (comes back when the set changes).
- UI: entity dialog / `update.card` widget: installed vs latest, title, release summary, release notes link, Install (confirm) with progress bar, Skip / Show again. Settings › System › Device firmware: all firmware entities, offered first. Device sheet: "Firmware x → y available" chip opening the entity.
- AI / MCP: `list_updates` (offered by default, `all=true` for every device); install via `call_service` `update.install`.

## Gaps

- No Shelly "check now" (devices check on their own); no Shelly beta channel.
- No ESPHome dashboard OTA (needs the ESPHome dashboard + compiler).
- No backups before install, no specific-version installs.
- Tuya OTA not possible locally.
