//! Inbox tools over the persistent notification store (`crate::core::notifications`):
//! `list_notifications` (read) and `dismiss_notification` (one id, or all).

use super::{str_arg, Grant, Toolbox};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::sync::Arc;

pub fn handles(name: &str) -> bool {
    matches!(name, "list_notifications" | "dismiss_notification")
}

pub async fn run(t: &Arc<Toolbox>, _grant: &Grant, name: &str, args: &Value) -> Result<Value> {
    let store = &t.hub.notifications;
    match name {
        "list_notifications" => {
            let unread_only = args.get("unread_only").and_then(Value::as_bool).unwrap_or(false);
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 200) as usize;
            let items: Vec<Value> = store
                .list()
                .into_iter()
                .filter(|n| !unread_only || !n.read)
                .take(limit)
                .map(|n| json!({ "notification_id": n.notification_id, "title": n.title, "message": n.message, "created_at": n.created_at, "read": n.read, "source": n.source, "link": n.link }))
                .collect();
            Ok(json!({ "unread": store.unread(), "total": store.list().len(), "notifications": items }))
        }
        "dismiss_notification" => {
            if args.get("all").and_then(Value::as_bool) == Some(true) {
                return Ok(json!({ "dismissed": store.dismiss_all() }));
            }
            let Some(id) = str_arg(args, "notification_id") else { bail!("notification_id (or all: true) is required") };
            if !store.dismiss(&id) {
                bail!("notification {id} not found");
            }
            Ok(json!({ "dismissed": 1 }))
        }
        other => bail!("unknown tool {other}"),
    }
}
