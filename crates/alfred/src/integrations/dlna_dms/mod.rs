//! DLNA Digital Media Server (HA `dlna_dms`): a UPnP ContentDirectory exposed
//! as a media source (`media-source://dlna_dms/<slug>/<object id>`), so NAS /
//! Plex-DLNA / minidlna libraries can be browsed and played on any player.
//!
//! - Discovery: SSDP `MediaServer:1` (LOCATION prefilled).
//! - Browse: `BrowseDirectChildren` (root object "0"); thumbnails proxied.
//! - Resolve: `BrowseMetadata` → first `<res>` URL (the server's own LAN URL).

#[cfg(test)]
mod tests;

use super::media_source::{self, BrowseMedia, Provider, Resolved};
use super::upnp::{self, description, didl, soap};
use super::{Integration, Meta, SetupCtx};
use crate::core::Hub;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::net::IpAddr;
use std::sync::Arc;

pub const DOMAIN: &str = "dlna_dms";

struct Server {
    slug: String,
    name: String,
    location: String,
    http: reqwest::Client,
    /// ContentDirectory control URL + service type (from the description).
    cd: Mutex<Option<(String, String)>>,
}

impl Server {
    async fn cd(&self) -> Result<(String, String)> {
        if let Some(c) = self.cd.lock().clone() {
            return Ok(c);
        }
        let d = description::fetch(&self.http, &self.location).await.map_err(|e| anyhow!("{} is not reachable: {e:#}", self.name))?;
        let s = d.service("urn:schemas-upnp-org:service:ContentDirectory:").ok_or_else(|| anyhow!("{} has no ContentDirectory service", self.name))?;
        let c = (s.control_url.clone(), s.service_type.clone());
        *self.cd.lock() = Some(c.clone());
        Ok(c)
    }

    async fn browse_cd(&self, object: &str, children: bool) -> Result<Vec<didl::Object>> {
        let (url, ty) = self.cd().await?;
        let flag = if children { "BrowseDirectChildren" } else { "BrowseMetadata" };
        let args = [
            ("ObjectID", object.to_owned()),
            ("BrowseFlag", flag.into()),
            ("Filter", "*".into()),
            ("StartingIndex", "0".into()),
            ("RequestedCount", media_source::MAX_CHILDREN.to_string()),
            ("SortCriteria", String::new()),
        ];
        let r = match soap::call(&self.http, &url, &ty, "Browse", &args).await {
            Ok(r) => r,
            Err(e) => {
                // Description may have changed (server restart on a new port).
                *self.cd.lock() = None;
                return Err(e);
            }
        };
        didl::parse(r.get("Result").map(String::as_str).unwrap_or(""))
    }

    fn art(&self, o: &didl::Object) -> Option<String> {
        let a = upnp::absolute(&self.location, o.album_art.as_deref()?);
        Some(if a.starts_with("http://") { media_source::proxy_url(&a, vec![]).unwrap_or(a) } else { a })
    }

    fn node(&self, o: &didl::Object) -> BrowseMedia {
        let (class, ctype) = didl::media_class(&o.class, o.is_container);
        let id = media_source::source_id(&self.id(), &media_source::urlencode(&o.id));
        let ctype = if o.is_container { ctype.to_owned() } else { o.mime().unwrap_or_else(|| ctype.to_owned()) };
        BrowseMedia {
            title: o.title.clone(),
            media_class: class.into(),
            media_content_id: id,
            media_content_type: ctype,
            can_play: !o.is_container && o.url().is_some(),
            can_expand: o.is_container,
            thumbnail: self.art(o),
            ..Default::default()
        }
    }
}

fn decode(path: &str) -> String {
    url::form_urlencoded::parse(format!("x={}", path.replace('+', "%2B")).as_bytes()).next().map(|(_, v)| v.into_owned()).unwrap_or_default()
}

#[async_trait]
impl Provider for Server {
    fn id(&self) -> String {
        format!("{DOMAIN}/{}", self.slug)
    }
    fn title(&self) -> String {
        self.name.clone()
    }
    async fn browse(&self, _hub: &Arc<Hub>, path: &str) -> Result<BrowseMedia> {
        let object = if path.is_empty() { "0".to_owned() } else { decode(path) };
        let kids = self.browse_cd(&object, true).await?;
        let title = if object == "0" {
            self.name.clone()
        } else {
            self.browse_cd(&object, false).await.ok().and_then(|v| v.into_iter().next()).map(|o| o.title).unwrap_or_else(|| object.clone())
        };
        let id = media_source::source_id(&self.id(), if object == "0" { "" } else { path });
        Ok(BrowseMedia::dir(title, id, "directory").with_children(kids.iter().map(|o| self.node(o)).collect()))
    }
    async fn resolve(&self, _hub: &Arc<Hub>, path: &str, _toward: Option<IpAddr>) -> Result<Resolved> {
        let object = decode(path);
        let o = self.browse_cd(&object, false).await?.into_iter().next().ok_or_else(|| anyhow!("{object} not found on {}", self.name))?;
        if o.is_container {
            bail!("{} is a folder, not a playable item", o.title);
        }
        let url = o.url().map(|u| upnp::absolute(&self.location, u)).ok_or_else(|| anyhow!("{} has no playable resource", o.title))?;
        Ok(Resolved { url, mime_type: o.mime(), title: Some(o.title.clone()), thumbnail: self.art(&o) })
    }
}

pub struct DlnaDms;

const META: Meta = Meta::new(
    DOMAIN,
    "DLNA Digital Media Server",
    "Browse and play music, videos and photos from DLNA / UPnP media servers (NAS, minidlna, Plex / Jellyfin DLNA) in the media browser.",
);

#[async_trait]
impl Integration for DlnaDms {
    fn meta(&self) -> &Meta {
        &META
    }
    fn discovery(&self) -> crate::discovery::Matchers {
        use crate::discovery::SsdpMatcher;
        let mut p = std::collections::BTreeMap::new();
        p.insert("location".to_owned(), "{header:location}".to_owned());
        let ssdp = vec![SsdpMatcher {
            st: Some("urn:schemas-upnp-org:device:MediaServer:1".into()),
            unique_id: Some("{uuid}".into()),
            title: Some("{friendly_name|header:server}".into()),
            prefill: p,
            ..Default::default()
        }];
        crate::discovery::Matchers { ssdp, ..Default::default() }
    }
    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["location"],
            "properties": {
                "location": { "type": "string", "title": "Device description URL", "examples": ["http://192.168.1.20:8200/rootDesc.xml"], "description": "Filled in by discovery (SSDP LOCATION)." },
                "name": { "type": "string", "title": "Name (default: server name)" }
            }
        })
    }

    async fn setup(&self, ctx: &mut SetupCtx) -> Result<()> {
        let location = super::dlna_dmr::clean_location(&ctx.opt_str("location").ok_or_else(|| anyhow!("location is required"))?)?;
        let http = upnp::http();
        let (udn, dev_name, model, manufacturer, cd) = match description::fetch(&http, &location).await {
            Ok(d) => {
                let s = d
                    .service("urn:schemas-upnp-org:service:ContentDirectory:")
                    .ok_or_else(|| anyhow!("{} is not a media server (no ContentDirectory service)", d.friendly_name))?;
                let cd = Some((s.control_url.clone(), s.service_type.clone()));
                let mut o = Map::new();
                o.insert("udn".into(), json!(d.udn));
                o.insert("device_name".into(), json!(d.friendly_name));
                o.insert("model".into(), json!(d.model_name));
                o.insert("manufacturer".into(), json!(d.manufacturer));
                let _ = super::tvcommon::persist_options(&ctx.hub, &ctx.entry.entry_id, o);
                (d.udn, d.friendly_name, d.model_name, d.manufacturer, cd)
            }
            Err(e) => match ctx.opt_str("udn") {
                Some(u) => (
                    u,
                    ctx.opt_str("device_name").unwrap_or_default(),
                    ctx.opt_str("model").unwrap_or_default(),
                    ctx.opt_str("manufacturer").unwrap_or_default(),
                    None,
                ),
                None => bail!("cannot reach the media server at {location}: {e:#}"),
            },
        };
        let name =
            ctx.opt_str("name").filter(|n| !n.is_empty()).or_else(|| Some(dev_name).filter(|n| !n.is_empty())).unwrap_or_else(|| ctx.entry.title.clone());
        let slug = crate::core::slugify(&name);
        let device = super::webostv::device_for(
            DOMAIN,
            &name,
            if manufacturer.is_empty() { "DLNA" } else { &manufacturer },
            Some(model).filter(|m| !m.is_empty()),
            &udn,
        );
        ctx.hub.registry.upsert_device(crate::core::registry::Device { platform: DOMAIN.into(), ..device });
        let srv = Arc::new(Server { slug, name, location, http, cd: Mutex::new(cd) });
        let guard = media_source::register(&ctx.hub, srv);
        // Unregistered when the entry unloads (task aborted → guard dropped).
        ctx.spawn(async move {
            let _guard = guard;
            std::future::pending::<()>().await
        });
        Ok(())
    }
}
