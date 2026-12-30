//! Alfred — fast, AI-native home automation hub.

pub mod ai;
pub mod all_clear;
pub mod api;
pub mod auth;
pub mod automation;
pub mod bluetooth;
pub mod brief;
pub mod config;
pub mod core;
pub mod diagnostics;
pub mod discovery;
pub mod energy;
pub mod flows;
pub mod geocode;
pub mod house;
pub mod i18n;
pub mod integrations;
pub mod intents;
pub mod journey;
pub mod keepalive;
pub mod learning;
pub mod logbuf;
pub mod mcp;
pub mod mobile;
pub mod moves;
pub mod net_guard;
pub mod onboarding;
pub mod plugins;
pub mod remote;
pub mod repairs;
pub mod replace;
pub mod savings;
pub mod serve;
pub mod smart_charge;
pub mod smart_mow;
pub mod starting;
pub mod template;
pub mod terminal;
#[cfg(test)]
pub mod testkit;
pub mod themes;
pub mod tls;
pub mod update;
pub mod util;
pub mod voice;

/// Set by the restart API; main exits with code 10 so a supervisor restarts us.
pub static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
