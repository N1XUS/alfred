//! `list_phones`: phones paired with the Alfred app (docs/mobile-api.md). Users see their own,
//! admins those of the users they manage; never tokens, keys, webhook ids or push tokens.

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
    let system = grant.who.is_none();
    let auth = t.ext().ok().map(|e| e.auth.clone());
    // Same rule as Settings › Phones: own phones; admins those of the users they manage.
    let me = grant.user_id.as_deref().and_then(|id| auth.as_ref()?.user(id));
    let phones: Vec<Value> = m
        .devices()
        .into_iter()
        .filter(|d| system || me.as_ref().is_some_and(|u| m.may_manage(u, d)))
        .map(|d| {
            let owner = auth.as_ref().and_then(|a| a.user(&d.user_id)).map(|u| u.display_name());
            let mut v = d.public(owner);
            v["state"] = json!(t.hub.states.get(&d.tracker).map(|s| s.state));
            v
        })
        .collect();
    Ok(json!({ "phones": phones, "count": phones.len() }))
}
