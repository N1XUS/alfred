//! ONVIF device / media / PTZ operations and their response parsers.

use super::soap::{self, Soap, NS_DEVICE, NS_EVENTS, NS_MEDIA, NS_MEDIA2, NS_PTZ};
use crate::util::xml::{escape, Element};
use anyhow::{anyhow, Result};
use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DeviceInfo {
    pub manufacturer: String,
    pub model: String,
    pub firmware: String,
    pub serial: String,
    pub hardware_id: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Services {
    pub media: Option<String>,
    pub media2: Option<String>,
    pub ptz: Option<String>,
    pub events: Option<String>,
    pub imaging: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoEncoder {
    pub encoding: String,
    pub width: u32,
    pub height: u32,
    pub fps: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profile {
    pub token: String,
    pub name: String,
    pub video: Option<VideoEncoder>,
    pub ptz: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Preset {
    pub token: String,
    pub name: String,
}

fn text_of(e: &Element, name: &str) -> String {
    e.find_text(name).unwrap_or_default()
}

/// `GetSystemDateAndTimeResponse` → device UTC time.
pub fn parse_system_time(resp: &Element) -> Option<chrono::DateTime<chrono::Utc>> {
    let sdt = resp.find("SystemDateAndTime")?;
    let dt = sdt.child("UTCDateTime").or_else(|| sdt.child("LocalDateTime"))?;
    let num = |p: &[&str]| -> Option<u32> { dt.path(p)?.text().parse().ok() };
    let date = chrono::NaiveDate::from_ymd_opt(num(&["Date", "Year"])? as i32, num(&["Date", "Month"])?, num(&["Date", "Day"])?)?;
    let time = chrono::NaiveTime::from_hms_opt(num(&["Time", "Hour"])?, num(&["Time", "Minute"])?, num(&["Time", "Second"])?.min(59))?;
    Some(chrono::DateTime::from_naive_utc_and_offset(date.and_time(time), chrono::Utc))
}

pub fn parse_device_info(resp: &Element) -> DeviceInfo {
    DeviceInfo {
        manufacturer: text_of(resp, "Manufacturer"),
        model: text_of(resp, "Model"),
        firmware: text_of(resp, "FirmwareVersion"),
        serial: text_of(resp, "SerialNumber"),
        hardware_id: text_of(resp, "HardwareId"),
    }
}

/// `GetCapabilitiesResponse` → service XAddrs.
pub fn parse_capabilities(resp: &Element) -> Services {
    let caps = resp.find("Capabilities");
    let x = |name: &str| caps.and_then(|c| c.child(name)).and_then(|e| e.child("XAddr")).map(|e| e.text().to_owned()).filter(|s| !s.is_empty());
    let media2 = caps.and_then(|c| c.find("Media2")).and_then(|m| m.child("XAddr")).map(|e| e.text().to_owned()).filter(|s| !s.is_empty());
    Services { media: x("Media"), media2, ptz: x("PTZ"), events: x("Events"), imaging: x("Imaging") }
}

/// `GetServicesResponse` → service XAddrs.
pub fn parse_services(resp: &Element) -> Services {
    let mut s = Services::default();
    for svc in resp.find_all("Service") {
        let ns = svc.child("Namespace").map(|e| e.text()).unwrap_or("");
        let Some(x) = svc.child("XAddr").map(|e| e.text().to_owned()).filter(|s| !s.is_empty()) else {
            continue;
        };
        match ns {
            NS_MEDIA => s.media = Some(x),
            NS_MEDIA2 => s.media2 = Some(x),
            NS_PTZ => s.ptz = Some(x),
            NS_EVENTS => s.events = Some(x),
            "http://www.onvif.org/ver20/imaging/wsdl" => s.imaging = Some(x),
            _ => {}
        }
    }
    s
}

pub fn parse_profiles(resp: &Element) -> Vec<Profile> {
    resp.find_all("Profiles")
        .into_iter()
        .filter_map(|p| {
            let token = p.attr("token")?.to_owned();
            let name = p.child("Name").map(|n| n.text().to_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| token.clone());
            let video = p.child("VideoEncoderConfiguration").map(|v| VideoEncoder {
                encoding: v.child("Encoding").map(|e| e.text().to_owned()).unwrap_or_default(),
                width: v.path(&["Resolution", "Width"]).and_then(|e| e.text().parse().ok()).unwrap_or(0),
                height: v.path(&["Resolution", "Height"]).and_then(|e| e.text().parse().ok()).unwrap_or(0),
                fps: v.path(&["RateControl", "FrameRateLimit"]).and_then(|e| e.text().parse().ok()),
            });
            Some(Profile { token, name, video, ptz: p.child("PTZConfiguration").is_some() })
        })
        .collect()
}

/// `MediaUri/Uri` of GetStreamUri / GetSnapshotUri.
pub fn parse_media_uri(resp: &Element) -> Option<String> {
    resp.find("MediaUri").and_then(|m| m.child("Uri")).map(|u| u.text().to_owned()).filter(|s| !s.is_empty())
}

pub fn parse_presets(resp: &Element) -> Vec<Preset> {
    resp.find_all("Preset")
        .into_iter()
        .filter_map(|p| {
            let token = p.attr("token")?.to_owned();
            let name = p.child("Name").map(|n| n.text().to_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| token.clone());
            Some(Preset { token, name })
        })
        .collect()
}

/// First MAC address from GetNetworkInterfaces.
pub fn parse_mac(resp: &Element) -> Option<String> {
    resp.find_all("HwAddress").into_iter().map(|e| e.text().to_ascii_lowercase()).find(|m| !m.is_empty() && m != "00:00:00:00:00:00")
}

/// Point an XAddr reported by the device at the host we were configured
/// with when it names another host (NAT, wrong interface).
pub fn rewrite_xaddr(xaddr: &str, base: &url::Url) -> String {
    let Ok(mut u) = url::Url::parse(xaddr) else {
        return xaddr.to_owned();
    };
    if u.host_str() == base.host_str() {
        return u.to_string();
    }
    let _ = u.set_host(base.host_str());
    let _ = u.set_port(base.port());
    let _ = u.set_scheme(base.scheme());
    u.to_string()
}

/// PTZ request parameters (velocities / translations in -1..1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PtzVector {
    pub pan: Option<f64>,
    pub tilt: Option<f64>,
    pub zoom: Option<f64>,
}

impl PtzVector {
    /// `tt:PanTilt` / `tt:Zoom` elements; pan/tilt are sent together when either is set.
    pub fn xml(&self) -> String {
        let mut s = String::new();
        if self.pan.is_some() || self.tilt.is_some() {
            s.push_str(&format!(r#"<tt:PanTilt x="{}" y="{}"/>"#, fmt_f(self.pan.unwrap_or(0.0)), fmt_f(self.tilt.unwrap_or(0.0))));
        }
        if let Some(z) = self.zoom {
            s.push_str(&format!(r#"<tt:Zoom x="{}"/>"#, fmt_f(z)));
        }
        s
    }
}

fn fmt_f(v: f64) -> String {
    let v = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" || s.is_empty() {
        "0".into()
    } else {
        s.to_owned()
    }
}

/// One connected ONVIF device.
pub struct OnvifDevice {
    pub soap: Soap,
    pub device_url: String,
    pub services: Services,
    pub info: DeviceInfo,
    /// Bumped by every PTZ move; a delayed Stop only fires if no newer move came.
    pub ptz_generation: AtomicU64,
}

impl std::fmt::Debug for OnvifDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnvifDevice").field("info", &self.info).finish_non_exhaustive()
    }
}

pub async fn get_system_time(soap: &Soap, device_url: &str) -> Result<chrono::DateTime<chrono::Utc>> {
    let r = soap.call_anonymous(device_url, &format!("{NS_DEVICE}/GetSystemDateAndTime"), "<tds:GetSystemDateAndTime/>").await?;
    parse_system_time(&r).ok_or_else(|| anyhow!("unreadable device time"))
}

impl OnvifDevice {
    /// Connect: clock offset, device info and service endpoints.
    pub async fn connect(base: &url::Url, username: &str, password: &str) -> Result<Arc<Self>> {
        let soap = Soap::new(username, password);
        let device_url = base.join("/onvif/device_service").map_err(|e| anyhow!("{e}"))?.to_string();
        match get_system_time(&soap, &device_url).await {
            Ok(t) => {
                let offset = t - chrono::Utc::now();
                if offset.num_seconds().abs() >= 300 {
                    tracing::warn!("onvif {}: device clock is {}s off; compensating", base.host_str().unwrap_or(""), offset.num_seconds());
                }
                soap.set_time_offset(offset);
            }
            Err(e) => tracing::debug!("onvif {}: GetSystemDateAndTime: {e:#}", base.host_str().unwrap_or("")),
        }
        let info = parse_device_info(&soap.call(&device_url, &format!("{NS_DEVICE}/GetDeviceInformation"), "<tds:GetDeviceInformation/>").await?);
        let mut services = match soap
            .call(&device_url, &format!("{NS_DEVICE}/GetCapabilities"), "<tds:GetCapabilities><tds:Category>All</tds:Category></tds:GetCapabilities>")
            .await
        {
            Ok(r) => parse_capabilities(&r),
            Err(e) => {
                tracing::debug!("onvif: GetCapabilities: {e:#}");
                Services::default()
            }
        };
        if services.media.is_none() {
            if let Ok(r) = soap
                .call(
                    &device_url,
                    &format!("{NS_DEVICE}/GetServices"),
                    "<tds:GetServices><tds:IncludeCapability>false</tds:IncludeCapability></tds:GetServices>",
                )
                .await
            {
                let s = parse_services(&r);
                services = Services {
                    media: s.media,
                    media2: services.media2.or(s.media2),
                    ptz: services.ptz.or(s.ptz),
                    events: services.events.or(s.events),
                    imaging: services.imaging.or(s.imaging),
                };
            }
        }
        for x in [&mut services.media, &mut services.media2, &mut services.ptz, &mut services.events, &mut services.imaging].into_iter().flatten() {
            *x = rewrite_xaddr(x, base);
        }
        Ok(Arc::new(Self { soap, device_url, services, info, ptz_generation: AtomicU64::new(0) }))
    }

    pub async fn mac(&self) -> Option<String> {
        let r = self.soap.call(&self.device_url, &format!("{NS_DEVICE}/GetNetworkInterfaces"), "<tds:GetNetworkInterfaces/>").await.ok()?;
        parse_mac(&r)
    }

    fn media(&self) -> Result<&str> {
        self.services.media.as_deref().ok_or_else(|| anyhow!("device has no media service"))
    }

    fn ptz_url(&self) -> Result<&str> {
        self.services.ptz.as_deref().ok_or_else(|| anyhow!("device has no PTZ service"))
    }

    pub async fn profiles(&self) -> Result<Vec<Profile>> {
        Ok(parse_profiles(&self.soap.call(self.media()?, &format!("{NS_MEDIA}/GetProfiles"), "<trt:GetProfiles/>").await?))
    }

    pub async fn stream_uri(&self, profile: &str) -> Result<String> {
        let body = format!(
            "<trt:GetStreamUri><trt:StreamSetup><tt:Stream>RTP-Unicast</tt:Stream><tt:Transport><tt:Protocol>RTSP</tt:Protocol></tt:Transport></trt:StreamSetup><trt:ProfileToken>{}</trt:ProfileToken></trt:GetStreamUri>",
            escape(profile)
        );
        parse_media_uri(&self.soap.call(self.media()?, &format!("{NS_MEDIA}/GetStreamUri"), &body).await?).ok_or_else(|| anyhow!("no stream URI"))
    }

    pub async fn snapshot_uri(&self, profile: &str) -> Result<String> {
        let body = format!("<trt:GetSnapshotUri><trt:ProfileToken>{}</trt:ProfileToken></trt:GetSnapshotUri>", escape(profile));
        parse_media_uri(&self.soap.call(self.media()?, &format!("{NS_MEDIA}/GetSnapshotUri"), &body).await?).ok_or_else(|| anyhow!("no snapshot URI"))
    }

    pub async fn presets(&self, profile: &str) -> Result<Vec<Preset>> {
        let body = format!("<tptz:GetPresets><tptz:ProfileToken>{}</tptz:ProfileToken></tptz:GetPresets>", escape(profile));
        Ok(parse_presets(&self.soap.call(self.ptz_url()?, &format!("{NS_PTZ}/GetPresets"), &body).await?))
    }

    fn bump(&self) -> u64 {
        self.ptz_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub async fn continuous_move(&self, profile: &str, velocity: PtzVector) -> Result<u64> {
        let gen = self.bump();
        let body = format!(
            "<tptz:ContinuousMove><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:Velocity>{}</tptz:Velocity></tptz:ContinuousMove>",
            escape(profile),
            velocity.xml()
        );
        self.soap.call(self.ptz_url()?, &format!("{NS_PTZ}/ContinuousMove"), &body).await?;
        Ok(gen)
    }

    pub async fn relative_move(&self, profile: &str, translation: PtzVector, speed: PtzVector) -> Result<()> {
        self.bump();
        let body = format!(
            "<tptz:RelativeMove><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:Translation>{}</tptz:Translation><tptz:Speed>{}</tptz:Speed></tptz:RelativeMove>",
            escape(profile),
            translation.xml(),
            speed.xml()
        );
        self.soap.call(self.ptz_url()?, &format!("{NS_PTZ}/RelativeMove"), &body).await.map(drop)
    }

    pub async fn absolute_move(&self, profile: &str, position: PtzVector, speed: PtzVector) -> Result<()> {
        self.bump();
        let body = format!(
            "<tptz:AbsoluteMove><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:Position>{}</tptz:Position><tptz:Speed>{}</tptz:Speed></tptz:AbsoluteMove>",
            escape(profile),
            position.xml(),
            speed.xml()
        );
        self.soap.call(self.ptz_url()?, &format!("{NS_PTZ}/AbsoluteMove"), &body).await.map(drop)
    }

    pub async fn goto_preset(&self, profile: &str, preset: &str, speed: PtzVector) -> Result<()> {
        self.bump();
        let body = format!(
            "<tptz:GotoPreset><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PresetToken>{}</tptz:PresetToken><tptz:Speed>{}</tptz:Speed></tptz:GotoPreset>",
            escape(profile),
            escape(preset),
            speed.xml()
        );
        self.soap.call(self.ptz_url()?, &format!("{NS_PTZ}/GotoPreset"), &body).await.map(drop)
    }

    pub async fn stop(&self, profile: &str, pan_tilt: bool, zoom: bool) -> Result<()> {
        self.bump();
        let body = format!(
            "<tptz:Stop><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PanTilt>{pan_tilt}</tptz:PanTilt><tptz:Zoom>{zoom}</tptz:Zoom></tptz:Stop>",
            escape(profile)
        );
        self.soap.call(self.ptz_url()?, &format!("{NS_PTZ}/Stop"), &body).await.map(drop)
    }

    /// Stop after `after` unless another PTZ command was issued meanwhile.
    pub fn stop_later(self: &Arc<Self>, profile: String, generation: u64, after: Duration) {
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            if me.ptz_generation.load(Ordering::SeqCst) != generation {
                return;
            }
            if let Err(e) = me.stop(&profile, true, true).await {
                tracing::warn!("onvif: PTZ stop: {e:#}");
            }
        });
    }
}

/// Map an error to a user-facing message (credentials rejected → clear text).
pub fn explain(e: anyhow::Error) -> anyhow::Error {
    if soap::is_auth_error(&e) {
        anyhow!("authentication failed: check the username / password and the camera clock ({e})")
    } else {
        e
    }
}
