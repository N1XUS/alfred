//! UPnP SOAP control: envelope building, response / fault parsing, calls.

use crate::util::xml;
use anyhow::{anyhow, bail, Result};
use std::collections::BTreeMap;

/// A SOAP action request envelope.
pub fn envelope(service_type: &str, action: &str, args: &[(&str, String)]) -> String {
    let mut body = String::new();
    for (k, v) in args {
        body.push_str(&format!("<{k}>{}</{k}>", xml::escape(v)));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{st}\">{body}</u:{action}></s:Body></s:Envelope>",
        st = xml::escape(service_type)
    )
}

/// UPnP error from a SOAP fault.
#[derive(Debug, Clone, PartialEq)]
pub struct UpnpError {
    pub code: Option<u32>,
    pub description: String,
}

impl std::fmt::Display for UpnpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.code {
            Some(c) => write!(f, "UPnP error {c}: {}", self.description),
            None => write!(f, "SOAP fault: {}", self.description),
        }
    }
}

impl std::error::Error for UpnpError {}

/// Out arguments of an `<u:ActionResponse>` (or the fault as an error).
pub fn parse_response(body: &str, action: &str) -> Result<BTreeMap<String, String>> {
    let root = xml::parse_ci(body)?;
    let b = root.find("Body").ok_or_else(|| anyhow!("SOAP response without Body"))?;
    if let Some(f) = b.find("Fault") {
        let code = f.find("errorCode").and_then(|e| e.text.trim().parse().ok());
        let desc = f
            .find("errorDescription")
            .map(|e| e.text.trim().to_owned())
            .or_else(|| f.find("faultstring").map(|e| e.text.trim().to_owned()))
            .unwrap_or_else(|| "unknown".into());
        return Err(UpnpError { code, description: desc }.into());
    }
    let want = format!("{action}Response");
    let resp = b.children.iter().find(|c| c.name.eq_ignore_ascii_case(&want)).or_else(|| b.children.first()).ok_or_else(|| anyhow!("empty SOAP response"))?;
    Ok(resp.children.iter().map(|c| (c.name.clone(), c.text.clone())).collect())
}

/// Text of a fault body when the HTTP status is 500.
pub fn fault_message(body: &str) -> Option<String> {
    parse_response(body, "").err().map(|e| e.to_string())
}

/// Call `action` on a service. Errors carry the UPnP error code.
pub async fn call(http: &reqwest::Client, control_url: &str, service_type: &str, action: &str, args: &[(&str, String)]) -> Result<BTreeMap<String, String>> {
    let res = http
        .post(control_url)
        .header("Content-Type", "text/xml; charset=\"utf-8\"")
        .header("SOAPACTION", format!("\"{service_type}#{action}\""))
        .body(envelope(service_type, action, args))
        .send()
        .await
        .map_err(|e| anyhow!("{action}: {}", super::http_error(&e)))?;
    let status = res.status();
    let body = super::read_limited(res, 4 << 20).await.map_err(|e| anyhow!("{action}: {e}"))?;
    if !status.is_success() {
        if let Some(m) = fault_message(&body) {
            bail!("{action}: {m}");
        }
        bail!("{action}: HTTP {status}");
    }
    parse_response(&body, action).map_err(|e| anyhow!("{action}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelopes_and_faults() {
        let e = envelope(
            "urn:schemas-upnp-org:service:AVTransport:1",
            "SetAVTransportURI",
            &[("InstanceID", "0".into()), ("CurrentURI", "http://x/a?b=1&c=2".into()), ("CurrentURIMetaData", "<DIDL-Lite/>".into())],
        );
        assert!(e.contains("<u:SetAVTransportURI xmlns:u=\"urn:schemas-upnp-org:service:AVTransport:1\">"));
        assert!(e.contains("<CurrentURI>http://x/a?b=1&amp;c=2</CurrentURI>"));
        assert!(e.contains("<CurrentURIMetaData>&lt;DIDL-Lite/&gt;</CurrentURIMetaData>"));
        // Round trip through the parser.
        let root = xml::parse_ci(&e).unwrap();
        assert_eq!(root.find("CurrentURIMetaData").unwrap().text, "<DIDL-Lite/>");

        let ok = include_str!("fixtures/soap_get_position_info.xml");
        let r = parse_response(ok, "GetPositionInfo").unwrap();
        assert_eq!(r["Track"], "3");
        assert_eq!(r["RelTime"], "0:01:02");
        assert!(r["TrackMetaData"].starts_with("<DIDL-Lite"));

        let fault = include_str!("fixtures/soap_fault.xml");
        let err = parse_response(fault, "Play").unwrap_err();
        let u = err.downcast_ref::<UpnpError>().unwrap();
        assert_eq!(u.code, Some(701));
        assert_eq!(u.description, "Transition not available");
        assert_eq!(fault_message(fault).unwrap(), "UPnP error 701: Transition not available");
    }
}
