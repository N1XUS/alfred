//! Wake on LAN: `wake_on_lan.send_magic_packet` service and optional
//! per-device button entities.

use super::{FnOwner, Integration, SetupCtx};
use crate::core::{Attributes, Context, EntityOwner, Hub, ServiceCall};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

pub struct WakeOnLan;

/// Parse `aa:bb:cc:dd:ee:ff`, `aa-bb-..`, `aabb.ccdd.eeff` or `aabbccddeeff`.
pub fn parse_mac(s: &str) -> Result<[u8; 6]> {
    let hex: String = s.chars().filter(|c| !matches!(c, ':' | '-' | '.' | ' ')).collect();
    if hex.len() != 12 {
        bail!("invalid MAC address '{s}'");
    }
    let bytes = hex::decode(&hex).map_err(|_| anyhow!("invalid MAC address '{s}'"))?;
    let mut out = [0u8; 6];
    out.copy_from_slice(&bytes);
    Ok(out)
}

/// 6 × 0xFF followed by the MAC repeated 16 times.
pub fn magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut p = [0xFFu8; 102];
    for i in 0..16 {
        p[6 + i * 6..12 + i * 6].copy_from_slice(&mac);
    }
    p
}

pub async fn send_magic_packet(mac: &str, broadcast: Option<&str>, port: Option<u16>) -> Result<()> {
    let mac = parse_mac(mac)?;
    let ip: IpAddr = match broadcast.filter(|b| !b.trim().is_empty()) {
        Some(b) => b.trim().parse().map_err(|_| anyhow!("invalid broadcast address '{b}'"))?,
        None => IpAddr::V4(Ipv4Addr::BROADCAST),
    };
    let bind: SocketAddr = if ip.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse()?;
    let sock = tokio::net::UdpSocket::bind(bind).await?;
    sock.set_broadcast(true)?;
    sock.send_to(&magic_packet(mac), SocketAddr::new(ip, port.unwrap_or(9))).await.map_err(|e| anyhow!("sending magic packet: {e}"))?;
    Ok(())
}

fn register_service(hub: &Arc<Hub>) {
    // Stateless and idempotent: registered by every entry, never torn down.
    if hub.services.handler("wake_on_lan", "send_magic_packet").is_some() {
        return;
    }
    hub.register_service(
        "wake_on_lan",
        "send_magic_packet",
        "Send magic packet",
        "Wake a computer on the local network",
        json!({
            "mac": { "description": "MAC address", "example": "aa:bb:cc:dd:ee:ff", "required": true },
            "broadcast_address": { "description": "Broadcast address (default 255.255.255.255)", "example": "192.168.1.255" },
            "broadcast_port": { "description": "UDP port (default 9)", "example": 9 }
        }),
        crate::service_fn!(|_hub, call| {
            let mac = call.get_str("mac").ok_or_else(|| anyhow!("mac required"))?.to_owned();
            let bc = call.get_str("broadcast_address").map(str::to_owned);
            let port = call.get_f64("broadcast_port").map(|p| p as u16);
            send_magic_packet(&mac, bc.as_deref(), port).await?;
            Ok(Value::Null)
        }),
    );
}

#[async_trait]
impl Integration for WakeOnLan {
    fn domain(&self) -> &'static str {
        "wake_on_lan"
    }
    fn name(&self) -> &'static str {
        "Wake on LAN"
    }
    fn description(&self) -> &'static str {
        "Wake computers with magic packets. Add an entry with a MAC address to get a button."
    }
    fn auto_setup(&self) -> bool {
        true
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "title": "Name (for the button)" },
                "mac": { "type": "string", "title": "MAC address", "examples": ["aa:bb:cc:dd:ee:ff"] },
                "broadcast_address": { "type": "string", "title": "Broadcast address", "default": "255.255.255.255" },
                "broadcast_port": { "type": "integer", "title": "Port", "default": 9 }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        register_service(&ctx.hub);
        let Some(mac) = ctx.opt_str("mac") else { return Ok(()) };
        parse_mac(&mac)?;
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let bc = ctx.opt_str("broadcast_address");
        let port = ctx.opt_f64("broadcast_port").map(|p| p as u16);
        let owner: Arc<dyn EntityOwner> = Arc::new(FnOwner {
            name: format!("wake_on_lan:{}", ctx.entry.entry_id),
            f: move |hub: Arc<Hub>, call: ServiceCall| {
                let (mac, bc) = (mac.clone(), bc.clone());
                async move {
                    if call.service != "press" {
                        bail!("button.{} not supported", call.service);
                    }
                    send_magic_packet(&mac, bc.as_deref(), port).await?;
                    for id in &call.entity_ids {
                        if let Some(s) = hub.states.get(id) {
                            hub.set_state(id, &chrono::Utc::now().to_rfc3339(), s.attributes, call.context.clone());
                        }
                    }
                    Ok(Value::Null)
                }
            },
        });
        let id = ctx.add_entity("button", "button", &name, None, None, Some(owner));
        let mut a = Attributes::new();
        a.insert("friendly_name".into(), json!(name));
        a.insert("icon".into(), json!("power"));
        let st = ctx.hub.states.get(&id).map(|s| s.state).filter(|s| s != crate::core::STATE_UNAVAILABLE).unwrap_or_else(|| crate::core::STATE_UNKNOWN.into());
        ctx.hub.set_state(&id, &st, a, Context::new());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_parsing_and_packet() {
        let m = [0xaa, 0xbb, 0xcc, 0x01, 0x02, 0x03];
        for s in ["aa:bb:cc:01:02:03", "AA-BB-CC-01-02-03", "aabb.cc01.0203", "aabbcc010203"] {
            assert_eq!(parse_mac(s).unwrap(), m, "{s}");
        }
        assert!(parse_mac("aa:bb:cc").is_err());
        assert!(parse_mac("zz:bb:cc:01:02:03").is_err());
        let p = magic_packet(m);
        assert_eq!(&p[..6], &[0xff; 6]);
        assert_eq!(&p[6..12], &m);
        assert_eq!(&p[96..102], &m);
    }

    #[tokio::test]
    async fn sends_to_given_address() {
        let rx = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = rx.local_addr().unwrap().port();
        send_magic_packet("aa:bb:cc:01:02:03", Some("127.0.0.1"), Some(port)).await.unwrap();
        let mut buf = [0u8; 200];
        let n = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv(&mut buf)).await.unwrap().unwrap();
        assert_eq!(n, 102);
        assert_eq!(&buf[96..102], &[0xaa, 0xbb, 0xcc, 0x01, 0x02, 0x03]);
    }
}
