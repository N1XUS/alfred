//! ESPHome Bluetooth proxy (`bluetooth_proxy:` component): passive
//! advertisement forwarding into the hub's Bluetooth manager.
//!
//! On connect, devices announcing `PASSIVE_SCAN` in DeviceInfo
//! `bluetooth_proxy_feature_flags` get `SubscribeBluetoothLEAdvertisements`
//! (with the raw flag when `RAW_ADVERTISEMENTS` is set: batched raw AD bytes,
//! message 93; else the legacy decoded message 67). Connection slots
//! (message 81) and scanner state/mode (126) are tracked for the UI.
//! Active GATT connections are not used: every supported device works
//! passively (docs/bluetooth.md).

use super::proto::{enc, DeviceInfoResponse};
use super::Shared;
use crate::bluetooth::{self, mac_from_u64, normalize_uuid, Advertisement, Scanner, Slots};
use anyhow::Result;
use prost::Message;
use std::sync::Arc;

/// `BluetoothProxyFeature` bits.
pub mod feature {
    pub const PASSIVE_SCAN: u32 = 1 << 0;
    pub const ACTIVE_CONNECTIONS: u32 = 1 << 1;
    pub const REMOTE_CACHING: u32 = 1 << 2;
    pub const PAIRING: u32 = 1 << 3;
    pub const CACHE_CLEARING: u32 = 1 << 4;
    pub const RAW_ADVERTISEMENTS: u32 = 1 << 5;
    pub const STATE_AND_MODE: u32 = 1 << 6;
}

/// `BluetoothProxySubscriptionFlag::RAW_ADVERTISEMENTS`.
pub const SUBSCRIBE_RAW: u32 = 1;

pub mod id {
    pub const SUBSCRIBE_LE_ADVERTISEMENTS: u16 = 66;
    pub const LE_ADVERTISEMENT: u16 = 67;
    pub const SUBSCRIBE_CONNECTIONS_FREE: u16 = 80;
    pub const CONNECTIONS_FREE: u16 = 81;
    pub const UNSUBSCRIBE_LE_ADVERTISEMENTS: u16 = 87;
    pub const LE_RAW_ADVERTISEMENTS: u16 = 93;
    pub const SCANNER_STATE: u16 = 126;
    pub const SCANNER_SET_MODE: u16 = 127;
}

#[derive(Clone, PartialEq, Message)]
pub struct SubscribeBluetoothLeAdvertisementsRequest {
    #[prost(uint32, tag = "1")]
    pub flags: u32,
}

#[derive(Clone, PartialEq, Message)]
pub struct BluetoothServiceData {
    #[prost(string, tag = "1")]
    pub uuid: String,
    /// Before API 1.7: one byte per element.
    #[prost(uint32, repeated, tag = "2")]
    pub legacy_data: Vec<u32>,
    #[prost(bytes = "vec", tag = "3")]
    pub data: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct BluetoothLeAdvertisementResponse {
    #[prost(uint64, tag = "1")]
    pub address: u64,
    #[prost(bytes = "vec", tag = "2")]
    pub name: Vec<u8>,
    #[prost(sint32, tag = "3")]
    pub rssi: i32,
    #[prost(string, repeated, tag = "4")]
    pub service_uuids: Vec<String>,
    #[prost(message, repeated, tag = "5")]
    pub service_data: Vec<BluetoothServiceData>,
    #[prost(message, repeated, tag = "6")]
    pub manufacturer_data: Vec<BluetoothServiceData>,
    #[prost(uint32, tag = "7")]
    pub address_type: u32,
}

#[derive(Clone, PartialEq, Message)]
pub struct BluetoothLeRawAdvertisement {
    #[prost(uint64, tag = "1")]
    pub address: u64,
    #[prost(sint32, tag = "2")]
    pub rssi: i32,
    #[prost(uint32, tag = "3")]
    pub address_type: u32,
    #[prost(bytes = "vec", tag = "4")]
    pub data: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct BluetoothLeRawAdvertisementsResponse {
    #[prost(message, repeated, tag = "1")]
    pub advertisements: Vec<BluetoothLeRawAdvertisement>,
}

#[derive(Clone, PartialEq, Message)]
pub struct BluetoothConnectionsFreeResponse {
    #[prost(uint32, tag = "1")]
    pub free: u32,
    #[prost(uint32, tag = "2")]
    pub limit: u32,
    #[prost(uint64, repeated, tag = "3")]
    pub allocated: Vec<u64>,
}

#[derive(Clone, PartialEq, Message)]
pub struct BluetoothScannerStateResponse {
    /// IDLE 0, STARTING 1, RUNNING 2, FAILED 3, STOPPING 4, STOPPED 5.
    #[prost(int32, tag = "1")]
    pub state: i32,
    /// PASSIVE 0, ACTIVE 1.
    #[prost(int32, tag = "2")]
    pub mode: i32,
    #[prost(int32, tag = "3")]
    pub configured_mode: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct BluetoothScannerSetModeRequest {
    #[prost(int32, tag = "1")]
    pub mode: i32,
}

pub fn feature_names(flags: u32) -> Vec<&'static str> {
    use feature::*;
    [
        (PASSIVE_SCAN, "passive_scan"),
        (ACTIVE_CONNECTIONS, "active_connections"),
        (REMOTE_CACHING, "remote_caching"),
        (PAIRING, "pairing"),
        (CACHE_CLEARING, "cache_clearing"),
        (RAW_ADVERTISEMENTS, "raw_advertisements"),
        (STATE_AND_MODE, "state_and_mode"),
    ]
    .iter()
    .filter(|(b, _)| flags & b != 0)
    .map(|(_, n)| *n)
    .collect()
}

fn manufacturer_id(s: &str) -> Option<u16> {
    let s = s.trim();
    let h = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    u16::from_str_radix(h, 16).ok().or_else(|| s.parse().ok())
}

fn sd_bytes(d: &BluetoothServiceData) -> Vec<u8> {
    if d.data.is_empty() {
        d.legacy_data.iter().map(|b| *b as u8).collect()
    } else {
        d.data.clone()
    }
}

/// Legacy (decoded) advertisement → [`Advertisement`].
pub fn from_legacy(m: &BluetoothLeAdvertisementResponse, source: &str, connectable: bool) -> Advertisement {
    let mut a = Advertisement::new(&mac_from_u64(m.address), m.rssi as i16, source);
    a.address_type = m.address_type as u8;
    a.name = Some(String::from_utf8_lossy(&m.name).into_owned()).filter(|n| !n.is_empty());
    a.service_uuids = m.service_uuids.iter().map(|u| normalize_uuid(u)).collect();
    for s in &m.service_data {
        a.service_data.insert(normalize_uuid(&s.uuid), sd_bytes(s));
    }
    for s in &m.manufacturer_data {
        if let Some(id) = manufacturer_id(&s.uuid) {
            a.manufacturer_data.insert(id, sd_bytes(s));
        }
    }
    a.connectable = connectable;
    a
}

/// Raw advertisement batch → [`Advertisement`]s.
pub fn from_raw(m: &BluetoothLeRawAdvertisementsResponse, source: &str, connectable: bool) -> Vec<Advertisement> {
    m.advertisements
        .iter()
        .map(|r| {
            let mut a = Advertisement::from_raw(&mac_from_u64(r.address), r.address_type as u8, r.rssi as i16, &r.data, source);
            a.connectable = connectable;
            a
        })
        .collect()
}

fn scanner_state(s: i32) -> &'static str {
    match s {
        0 => "idle",
        1 => "starting",
        2 => "scanning",
        3 => "failed",
        _ => "idle",
    }
}

/// After the API handshake: register the scanner and subscribe.
pub(super) async fn on_connected(sh: &Arc<Shared>, dev: &DeviceInfoResponse) -> Result<()> {
    let flags = dev.bluetooth_proxy_feature_flags;
    if flags & feature::PASSIVE_SCAN == 0 || !sh.cfg.uses.bluetooth {
        return Ok(());
    }
    let mac = if dev.bluetooth_mac_address.is_empty() { dev.mac_address.clone() } else { dev.bluetooth_mac_address.clone() };
    let sid = format!("esphome:{}", mac.to_lowercase());
    let name = Some(dev.friendly_name.clone()).filter(|s| !s.is_empty()).or_else(|| sh.cfg.name.clone()).unwrap_or_else(|| dev.name.clone());
    let mgr = bluetooth::manager(&sh.hub);
    let mut s = mgr.scanner(&sid).unwrap_or_else(|| Scanner::new(&sid, &name, "esphome_proxy"));
    s.name = name;
    s.state = "starting";
    s.error = None;
    s.connectable = flags & feature::ACTIVE_CONNECTIONS != 0;
    s.features = feature_names(flags);
    s.address = Some(mac.to_uppercase());
    mgr.register_scanner(s);
    *sh.ble_scanner.lock() = Some((sid.clone(), flags));
    let sub = if flags & feature::RAW_ADVERTISEMENTS != 0 { SUBSCRIBE_RAW } else { 0 };
    sh.send(id::SUBSCRIBE_LE_ADVERTISEMENTS, &enc(&SubscribeBluetoothLeAdvertisementsRequest { flags: sub })).await?;
    if flags & feature::ACTIVE_CONNECTIONS != 0 {
        sh.send(id::SUBSCRIBE_CONNECTIONS_FREE, &[]).await?;
    }
    tracing::info!(
        "esphome {}: Bluetooth proxy ({}), {} advertisements",
        sh.cfg.host,
        feature_names(flags).join(", "),
        if sub != 0 { "raw" } else { "decoded" }
    );
    Ok(())
}

/// Handle a Bluetooth message. `false`: not ours.
pub(super) async fn handle(sh: &Arc<Shared>, ty: u16, data: &[u8]) -> bool {
    if !matches!(ty, id::LE_ADVERTISEMENT | id::LE_RAW_ADVERTISEMENTS | id::CONNECTIONS_FREE | id::SCANNER_STATE) {
        return false;
    }
    let Some((sid, flags)) = sh.ble_scanner.lock().clone() else { return true };
    let connectable = flags & feature::ACTIVE_CONNECTIONS != 0;
    let mgr = bluetooth::manager(&sh.hub);
    match ty {
        id::LE_ADVERTISEMENT => match BluetoothLeAdvertisementResponse::decode(data) {
            Ok(m) => mgr.ingest(from_legacy(&m, &sid, connectable)),
            Err(e) => tracing::debug!("esphome {}: bad advertisement: {e}", sh.cfg.host),
        },
        id::LE_RAW_ADVERTISEMENTS => match BluetoothLeRawAdvertisementsResponse::decode(data) {
            Ok(m) => from_raw(&m, &sid, connectable).into_iter().for_each(|a| mgr.ingest(a)),
            Err(e) => tracing::debug!("esphome {}: bad raw advertisements: {e}", sh.cfg.host),
        },
        id::CONNECTIONS_FREE => {
            if let Ok(m) = BluetoothConnectionsFreeResponse::decode(data) {
                mgr.update_scanner(&sid, |s| s.slots = Some(Slots { free: m.free, limit: m.limit }));
            }
        }
        _ => {
            if let Ok(m) = BluetoothScannerStateResponse::decode(data) {
                mgr.update_scanner(&sid, |s| {
                    s.state = scanner_state(m.state);
                    s.mode = Some(if m.mode == 1 { "active" } else { "passive" });
                });
            }
        }
    }
    true
}

/// Connection lost: keep the scanner listed as disconnected.
pub(super) fn on_disconnected(sh: &Shared) {
    if let Some((sid, _)) = sh.ble_scanner.lock().clone() {
        let mgr = bluetooth::manager(&sh.hub);
        mgr.update_scanner(&sid, |s| {
            s.state = "disconnected";
            s.slots = None;
        });
    }
}

/// Entry unloaded: forget the scanner.
pub(super) fn on_unload(sh: &Shared) {
    if let Some((sid, _)) = sh.ble_scanner.lock().take() {
        bluetooth::manager(&sh.hub).remove_scanner(&sid);
    }
}
