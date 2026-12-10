//! Persistent notifications (HA `persistent_notification`): messages for the
//! people in the house that stay until dismissed. Kept in one kv key, newest
//! first, at most [`MAX_NOTIFICATIONS`]; the oldest fall off. A
//! `notification_id` replaces an earlier notification with the same id (like
//! HA), so integrations can update one message instead of piling up. Every
//! change fires [`EVENT_NOTIFICATIONS_UPDATED`] (the UI bell re-fetches).

use super::bus::EventBus;
use super::storage::Storage;
use super::types::{Context, Event};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// HA's event name, so HA-style clients listening for it keep working.
pub const EVENT_NOTIFICATIONS_UPDATED: &str = "persistent_notifications_updated";
pub const MAX_NOTIFICATIONS: usize = 200;
const K_NOTIFICATIONS: &str = "core/notifications";
const MAX_TITLE: usize = 200;
const MAX_MESSAGE: usize = 4000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub notification_id: String,
    pub title: String,
    pub message: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub read: bool,
    /// Who created it: `hub` (Alfred itself), `service` (an automation / service call), `ai`, …
    #[serde(default)]
    pub source: String,
    /// Where to look: a UI route (`#/integrations`) or an http(s) URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// A notification to create.
#[derive(Debug, Clone, Default)]
pub struct NewNotification {
    /// Replaces the notification with this id; a new id when `None`.
    pub id: Option<String>,
    pub title: String,
    pub message: String,
    pub source: String,
    pub link: Option<String>,
}

pub struct Notifications {
    storage: Storage,
    bus: EventBus,
    /// Newest first.
    items: Mutex<Vec<Notification>>,
}

fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}

/// Only UI routes and web links: no `javascript:` / `data:` in a clickable link.
fn safe_link(link: Option<String>) -> Option<String> {
    link.map(|l| l.trim().to_owned()).filter(|l| l.starts_with("#/") || l.starts_with("https://") || l.starts_with("http://") || (l.starts_with('/') && !l.starts_with("//")))
}

impl Notifications {
    pub fn load(storage: Storage, bus: EventBus) -> Self {
        let mut items: Vec<Notification> = storage.get(K_NOTIFICATIONS).ok().flatten().unwrap_or_default();
        items.truncate(MAX_NOTIFICATIONS);
        Self { storage, bus, items: Mutex::new(items) }
    }

    /// All notifications, newest first.
    pub fn list(&self) -> Vec<Notification> {
        self.items.lock().clone()
    }

    pub fn unread(&self) -> usize {
        self.items.lock().iter().filter(|n| !n.read).count()
    }

    /// Create (or replace by id) a notification; it is unread and goes to the top. Without an id, a repeat of the
    /// newest notification (same title and message) only refreshes it, so a flapping error does not fill the list.
    pub fn create(&self, n: NewNotification) -> Notification {
        let title = clip(n.title.trim(), MAX_TITLE);
        let message = clip(&n.message, MAX_MESSAGE);
        let now = Utc::now();
        let created = {
            let mut items = self.items.lock();
            let id = match n.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(id) => {
                    items.retain(|x| x.notification_id != id);
                    clip(id, 100)
                }
                None => match items.first() {
                    Some(top) if top.title == title && top.message == message => {
                        let id = top.notification_id.clone();
                        items.remove(0);
                        id
                    }
                    _ => ulid::Ulid::new().to_string().to_lowercase(),
                },
            };
            let created = Notification { notification_id: id, title, message, created_at: now, read: false, source: n.source, link: safe_link(n.link) };
            items.insert(0, created.clone());
            items.truncate(MAX_NOTIFICATIONS);
            created
        };
        self.changed();
        created
    }

    /// Remove one; false when it does not exist.
    pub fn dismiss(&self, id: &str) -> bool {
        let removed = {
            let mut items = self.items.lock();
            let before = items.len();
            items.retain(|x| x.notification_id != id);
            items.len() != before
        };
        if removed {
            self.changed();
        }
        removed
    }

    /// Remove all; returns how many there were.
    pub fn dismiss_all(&self) -> usize {
        let n = std::mem::take(&mut *self.items.lock()).len();
        if n > 0 {
            self.changed();
        }
        n
    }

    /// Mark one (`Some(id)`) or all (`None`) as read; returns how many changed.
    pub fn mark_read(&self, id: Option<&str>) -> usize {
        let n = {
            let mut items = self.items.lock();
            let mut n = 0;
            for x in items.iter_mut().filter(|x| !x.read && id.is_none_or(|id| x.notification_id == id)) {
                x.read = true;
                n += 1;
            }
            n
        };
        if n > 0 {
            self.changed();
        }
        n
    }

    fn changed(&self) {
        let (items, unread) = {
            let items = self.items.lock();
            (items.clone(), items.iter().filter(|n| !n.read).count())
        };
        // Lazy: notifications are rare and small; the next synced commit (or shutdown) makes them durable.
        if let Err(e) = self.storage.set_lazy(K_NOTIFICATIONS, &items) {
            tracing::warn!("saving notifications: {e:#}");
        }
        self.bus.fire(Event::new(EVENT_NOTIFICATIONS_UPDATED, json!({ "count": items.len(), "unread": unread }), Context::new()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new(title: &str, message: &str, id: Option<&str>) -> NewNotification {
        NewNotification { id: id.map(str::to_owned), title: title.into(), message: message.into(), source: "test".into(), link: None }
    }

    #[test]
    fn create_replace_dismiss_and_persist() {
        let (storage, _d) = Storage::temp();
        let bus = EventBus::new();
        let mut rx = bus.subscribe();
        let n = Notifications::load(storage.clone(), bus.clone());
        let a = n.create(new("Laundry", "Done", None));
        let b = n.create(new("Door", "Open", Some("door")));
        assert_eq!(n.list().iter().map(|x| x.notification_id.clone()).collect::<Vec<_>>(), vec!["door".to_owned(), a.notification_id.clone()]);
        assert_eq!(rx.try_recv().unwrap().event_type, EVENT_NOTIFICATIONS_UPDATED);
        // Same id replaces (and moves to the top).
        n.create(new("Door", "Closed", Some("door")));
        assert_eq!(n.list().len(), 2);
        assert_eq!(n.list()[0].message, "Closed");
        // An identical repeat of the newest only refreshes it.
        n.create(new("Door", "Closed", None));
        assert_eq!(n.list().len(), 2);
        assert_eq!(n.unread(), 2);
        assert_eq!(n.mark_read(Some("door")), 1);
        assert_eq!(n.unread(), 1);
        assert!(n.dismiss(&a.notification_id));
        assert!(!n.dismiss("nope"));
        // Survives a restart.
        let again = Notifications::load(storage.clone(), bus.clone());
        assert_eq!(again.list(), n.list());
        assert_eq!(again.list()[0].notification_id, b.notification_id);
        assert!(again.list()[0].read);
        assert_eq!(n.dismiss_all(), 1);
        assert!(Notifications::load(storage, bus).list().is_empty());
    }

    #[test]
    fn bounded_and_sanitized() {
        let (storage, _d) = Storage::temp();
        let n = Notifications::load(storage, EventBus::new());
        for i in 0..MAX_NOTIFICATIONS + 5 {
            n.create(new(&format!("n{i}"), "x", None));
        }
        assert_eq!(n.list().len(), MAX_NOTIFICATIONS);
        assert_eq!(n.list()[0].title, format!("n{}", MAX_NOTIFICATIONS + 4));
        let x = n.create(NewNotification { link: Some("javascript:alert(1)".into()), ..new("t", &"m".repeat(MAX_MESSAGE + 10), None) });
        assert_eq!(x.link, None);
        assert_eq!(x.message.chars().count(), MAX_MESSAGE + 1);
        let y = n.create(NewNotification { link: Some("#/integrations".into()), ..new("t2", "m", None) });
        assert_eq!(y.link.as_deref(), Some("#/integrations"));
        assert_eq!(n.mark_read(None), MAX_NOTIFICATIONS);
        assert_eq!(n.unread(), 0);
    }
}
