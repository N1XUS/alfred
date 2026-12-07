//! The hub's own `update` entity (`update.alfred`), HA-compatible attributes
//! (`installed_version`, `latest_version`, `skipped_version`, `release_url`,
//! `title`, `in_progress`, `auto_update`). State `on` when a newer, not
//! skipped, version is known.
//!
//! The latest version comes from an optional `check_url` (JSON with `version`
//! or GitHub's `tag_name`, polled every 6 h); without one only the installed
//! version is reported. Services `update.skip` / `update.clear_skipped`;
//! `update.install` is refused (install via the OS image / package).

use crate::core::{Context, EntityOwner, Hub, ServiceCall};
use crate::integrations::{Integration, SetupCtx};
use anyhow::{bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub struct HubUpdate;

#[async_trait]
impl Integration for HubUpdate {
    fn domain(&self) -> &'static str {
        "update"
    }
    fn name(&self) -> &'static str {
        "Alfred update"
    }
    fn description(&self) -> &'static str {
        "Shows the installed Alfred version and whether a newer one is available"
    }
    fn single_instance(&self) -> bool {
        true
    }
    fn auto_setup(&self) -> bool {
        true
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "check_url": { "type": "string", "title": "Release feed URL", "format": "uri", "description": "JSON with \"version\" (or a GitHub releases/latest URL); empty = don't check" },
                "release_url": { "type": "string", "title": "Release notes URL", "format": "uri" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let id = ctx.add_entity("alfred", "update", "Alfred", None, None, None);
        let saved = super::restored(&ctx.hub, &id);
        let attr = |k: &str| saved.as_ref().and_then(|s| s.attributes.get(k)).and_then(Value::as_str).map(str::to_owned);
        let rt = Arc::new(Rt {
            hub: ctx.hub.clone(),
            id: id.clone(),
            release_url: ctx.opt_str("release_url"),
            inner: Mutex::new(Inner { latest: attr("latest_version").filter(|_| ctx.opt_str("check_url").is_some()), skipped: attr("skipped_version") }),
        });
        ctx.hub.services.set_owner(&id, rt.clone());
        rt.publish(&Context::new());
        if let Some(url) = ctx.opt_str("check_url") {
            let w = rt.clone();
            ctx.spawn(async move {
                let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).user_agent(concat!("alfred/", env!("CARGO_PKG_VERSION"))).build();
                let Ok(client) = client else { return };
                loop {
                    match fetch_latest(&client, &url).await {
                        Ok(v) => {
                            w.inner.lock().latest = Some(v);
                            w.publish(&Context::new());
                        }
                        Err(e) => tracing::debug!("update check {url}: {e:#}"),
                    }
                    tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
                }
            });
        }
        Ok(())
    }
}

async fn fetch_latest(client: &reqwest::Client, url: &str) -> Result<String> {
    let v: Value = client.get(url).send().await?.error_for_status()?.json().await?;
    let s = v.get("version").or_else(|| v.get("tag_name")).and_then(Value::as_str).ok_or_else(|| anyhow::anyhow!("no version in response"))?;
    Ok(s.trim_start_matches('v').to_owned())
}

/// `a` newer than `b` (dotted numeric compare; pre-release suffixes sort lower).
pub fn newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> (Vec<u64>, bool) {
        let (core, pre) = s.split_once('-').map(|(c, _)| (c, true)).unwrap_or((s, false));
        (core.split('.').map(|p| p.parse().unwrap_or(0)).collect(), pre)
    };
    let ((mut x, xp), (mut y, yp)) = (parse(a), parse(b));
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    match x.cmp(&y) {
        std::cmp::Ordering::Equal => !xp && yp,
        o => o == std::cmp::Ordering::Greater,
    }
}

struct Inner {
    latest: Option<String>,
    skipped: Option<String>,
}

struct Rt {
    hub: Arc<Hub>,
    id: String,
    release_url: Option<String>,
    inner: Mutex<Inner>,
}

impl Rt {
    fn publish(&self, ctx: &Context) {
        let installed = self.hub.version;
        let i = self.inner.lock();
        let latest = i.latest.clone().unwrap_or_else(|| installed.to_owned());
        let available = newer(&latest, installed) && i.skipped.as_deref() != Some(latest.as_str());
        let mut a = super::base_attrs("Alfred", None);
        a.insert("title".into(), json!("Alfred"));
        a.insert("installed_version".into(), json!(installed));
        a.insert("latest_version".into(), json!(latest));
        a.insert("skipped_version".into(), json!(i.skipped));
        a.insert("release_url".into(), json!(self.release_url));
        a.insert("release_summary".into(), Value::Null);
        a.insert("in_progress".into(), json!(false));
        a.insert("auto_update".into(), json!(false));
        a.insert("supported_features".into(), json!(0));
        a.insert("entity_picture".into(), Value::Null);
        self.hub.set_state(&self.id, if available { "on" } else { "off" }, a, ctx.clone());
    }
}

#[async_trait]
impl EntityOwner for Rt {
    fn owner_name(&self) -> String {
        "alfred_update".into()
    }
    async fn handle_service(&self, _hub: Arc<Hub>, call: ServiceCall) -> Result<Value> {
        match call.service.as_str() {
            "skip" => {
                let mut i = self.inner.lock();
                let latest = i.latest.clone().unwrap_or_else(|| self.hub.version.to_owned());
                if newer(&latest, self.hub.version) {
                    i.skipped = Some(latest);
                }
            }
            "clear_skipped" => self.inner.lock().skipped = None,
            "install" => bail!("Alfred can't install updates itself: update the package or OS image on the host"),
            other => bail!("update.{other} is not supported"),
        }
        self.publish(&call.context);
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn version_compare() {
        assert!(newer("0.2.0", "0.1.9"));
        assert!(newer("1.0", "0.9.9"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(newer("0.1.0", "0.1.0-beta.1"));
        assert!(!newer("0.1.0-beta.1", "0.1.0"));
        assert!(!newer("0.1", "0.1.0"));
    }

    #[tokio::test]
    async fn reports_version_and_skips() {
        let (h, _d) = hub();
        let _c = setup(&h, &HubUpdate, "update", "u1", json!({})).await.unwrap();
        assert_eq!(state(&h, "update.alfred"), "off");
        assert_eq!(attr(&h, "update.alfred", "installed_version"), json!(h.version));
        assert_eq!(attr(&h, "update.alfred", "latest_version"), json!(h.version));
        assert!(call(&h, "update", "install", json!({"entity_id": "update.alfred"})).await.is_err());
        // A newer version known (as if fetched).
        let mut st = h.states.get("update.alfred").unwrap();
        st.attributes.insert("latest_version".into(), json!("99.0.0"));
        h.states.set("update.alfred", "on", st.attributes, false, Context::new());
        let _c2 = setup(&h, &HubUpdate, "update", "u1", json!({"check_url": "http://127.0.0.1:9/none"})).await.unwrap();
        assert_eq!(state(&h, "update.alfred"), "on", "restored latest version");
        call(&h, "update", "skip", json!({"entity_id": "update.alfred"})).await.unwrap();
        assert_eq!(state(&h, "update.alfred"), "off");
        assert_eq!(attr(&h, "update.alfred", "skipped_version"), json!("99.0.0"));
        call(&h, "update", "clear_skipped", json!({"entity_id": "update.alfred"})).await.unwrap();
        assert_eq!(state(&h, "update.alfred"), "on");
    }
}
