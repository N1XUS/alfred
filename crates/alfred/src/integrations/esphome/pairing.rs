//! A key for a board that has none: Alfred makes it, keeps it, then gives it to the board.
//!
//! The first connection is encrypted with the publicly known all-zeros key: safe from listeners, not
//! from someone in the network who gets there first. The board allows it for 15 minutes after
//! power-on (`features/shared-base.yaml`).
//!
//! Keys stay stored by the board's MAC, so a board that was removed, or whose setup was cut off half
//! way, can be added again without erasing it.

use super::proto::{enc, id, SetKeyRequest, SetKeyResponse};
use super::{board_mac, decode, expect, open, Config, Opened};
use crate::core::Hub;
use anyhow::{anyhow, bail, ensure, Result};
use base64::Engine as _;
use rand::RngCore as _;
use std::collections::BTreeMap;
use std::time::Duration;

const KEYS: &str = "esphome/keys";
const TRIES: u32 = 8;

fn known(hub: &Hub) -> BTreeMap<String, String> {
    hub.storage.get(KEYS).ok().flatten().unwrap_or_default()
}

/// A connection to a board that wants a key we were not told: with one we gave it earlier, or
/// without any if it still waits for its first (`None`).
pub(super) async fn open_known(hub: &Hub, cfg: &Config) -> Option<(Opened, Option<String>)> {
    for key in known(hub).into_values() {
        let Ok(psk) = super::frame::parse_psk(&key) else { continue };
        if let Ok(o) = open(&Config { psk: Some(psk), ..cfg.clone() }).await {
            return Some((o, Some(key)));
        }
    }
    let o = open(&Config { psk: Some([0; 32]), ..cfg.clone() }).await.ok()?;
    o.dev.takes_key.then_some((o, None))
}

/// Give the board at `cfg` a key (`key`, or the one it had, or a new one) and check that it uses it.
/// Returns the key.
pub(super) async fn pair(hub: &Hub, cfg: &Config, mac: &str, key: Option<String>) -> Result<String> {
    let mut keys = known(hub);
    let key = key.or_else(|| keys.get(mac).cloned()).unwrap_or_else(|| {
        let mut k = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut k);
        base64::engine::general_purpose::STANDARD.encode(k)
    });
    // First kept, then sent: a key only the board knows would lock Alfred out.
    keys.insert(mac.to_owned(), key.clone());
    hub.storage.set(KEYS, &keys)?;

    let Opened { mut r, mut w, dev, .. } = open(&Config { psk: Some([0; 32]), ..cfg.clone() }).await?;
    ensure!(board_mac(&dev, cfg) == mac, "another board answered");
    w.send(id::SET_KEY_REQUEST, &enc(&SetKeyRequest { key: key.clone().into_bytes() })).await?;
    let answer: SetKeyResponse = decode(&expect(&mut r, &mut w, id::SET_KEY_RESPONSE).await?)?;
    if !answer.success {
        bail!("the board did not take the key");
    }
    drop((r, w));
    let with_key = Config { psk: Some(super::frame::parse_psk(&key)?), ..cfg.clone() };
    let mut last = anyhow!("no answer");
    for _ in 0..TRIES {
        tokio::time::sleep(Duration::from_millis(500)).await;
        match open(&with_key).await {
            Ok(_) => return Ok(key),
            Err(e) => last = e,
        }
    }
    Err(last)
}
