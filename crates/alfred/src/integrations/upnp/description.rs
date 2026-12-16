//! UPnP device description (`<root><device>…`) parsing.

use crate::util::xml::{self, Element};
use anyhow::{anyhow, Result};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Service {
    pub service_type: String,
    pub service_id: String,
    /// Absolute URLs (resolved against URLBase / the description location).
    pub control_url: String,
    pub event_url: String,
    pub scpd_url: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Device {
    pub device_type: String,
    pub friendly_name: String,
    pub manufacturer: String,
    pub model_name: String,
    pub model_number: String,
    pub serial: String,
    /// UDN without the `uuid:` prefix.
    pub udn: String,
    pub icon_url: Option<String>,
    pub services: Vec<Service>,
    pub devices: Vec<Device>,
    /// Sonos: `<roomName>`.
    pub room_name: Option<String>,
    /// Where the description was fetched from.
    pub location: String,
}

impl Device {
    /// Every service of this device and its embedded devices.
    pub fn all_services(&self) -> Vec<&Service> {
        let mut v: Vec<&Service> = self.services.iter().collect();
        for d in &self.devices {
            v.extend(d.all_services());
        }
        v
    }
    /// Service whose type starts with `prefix` (version-insensitive when the
    /// prefix ends with ':'), e.g. `urn:schemas-upnp-org:service:AVTransport:`.
    pub fn service(&self, prefix: &str) -> Option<&Service> {
        self.all_services().into_iter().find(|s| s.service_type.starts_with(prefix))
    }
    /// This device or an embedded one with a matching type prefix.
    pub fn device(&self, prefix: &str) -> Option<&Device> {
        if self.device_type.starts_with(prefix) {
            return Some(self);
        }
        self.devices.iter().find_map(|d| d.device(prefix))
    }
    pub fn host(&self) -> Option<String> {
        url::Url::parse(&self.location).ok()?.host_str().map(str::to_owned)
    }
}

fn join(base: &url::Url, u: &str) -> String {
    let u = u.trim();
    if u.is_empty() {
        return String::new();
    }
    base.join(u).map(|x| x.to_string()).unwrap_or_else(|_| u.to_owned())
}

fn parse_device(e: &Element, base: &url::Url, location: &str) -> Device {
    let t = |k: &str| e.child_text(k).unwrap_or("").to_owned();
    let services = e
        .child("serviceList")
        .map(|l| {
            l.children_named("service")
                .map(|s| Service {
                    service_type: s.child_text("serviceType").unwrap_or("").to_owned(),
                    service_id: s.child_text("serviceId").unwrap_or("").to_owned(),
                    control_url: join(base, s.child_text("controlURL").unwrap_or("")),
                    event_url: join(base, s.child_text("eventSubURL").unwrap_or("")),
                    scpd_url: join(base, s.child_text("SCPDURL").unwrap_or("")),
                })
                .collect()
        })
        .unwrap_or_default();
    let devices = e.child("deviceList").map(|l| l.children_named("device").map(|d| parse_device(d, base, location)).collect()).unwrap_or_default();
    // Biggest PNG / JPEG icon.
    let icon_url = e.child("iconList").and_then(|l| {
        l.children_named("icon")
            .filter(|i| i.child_text("mimetype").is_some_and(|m| m.contains("png") || m.contains("jpeg")))
            .max_by_key(|i| i.child_text("width").and_then(|w| w.parse::<u32>().ok()).unwrap_or(0))
            .and_then(|i| i.child_text("url").map(|u| join(base, u)))
    });
    let udn = t("UDN");
    Device {
        device_type: t("deviceType"),
        friendly_name: t("friendlyName"),
        manufacturer: t("manufacturer"),
        model_name: t("modelName"),
        model_number: t("modelNumber"),
        serial: t("serialNumber"),
        udn: udn.strip_prefix("uuid:").unwrap_or(&udn).to_owned(),
        icon_url,
        services,
        devices,
        room_name: e.text_of("roomName"),
        location: location.to_owned(),
    }
}

/// Parse a description document fetched from `location`.
pub fn parse(body: &str, location: &str) -> Result<Device> {
    let root = xml::parse_ci(body)?;
    let loc = url::Url::parse(location).map_err(|_| anyhow!("invalid description URL"))?;
    let base = root.child_text("URLBase").filter(|b| !b.is_empty()).and_then(|b| url::Url::parse(b).ok()).unwrap_or(loc);
    let dev = root.child("device").ok_or_else(|| anyhow!("description without <device>"))?;
    Ok(parse_device(dev, &base, location))
}

pub async fn fetch(http: &reqwest::Client, location: &str) -> Result<Device> {
    let res = http.get(location).send().await.map_err(|e| anyhow!("device description: {}", super::http_error(&e)))?;
    if !res.status().is_success() {
        return Err(anyhow!("device description: HTTP {}", res.status()));
    }
    let body = super::read_limited(res, 256 * 1024).await?;
    parse(&body, location)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_renderer_description() {
        let d = parse(include_str!("fixtures/dmr_description.xml"), "http://192.168.1.50:49152/description.xml").unwrap();
        assert_eq!(d.friendly_name, "Living Room Renderer");
        assert_eq!(d.manufacturer, "Acme");
        assert_eq!(d.udn, "5f9ec1b3-ed59-4c4f-9a4c-0123456789ab");
        assert_eq!(d.host().as_deref(), Some("192.168.1.50"));
        let avt = d.service("urn:schemas-upnp-org:service:AVTransport:").unwrap();
        assert_eq!(avt.control_url, "http://192.168.1.50:49152/upnp/control/AVTransport1");
        assert_eq!(avt.event_url, "http://192.168.1.50:49152/upnp/event/AVTransport1");
        assert!(d.service("urn:schemas-upnp-org:service:RenderingControl:").is_some());
        assert_eq!(d.icon_url.as_deref(), Some("http://192.168.1.50:49152/icons/large.png"));
        assert!(d.device("urn:schemas-upnp-org:device:MediaRenderer:").is_some());
    }

    #[test]
    fn parses_sonos_description_with_embedded_devices() {
        let d = parse(include_str!("../sonos/fixtures/device_description.xml"), "http://192.168.1.31:1400/xml/device_description.xml").unwrap();
        assert_eq!(d.udn, "RINCON_000E58A0B1C201400");
        assert_eq!(d.room_name.as_deref(), Some("Kitchen"));
        assert_eq!(d.model_name, "Sonos One");
        assert_eq!(d.service("urn:schemas-upnp-org:service:ZoneGroupTopology:").unwrap().control_url, "http://192.168.1.31:1400/ZoneGroupTopology/Control");
        assert_eq!(d.service("urn:schemas-upnp-org:service:AVTransport:").unwrap().control_url, "http://192.168.1.31:1400/MediaRenderer/AVTransport/Control");
        assert_eq!(
            d.service("urn:schemas-upnp-org:service:ContentDirectory:").unwrap().control_url,
            "http://192.168.1.31:1400/MediaServer/ContentDirectory/Control"
        );
    }
}
