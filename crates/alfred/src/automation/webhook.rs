//! Webhook triggers (`POST /api/webhook/<id>`, no auth: the id is the credential).
//!
//! - Methods: POST and PUT fire by default; GET / HEAD only when a trigger lists them in
//!   `allowed_methods` (a link preview, prefetch or `<img src>` must not run automations).
//! - `local_only`: the trigger ignores calls through the relay / Cloudflare or from public
//!   addresses. Absent = false, so webhooks saved before the option keep working remotely;
//!   new ones from the UI and the assistant are saved with `true`.
//! - Rate limit per id and per client address (bounded tables, see [`Guard`]), checked
//!   before the body is read; unknown ids are answered 200 without reading the body or
//!   firing anything, and are counted apart from real ids.
//! - New ids are 128-bit random ([`new_id`]); shorter ids still work, the UI suggests a new one.

use std::net::IpAddr;

use rand::RngCore;
use serde_json::{json, Value};

use super::engine::Engine;
use super::model::{parse_trigger, Automation, Trigger};
use crate::mobile::{rate_key, Limiter};

/// Methods a trigger may allow.
pub const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT"];
/// Methods allowed when a trigger does not say.
pub const DEFAULT_METHODS: &[&str] = &["POST", "PUT"];
/// Calls per minute per webhook id.
pub const PER_ID_PER_MIN: u32 = 60;
/// Calls per minute per client address (all ids).
pub const PER_IP_PER_MIN: u32 = 120;
/// Ids shorter than this (≈ 128 bits as base64url) count as weak.
pub const STRONG_LEN: usize = 22;
/// Largest webhook body (bytes); larger → 413.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// Per-id and per-address rate limits for `/api/webhook/<id>`. Addresses count by
/// [`rate_key`] (IPv6 by /64). Ids no trigger uses have their own table, so a flood of
/// made-up ids never pushes out or blocks the real ones (both get the same per-id budget,
/// so the answers do not tell them apart).
pub struct Guard {
    by_id: Limiter,
    unknown_by_id: Limiter,
    by_ip: Limiter,
}

impl Default for Guard {
    fn default() -> Self {
        Guard { by_id: Limiter::new(PER_ID_PER_MIN), unknown_by_id: Limiter::new(PER_ID_PER_MIN), by_ip: Limiter::new(PER_IP_PER_MIN) }
    }
}

impl Guard {
    /// `known`: a saved trigger uses this id ([`known`]).
    pub fn allow(&self, id: &str, ip: &str, known: bool) -> bool {
        if !self.by_ip.allow(&rate_key(ip)) {
            return false;
        }
        if known {
            self.by_id.allow(id)
        } else {
            // Made-up ids can be long: key them by a digest.
            use sha2::Digest as _;
            self.unknown_by_id.allow(&hex::encode(&sha2::Sha256::digest(id.as_bytes())[..16]))
        }
    }
}

/// Does any automation have a webhook trigger for `id`?
pub fn known(engine: &Engine, id: &str) -> bool {
    engine.list().iter().any(|a| {
        let r = if a.use_blueprint.is_some() { engine.resolve(a).ok() } else { None };
        r.as_ref().unwrap_or(a).triggers.iter().any(|t| matches!(parse_trigger(t), Ok(Trigger::Webhook { webhook_id, .. }) if webhook_id == id))
    })
}

/// A new webhook id: 16 random bytes, base64url (22 chars).
pub fn new_id() -> String {
    use base64::Engine as _;
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// Address on the home network (loopback, private, link-local, IPv6 ULA).
pub fn is_local_ip(ip: &str) -> bool {
    match ip.parse::<IpAddr>().map(|i| i.to_canonical()) {
        Ok(IpAddr::V4(v)) => v.is_private() || v.is_loopback() || v.is_link_local(),
        Ok(IpAddr::V6(v)) => v.is_loopback() || (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80,
        Err(_) => false,
    }
}

/// Does a `webhook` bus event (`webhook_id`, `method`, `local`) fire this trigger?
/// Events without `method` / `local` (fired by hand) count as a local POST.
pub fn matches(data: &Value, webhook_id: &str, allowed_methods: &[String], local_only: bool) -> bool {
    if data.get("webhook_id").and_then(Value::as_str) != Some(webhook_id) {
        return false;
    }
    let method = data.get("method").and_then(Value::as_str).unwrap_or("POST");
    let local = data.get("local").and_then(Value::as_bool).unwrap_or(true);
    allowed_methods.iter().any(|m| m.eq_ignore_ascii_case(method)) && (local || !local_only)
}

/// Does any automation have a webhook trigger for `id` that allows `method`?
/// Used for GET / HEAD, which fire nothing (405) unless a trigger opted in.
pub fn method_allowed(engine: &Engine, id: &str, method: &str) -> bool {
    engine.list().iter().any(|a| {
        let r = if a.use_blueprint.is_some() { engine.resolve(a).ok() } else { None };
        r.as_ref().unwrap_or(a).triggers.iter().any(|t| {
            matches!(parse_trigger(t), Ok(Trigger::Webhook { webhook_id, allowed_methods, .. })
                if webhook_id == id && allowed_methods.iter().any(|m| m.eq_ignore_ascii_case(method)))
        })
    })
}

/// Defaults for webhook triggers saved by the assistant / MCP: a missing or empty
/// `webhook_id` gets a new random one; a webhook id not used by any saved automation
/// gets `local_only: true` unless the trigger says otherwise.
pub fn fill_new(engine: &Engine, a: &mut Automation) {
    let existing: Vec<String> = engine
        .list()
        .iter()
        .flat_map(|x| x.triggers.iter().filter_map(|t| t.get("webhook_id").and_then(Value::as_str).map(str::to_owned)).collect::<Vec<_>>())
        .collect();
    for t in a.triggers.iter_mut() {
        let Some(o) = t.as_object_mut() else { continue };
        if o.get("platform").or_else(|| o.get("trigger")).and_then(Value::as_str) != Some("webhook") {
            continue;
        }
        let id = o.get("webhook_id").and_then(Value::as_str).unwrap_or("").to_owned();
        let is_new = id.is_empty() || !existing.contains(&id);
        if id.is_empty() {
            o.insert("webhook_id".into(), json!(new_id()));
        }
        if is_new && !o.contains_key("local_only") {
            o.insert("local_only".into(), json!(true));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_long_and_random() {
        let (a, b) = (new_id(), new_id());
        assert_eq!(a.len(), STRONG_LEN);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    #[test]
    fn local_addresses() {
        for ip in ["127.0.0.1", "192.168.1.5", "10.0.0.2", "172.16.4.4", "169.254.1.1", "::1", "fd00::1", "fe80::1", "::ffff:192.168.0.9"] {
            assert!(is_local_ip(ip), "{ip}");
        }
        for ip in ["8.8.8.8", "100.64.1.1", "2001:db8::1", "unknown", ""] {
            assert!(!is_local_ip(ip), "{ip}");
        }
    }

    #[test]
    fn methods_and_locality() {
        let post = vec!["POST".to_owned(), "PUT".to_owned()];
        let d = |m: &str, local: bool| json!({ "webhook_id": "h", "method": m, "local": local });
        assert!(matches(&d("POST", true), "h", &post, true));
        assert!(matches(&d("PUT", true), "h", &post, true));
        assert!(!matches(&d("GET", true), "h", &post, false), "GET is opt-in");
        assert!(matches(&d("GET", true), "h", &["GET".into()], false));
        assert!(!matches(&d("POST", false), "h", &post, true), "local_only refuses remote");
        assert!(matches(&d("POST", false), "h", &post, false));
        assert!(!matches(&d("POST", true), "other", &post, false));
        assert!(matches(&json!({ "webhook_id": "h" }), "h", &post, true), "hand-fired event = local POST");
    }

    #[test]
    fn guard_limits_per_id_and_per_ip() {
        for known in [true, false] {
            let g = Guard::default();
            for _ in 0..PER_ID_PER_MIN {
                assert!(g.allow("a", "10.0.0.1", known));
            }
            assert!(!g.allow("a", "10.0.0.2", known), "per id, known ids and made-up ones alike");
            let g = Guard::default();
            for i in 0..PER_IP_PER_MIN {
                assert!(g.allow(&format!("id{i}"), "10.0.0.1", known));
            }
            assert!(!g.allow("fresh", "10.0.0.1", known), "per address");
            assert!(g.allow("fresh", "10.0.0.3", known));
        }
    }

    #[test]
    fn ipv6_addresses_count_per_network() {
        let g = Guard::default();
        for i in 0..PER_IP_PER_MIN {
            assert!(g.allow(&format!("id{i}"), &format!("2001:db8:7:7::{i:x}"), true));
        }
        assert!(!g.allow("fresh", "2001:db8:7:7:ffff::1", true), "same /64");
        assert!(g.allow("fresh", "2001:db8:7:8::1", true), "another network");
    }

    #[test]
    fn a_flood_of_made_up_ids_does_not_block_real_ones() {
        let g = Guard::default();
        // A real id at its limit stays there: the flood cannot push its count out.
        for i in 0..PER_ID_PER_MIN {
            assert!(g.allow("busy-id", &format!("172.16.0.{i}"), true));
        }
        // Each made-up id from its own address (no per-address limit hit).
        for i in 0..(crate::mobile::LIMITER_KEYS * 2) {
            g.allow(&format!("guess{i}"), &format!("10.{}.{}.{}", i / 65536, (i / 256) % 256, i % 256), false);
        }
        assert!(g.allow("real-id", "192.168.1.9", true), "a real id still gets its budget");
        assert!(!g.allow("busy-id", "192.168.1.11", true), "a real id's count survives the flood");
        assert!(g.allow("brand-new-guess", "192.168.1.10", false), "and so does a new guess (no lock-out)");
    }
}
