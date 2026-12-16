//! Context origins for the `why` tool: maps recent context ids to what started them
//! (a user's service call, an automation run, an agent tool call), so a state's
//! context chain can be explained.

use super::{Grant, Source};
use crate::core::{Context, Hub, EVENT_AUTOMATION_TRIGGERED, EVENT_CALL_SERVICE};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

const MAX: usize = 4000;

#[derive(Debug, Clone, Serialize)]
pub struct Origin {
    pub context_id: String,
    pub parent_id: Option<String>,
    pub user_id: Option<String>,
    /// `service` | `automation` | `agent`
    pub kind: &'static str,
    pub label: String,
    pub at: DateTime<Utc>,
}

#[derive(Default)]
pub struct ContextTracker {
    inner: Mutex<(HashMap<String, Origin>, VecDeque<String>)>,
}

impl ContextTracker {
    /// Start listening to the bus (when a runtime is available).
    pub fn start(hub: &Arc<Hub>) -> Arc<Self> {
        let me = Arc::new(Self::default());
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let mut rx = hub.bus.subscribe();
            let weak = Arc::downgrade(&me);
            rt.spawn(async move {
                loop {
                    let ev = match rx.recv().await {
                        Ok(e) => e,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    };
                    let Some(me) = weak.upgrade() else { break };
                    let s = |k: &str| ev.data.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
                    match ev.event_type.as_str() {
                        EVENT_CALL_SERVICE => me.insert(&ev.context, "service", format!("{}.{}", s("domain"), s("service"))),
                        EVENT_AUTOMATION_TRIGGERED => {
                            me.insert(&ev.context, "automation", format!("{} ({}) triggered by {}", s("name"), s("entity_id"), s("source")))
                        }
                        _ => {}
                    }
                }
            });
        }
        me
    }

    fn insert(&self, ctx: &Context, kind: &'static str, label: String) {
        let mut g = self.inner.lock();
        let (map, order) = &mut *g;
        if map.contains_key(&ctx.id) {
            // First writer wins (an agent call is recorded before its service event).
            return;
        }
        map.insert(
            ctx.id.clone(),
            Origin { context_id: ctx.id.clone(), parent_id: ctx.parent_id.clone(), user_id: ctx.user_id.clone(), kind, label, at: Utc::now() },
        );
        order.push_back(ctx.id.clone());
        while order.len() > MAX {
            if let Some(old) = order.pop_front() {
                map.remove(&old);
            }
        }
    }

    pub fn record_tool(&self, ctx: &Context, grant: &Grant, tool: &str) {
        let who = match &grant.source {
            Source::Mcp { token_name, client, .. } => format!("MCP client {}", client.clone().or_else(|| token_name.clone()).unwrap_or_default()),
            Source::Assistant => "built-in assistant".into(),
            Source::Ui => "app".into(),
        };
        self.insert(ctx, "agent", format!("{who} tool {tool}"));
    }

    /// Chain from a context id up through its parents (max 8 hops).
    pub fn chain(&self, id: &str) -> Vec<Origin> {
        let g = self.inner.lock();
        let mut out = vec![];
        let mut cur = Some(id.to_owned());
        while let Some(c) = cur {
            if out.len() >= 8 {
                break;
            }
            match g.0.get(&c) {
                Some(o) => {
                    cur = o.parent_id.clone();
                    out.push(o.clone());
                }
                None => break,
            }
        }
        out
    }
}
