//! In-memory ring buffer of recent log lines (served at /api/system/logs).

use parking_lot::Mutex;
use serde::Serialize;
use std::collections::VecDeque;
use std::fmt::Write as _;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub time: chrono::DateTime<chrono::Utc>,
    pub level: String,
    pub target: String,
    pub message: String,
}

static BUF: Mutex<VecDeque<Line>> = Mutex::new(VecDeque::new());
const MAX: usize = 2000;

pub fn tail(n: usize) -> Vec<Line> {
    let b = BUF.lock();
    b.iter().rev().take(n).cloned().collect()
}

pub struct RingLayer;

struct V(String);

impl Visit for V {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0.push_str(value);
        } else {
            let _ = write!(self.0, " {}={value}", field.name());
        }
    }
}

impl<S: Subscriber> Layer<S> for RingLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut v = V(String::new());
        event.record(&mut v);
        let mut b = BUF.lock();
        b.push_back(Line { time: chrono::Utc::now(), level: event.metadata().level().to_string(), target: event.metadata().target().to_owned(), message: v.0 });
        while b.len() > MAX {
            b.pop_front();
        }
    }
}
