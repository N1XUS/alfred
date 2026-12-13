//! `list_phones`: phones paired with the Alfred app (docs/mobile-api.md). Users see their own,
//! admins all; never tokens, keys, webhook ids or push tokens.

use super::{Grant, Toolbox};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::sync::Arc;

pub fn handles(name: &str) -> bool {
    name == "list_phones"
}

pub async fn run(t: &Arc<Toolbox>, grant: &Grant, name: &str, _args: &Value) -> Result<Value> {
    if name != "list_phones" {
        bail!("unknown tool {name}");
    }
    let m = crate::mobile::Mobile::of(&t.hub);
    let admin = grant.who.as_ref().is_none_or(|p| p.is_admin());
    let auth = t.ext().ok().map(|e| e.auth.clone());
    let phones: Vec<Value> = m
        .devices()
        .into_iter()
        .filter(|d| admin || grant.user_id.as_deref() == Some(d.user_id.as_str()))
        .map(|d| {
            let owner = auth.as_ref().and_then(|a| a.user(&d.user_id)).map(|u| u.display_name());
            let mut v = d.public(owner);
            v["state"] = json!(t.hub.states.get(&d.tracker).map(|s| s.state));
            v
        })
        .collect();
    Ok(json!({ "phones": phones, "count": phones.len() }))
}
