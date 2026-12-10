//! `local_calendar`: a calendar stored on the hub (HA-compatible name). Writable
//! through `calendar.create_event` / `update_event` / `delete_event`.

use super::{CalEvent, Source};
use crate::core::Hub;
use crate::integrations::{Integration, Meta, SetupCtx};
use anyhow::Result;
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;

pub struct LocalCalendar;

const META: Meta = Meta::new("local_calendar", "Calendar", "A calendar stored on the hub: bin days, guests, holidays; automations can react to its events");

#[async_trait]
impl Integration for LocalCalendar {
    fn meta(&self) -> &Meta {
        &META
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": { "type": "string", "title": "Name", "default": "Home" },
                "icon": { "type": "string", "title": "Icon" },
                "color": { "type": "string", "title": "Colour", "description": "Hex colour in the calendar view, e.g. #3b82f6 (empty = automatic)" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let name = ctx.opt_str("name").unwrap_or_else(|| ctx.entry.title.clone());
        let key = format!("local_calendar/{}", ctx.entry.entry_id);
        let events: Vec<CalEvent> = ctx.hub.storage.get(&key)?.unwrap_or_default();
        let src = Arc::new(Store { hub: ctx.hub.clone(), key, events: Mutex::new(events) });
        super::register(ctx, &name, ctx.opt_str("icon"), src);
        Ok(())
    }
}

struct Store {
    hub: Arc<Hub>,
    key: String,
    events: Mutex<Vec<CalEvent>>,
}

impl Store {
    fn save(&self, events: &[CalEvent]) -> Result<()> {
        self.hub.storage.set(&self.key, &events)
    }
}

#[async_trait]
impl Source for Store {
    async fn list(&self) -> Result<Vec<CalEvent>> {
        Ok(self.events.lock().clone())
    }
    fn writable(&self) -> bool {
        true
    }
    async fn put(&self, ev: CalEvent) -> Result<()> {
        let mut list = self.events.lock().clone();
        match list.iter_mut().find(|e| e.uid == ev.uid) {
            Some(e) => *e = ev,
            None => list.push(ev),
        }
        self.save(&list)?;
        *self.events.lock() = list;
        Ok(())
    }
    async fn remove(&self, uid: &str) -> Result<bool> {
        let mut list = self.events.lock().clone();
        let before = list.len();
        list.retain(|e| e.uid != uid);
        if list.len() == before {
            return Ok(false);
        }
        self.save(&list)?;
        *self.events.lock() = list;
        Ok(true)
    }
}
