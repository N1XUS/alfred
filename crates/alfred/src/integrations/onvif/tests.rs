//! Pure-parse fixtures (modeled on Hikvision / Dahua / Reolink output) and a
//! loopback mock ONVIF server. Nothing here touches the LAN.

use super::device::*;
use super::discovery::*;
use super::events::*;
use super::soap::*;
use super::xml;
use super::*;
use crate::core::storage::Storage;
use crate::core::{Context, Target};
use crate::integrations::camera::digest::{parse_params, DigestChallenge};
use crate::integrations::ConfigEntry;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn env(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:soapenc="http://www.w3.org/2003/05/soap-encoding" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:tt="http://www.onvif.org/ver10/schema" xmlns:tds="http://www.onvif.org/ver10/device/wsdl" xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tev="http://www.onvif.org/ver10/events/wsdl" xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2" xmlns:wsa5="http://www.w3.org/2005/08/addressing" xmlns:tns1="http://www.onvif.org/ver10/topics" xmlns:ter="http://www.onvif.org/ver10/error">
<env:Header/>
<env:Body>{body}</env:Body>
</env:Envelope>"#
    )
}

const SYSTEM_TIME: &str = r#"<tds:GetSystemDateAndTimeResponse><tds:SystemDateAndTime><tt:DateTimeType>NTP</tt:DateTimeType><tt:DaylightSavings>false</tt:DaylightSavings><tt:TimeZone><tt:TZ>CST-8:00:00</tt:TZ></tt:TimeZone><tt:UTCDateTime><tt:Time><tt:Hour>9</tt:Hour><tt:Minute>58</tt:Minute><tt:Second>30</tt:Second></tt:Time><tt:Date><tt:Year>2026</tt:Year><tt:Month>12</tt:Month><tt:Day>6</tt:Day></tt:Date></tt:UTCDateTime><tt:LocalDateTime><tt:Time><tt:Hour>17</tt:Hour><tt:Minute>58</tt:Minute><tt:Second>30</tt:Second></tt:Time><tt:Date><tt:Year>2026</tt:Year><tt:Month>12</tt:Month><tt:Day>6</tt:Day></tt:Date></tt:LocalDateTime></tds:SystemDateAndTime></tds:GetSystemDateAndTimeResponse>"#;

const DEVICE_INFO: &str = r#"<tds:GetDeviceInformationResponse><tds:Manufacturer>HIKVISION</tds:Manufacturer><tds:Model>DS-2DE2A404IW-DE3</tds:Model><tds:FirmwareVersion>V5.6.15 build 200925</tds:FirmwareVersion><tds:SerialNumber>DS-2DE2A404IW-DE320201021CCWRF12345678</tds:SerialNumber><tds:HardwareId>88</tds:HardwareId></tds:GetDeviceInformationResponse>"#;

fn capabilities(base: &str) -> String {
    format!(
        r#"<tds:GetCapabilitiesResponse><tds:Capabilities><tt:Analytics><tt:XAddr>{base}/onvif/Analytics</tt:XAddr><tt:RuleSupport>true</tt:RuleSupport><tt:AnalyticsModuleSupport>true</tt:AnalyticsModuleSupport></tt:Analytics><tt:Device><tt:XAddr>{base}/onvif/device_service</tt:XAddr><tt:Network><tt:IPFilter>true</tt:IPFilter></tt:Network></tt:Device><tt:Events><tt:XAddr>{base}/onvif/Events</tt:XAddr><tt:WSSubscriptionPolicySupport>true</tt:WSSubscriptionPolicySupport><tt:WSPullPointSupport>true</tt:WSPullPointSupport><tt:WSPausableSubscriptionManagerInterfaceSupport>false</tt:WSPausableSubscriptionManagerInterfaceSupport></tt:Events><tt:Imaging><tt:XAddr>{base}/onvif/Imaging</tt:XAddr></tt:Imaging><tt:Media><tt:XAddr>{base}/onvif/Media</tt:XAddr><tt:StreamingCapabilities><tt:RTPMulticast>true</tt:RTPMulticast><tt:RTP_TCP>true</tt:RTP_TCP><tt:RTP_RTSP_TCP>true</tt:RTP_RTSP_TCP></tt:StreamingCapabilities></tt:Media><tt:PTZ><tt:XAddr>{base}/onvif/PTZ</tt:XAddr></tt:PTZ><tt:Extension><tt:DeviceIO><tt:XAddr>{base}/onvif/DeviceIO</tt:XAddr></tt:DeviceIO></tt:Extension></tds:Capabilities></tds:GetCapabilitiesResponse>"#
    )
}

const PROFILES: &str = r#"<trt:GetProfilesResponse><trt:Profiles token="Profile_1" fixed="true"><tt:Name>mainStream</tt:Name><tt:VideoSourceConfiguration token="VideoSourceToken"><tt:Name>VideoSourceConfig</tt:Name><tt:UseCount>2</tt:UseCount><tt:SourceToken>VideoSource_1</tt:SourceToken><tt:Bounds x="0" y="0" width="2560" height="1440"></tt:Bounds></tt:VideoSourceConfiguration><tt:VideoEncoderConfiguration token="VideoEncoderToken_1"><tt:Name>VideoEncoder_1</tt:Name><tt:UseCount>1</tt:UseCount><tt:Encoding>H264</tt:Encoding><tt:Resolution><tt:Width>2560</tt:Width><tt:Height>1440</tt:Height></tt:Resolution><tt:Quality>3.000000</tt:Quality><tt:RateControl><tt:FrameRateLimit>25</tt:FrameRateLimit><tt:EncodingInterval>1</tt:EncodingInterval><tt:BitrateLimit>4096</tt:BitrateLimit></tt:RateControl><tt:H264><tt:GovLength>50</tt:GovLength><tt:H264Profile>Main</tt:H264Profile></tt:H264><tt:SessionTimeout>PT5S</tt:SessionTimeout></tt:VideoEncoderConfiguration><tt:PTZConfiguration token="PTZToken"><tt:Name>PTZ</tt:Name><tt:UseCount>2</tt:UseCount><tt:NodeToken>PTZNODETOKEN</tt:NodeToken><tt:DefaultContinuousPanTiltVelocitySpace>http://www.onvif.org/ver10/tptz/PanTiltSpaces/VelocityGenericSpace</tt:DefaultContinuousPanTiltVelocitySpace><tt:DefaultPTZTimeout>PT300S</tt:DefaultPTZTimeout></tt:PTZConfiguration></trt:Profiles><trt:Profiles token="Profile_2" fixed="true"><tt:Name>subStream</tt:Name><tt:VideoSourceConfiguration token="VideoSourceToken"><tt:Name>VideoSourceConfig</tt:Name><tt:SourceToken>VideoSource_1</tt:SourceToken></tt:VideoSourceConfiguration><tt:VideoEncoderConfiguration token="VideoEncoderToken_2"><tt:Name>VideoEncoder_2</tt:Name><tt:Encoding>H264</tt:Encoding><tt:Resolution><tt:Width>640</tt:Width><tt:Height>360</tt:Height></tt:Resolution><tt:RateControl><tt:FrameRateLimit>15</tt:FrameRateLimit></tt:RateControl></tt:VideoEncoderConfiguration></trt:Profiles></trt:GetProfilesResponse>"#;

const STREAM_URI: &str = r#"<trt:GetStreamUriResponse><trt:MediaUri><tt:Uri>rtsp://127.0.0.1:554/Streaming/Channels/101?transportmode=unicast&amp;profile=Profile_1</tt:Uri><tt:InvalidAfterConnect>false</tt:InvalidAfterConnect><tt:InvalidAfterReboot>false</tt:InvalidAfterReboot><tt:Timeout>PT60S</tt:Timeout></trt:MediaUri></trt:GetStreamUriResponse>"#;

fn snapshot_uri(base: &str) -> String {
    format!(
        r#"<trt:GetSnapshotUriResponse><trt:MediaUri><tt:Uri>{base}/onvif-http/snapshot?Profile_1</tt:Uri><tt:InvalidAfterConnect>false</tt:InvalidAfterConnect><tt:InvalidAfterReboot>false</tt:InvalidAfterReboot><tt:Timeout>PT60S</tt:Timeout></trt:MediaUri></trt:GetSnapshotUriResponse>"#
    )
}

const PRESETS: &str = r#"<tptz:GetPresetsResponse><tptz:Preset token="1"><tt:Name>Gate</tt:Name><tt:PTZPosition><tt:PanTilt x="0.1" y="0.2" space="http://www.onvif.org/ver10/tptz/PanTiltSpaces/PositionGenericSpace"/><tt:Zoom x="0" /></tt:PTZPosition></tptz:Preset><tptz:Preset token="2"><tt:Name>Drive &amp; Door</tt:Name></tptz:Preset></tptz:GetPresetsResponse>"#;

const FAULT: &str = r#"<env:Fault><env:Code><env:Value>env:Sender</env:Value><env:Subcode><env:Value>ter:NotAuthorized</env:Value></env:Subcode></env:Code><env:Reason><env:Text xml:lang="en">Sender not Authorized</env:Text></env:Reason></env:Fault>"#;

fn subscription(base: &str) -> String {
    format!(
        r#"<tev:CreatePullPointSubscriptionResponse><tev:SubscriptionReference><wsa5:Address>{base}/onvif/Events/PullSubManager_20261206T095830Z_0</wsa5:Address></tev:SubscriptionReference><wsnt:CurrentTime>2026-12-06T09:58:30Z</wsnt:CurrentTime><wsnt:TerminationTime>2026-12-06T09:59:30Z</wsnt:TerminationTime></tev:CreatePullPointSubscriptionResponse>"#
    )
}

const PULL_EVENTS: &str = r#"<tev:PullMessagesResponse><tev:CurrentTime>2026-12-06T09:58:31Z</tev:CurrentTime><tev:TerminationTime>2026-12-06T09:59:31Z</tev:TerminationTime><wsnt:NotificationMessage><wsnt:Topic Dialect="http://www.onvif.org/ver10/tev/topicExpression/ConcreteSet">tns1:RuleEngine/CellMotionDetector/Motion</wsnt:Topic><wsnt:Message><tt:Message UtcTime="2026-12-06T09:58:31Z" PropertyOperation="Changed"><tt:Source><tt:SimpleItem Name="VideoSourceConfigurationToken" Value="VideoSourceToken"/><tt:SimpleItem Name="VideoAnalyticsConfigurationToken" Value="VideoAnalyticsToken"/><tt:SimpleItem Name="Rule" Value="MyMotionDetectorRule"/></tt:Source><tt:Data><tt:SimpleItem Name="IsMotion" Value="true"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage><wsnt:NotificationMessage><wsnt:Topic Dialect="http://www.onvif.org/ver10/tev/topicExpression/ConcreteSet">tns1:RuleEngine/TamperDetector/Tamper</wsnt:Topic><wsnt:Message><tt:Message UtcTime="2026-12-06T09:58:31Z" PropertyOperation="Initialized"><tt:Source><tt:SimpleItem Name="VideoSourceConfigurationToken" Value="VideoSourceToken"/><tt:SimpleItem Name="VideoAnalyticsConfigurationToken" Value="VideoAnalyticsToken"/><tt:SimpleItem Name="Rule" Value="MyTamperDetectorRule"/></tt:Source><tt:Data><tt:SimpleItem Name="IsTamper" Value="false"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage><wsnt:NotificationMessage><wsnt:Topic Dialect="http://www.onvif.org/ver10/tev/topicExpression/ConcreteSet">tns1:Monitoring/ProcessorUsage</wsnt:Topic><wsnt:Message><tt:Message UtcTime="2026-12-06T09:58:31Z" PropertyOperation="Changed"><tt:Source/><tt:Data><tt:SimpleItem Name="Value" Value="0.4"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage></tev:PullMessagesResponse>"#;

const PROBE_MATCH: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope" xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:dn="http://www.onvif.org/ver10/network/wsdl" xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><SOAP-ENV:Header><wsa:MessageID>uuid:2419d68a-2dd2-21b2-a205-ec44f2c0e3b1</wsa:MessageID><wsa:RelatesTo>uuid:0f0a8bd2-7c9e-4d6a-9a3c-4b6e9e0f1a2b</wsa:RelatesTo><wsa:To SOAP-ENV:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</wsa:To><wsa:Action SOAP-ENV:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2005/04/discovery/ProbeMatches</wsa:Action><d:AppSequence SOAP-ENV:mustUnderstand="true" MessageNumber="68" InstanceId="1601033578"/></SOAP-ENV:Header><SOAP-ENV:Body><d:ProbeMatches><d:ProbeMatch><wsa:EndpointReference><wsa:Address>urn:uuid:2419d68a-2dd2-21b2-a205-ec44f2c0e3b1</wsa:Address></wsa:EndpointReference><d:Types>dn:NetworkVideoTransmitter tds:Device</d:Types><d:Scopes>onvif://www.onvif.org/type/video_encoder onvif://www.onvif.org/Profile/Streaming onvif://www.onvif.org/Profile/G onvif://www.onvif.org/location/city/hangzhou onvif://www.onvif.org/hardware/DS-2CD2143G2-I onvif://www.onvif.org/name/Front%20Door%20Cam</d:Scopes><d:XAddrs>http://[fe80::2a57:beff:fe12:3456]/onvif/device_service http://192.168.1.64/onvif/device_service</d:XAddrs><d:MetadataVersion>10</d:MetadataVersion></d:ProbeMatch></d:ProbeMatches></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;

const HELLO: &str = r#"<?xml version="1.0" encoding="UTF-8"?><s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:dn="http://www.onvif.org/ver10/network/wsdl"><s:Header><a:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Hello</a:Action><a:MessageID>urn:uuid:5a3c0b40-1dd2-11b2-8d4b-9c8ecd123456</a:MessageID><a:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</a:To></s:Header><s:Body><d:Hello><a:EndpointReference><a:Address>urn:uuid:5a3c0b40-1dd2-11b2-8d4b-9c8ecd123456</a:Address></a:EndpointReference><d:Types>dn:NetworkVideoTransmitter</d:Types><d:Scopes>onvif://www.onvif.org/name/Dahua onvif://www.onvif.org/hardware/IPC-HDW2431T-AS-S2 onvif://www.onvif.org/Profile/Streaming</d:Scopes><d:XAddrs>http://192.168.1.108:8080/onvif/device_service</d:XAddrs><d:MetadataVersion>1</d:MetadataVersion></d:Hello></s:Body></s:Envelope>"#;

fn body(xml_text: &str) -> xml::Element {
    body_child(xml::parse(xml_text).unwrap()).unwrap()
}

// ---------------- XML ----------------

#[test]
fn xml_parser_edge_cases() {
    let doc = xml::parse(
        "\u{feff}<?xml version=\"1.0\"?>\n<!DOCTYPE x [ <!ENTITY e \"boom\"> ]>\n<!-- c -->\n<a:root xmlns:a=\"urn:a\" b:k='v&amp;w' plain=\"&#65;&#x42;\"><a:x>1 &lt; 2 &gt; 0 &quot;q&quot; &apos;s&apos; &unknown; &e;</a:x><![CDATA[<raw & stuff>]]><y/><a:x>second</a:x><z><x>deep</x></z></a:root><!-- trailing -->",
    )
    .unwrap();
    assert_eq!(doc.name, "root");
    assert_eq!(doc.prefix.as_deref(), Some("a"));
    assert_eq!(doc.attr("k"), Some("v&w"));
    assert_eq!(doc.attr("plain"), Some("AB"));
    assert!(doc.attrs.iter().all(|(k, _)| k != "xmlns" && k != "a"));
    assert_eq!(doc.child("x").unwrap().text(), "1 < 2 > 0 \"q\" 's' &unknown; &e;");
    assert_eq!(doc.text, "<raw & stuff>");
    assert_eq!(doc.find_all("x").len(), 3);
    assert_eq!(doc.children_named("x").count(), 2);
    assert_eq!(doc.path(&["z", "x"]).unwrap().text(), "deep");
    assert!(doc.child("y").unwrap().children.is_empty());
    assert_eq!(doc.find_text("y"), None);
    // Errors, not panics.
    for bad in ["", "<a>", "<a></b>", "<a b=\"x></a>", "text", "<a><!-- x</a>", "<>", "<a>&#xFFFFFFFF;</a"] {
        assert!(xml::parse(bad).is_err(), "{bad:?}");
    }
    // Lenient about unclosed children when the parent closes; multibyte text.
    let d = xml::parse("<r><p>é ü 日本 &amp;</r>").unwrap();
    assert_eq!(d.child("p").unwrap().text(), "é ü 日本 &");
    assert_eq!(xml::unescape("a&b;c&#9731;&amp"), "a&b;c\u{2603}&amp");
    assert_eq!(xml::escape("<a href=\"x\">&'"), "&lt;a href=&quot;x&quot;&gt;&amp;&apos;");
    // Deep nesting is refused.
    let deep = "<a>".repeat(500) + &"</a>".repeat(500);
    assert!(xml::parse(&deep).is_err());
}

// ---------------- SOAP / security ----------------

#[test]
fn username_token_digest_known_answer() {
    // python3: base64(sha1(bytes(range(16)) + b"2026-12-06T10:00:00Z" + b"s3cr3t!"))
    let nonce: Vec<u8> = (0u8..16).collect();
    assert_eq!(password_digest(&nonce, "2026-12-06T10:00:00Z", "s3cr3t!"), "s48RFsifD+WiIfaO3VnLyrIptR0=");
    let h = security_header("ad<min", "s3cr3t!", &nonce, "2026-12-06T10:00:00Z");
    assert!(h.contains("<wsse:Username>ad&lt;min</wsse:Username>"));
    assert!(h.contains(">AAECAwQFBgcICQoLDA0ODw==</wsse:Nonce>"));
    assert!(h.contains(">s48RFsifD+WiIfaO3VnLyrIptR0=</wsse:Password>"));
    assert!(!h.contains("s3cr3t!"));
    let doc = xml::parse(&envelope(&h, "<tds:GetDeviceInformation/>")).unwrap();
    assert_eq!(doc.find_text("Created").as_deref(), Some("2026-12-06T10:00:00Z"));
    assert_eq!(body_child(doc).unwrap().name, "GetDeviceInformation");
}

#[test]
fn sha1_vectors() {
    // RFC 3174 test vectors via the digest used for PasswordDigest.
    use sha1::{Digest, Sha1};
    assert_eq!(hex::encode(Sha1::digest(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(hex::encode(Sha1::digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
}

#[test]
fn soap_fault() {
    let doc = xml::parse(&env(FAULT)).unwrap();
    let f = parse_fault(&doc).unwrap();
    assert_eq!(f.code, "Sender");
    assert_eq!(f.subcode.as_deref(), Some("NotAuthorized"));
    assert_eq!(f.reason, "Sender not Authorized");
    assert!(f.not_authorized());
    assert_eq!(f.to_string(), "SOAP fault NotAuthorized: Sender not Authorized");
    let e: anyhow::Error = f.into();
    assert!(is_auth_error(&e));
    // SOAP 1.1 style (some Dahua firmwares).
    let f11 = parse_fault(
        &xml::parse(r#"<s:Envelope xmlns:s="x"><s:Body><s:Fault><faultcode>s:Client</faultcode><faultstring>Action not supported</faultstring></s:Fault></s:Body></s:Envelope>"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!((f11.code.as_str(), f11.reason.as_str()), ("Client", "Action not supported"));
    assert!(!f11.not_authorized());
    assert!(parse_fault(&xml::parse(&env(DEVICE_INFO)).unwrap()).is_none());
}

// ---------------- operations ----------------

#[test]
fn parses_device_responses() {
    let t = parse_system_time(&body(&env(SYSTEM_TIME))).unwrap();
    assert_eq!(t.to_rfc3339(), "2026-12-06T09:58:30+00:00");

    let i = parse_device_info(&body(&env(DEVICE_INFO)));
    assert_eq!(i.manufacturer, "HIKVISION");
    assert_eq!(i.model, "DS-2DE2A404IW-DE3");
    assert_eq!(i.firmware, "V5.6.15 build 200925");
    assert_eq!(i.serial, "DS-2DE2A404IW-DE320201021CCWRF12345678");
    assert_eq!(i.hardware_id, "88");

    let s = parse_capabilities(&body(&env(&capabilities("http://192.168.1.64"))));
    assert_eq!(s.media.as_deref(), Some("http://192.168.1.64/onvif/Media"));
    assert_eq!(s.ptz.as_deref(), Some("http://192.168.1.64/onvif/PTZ"));
    assert_eq!(s.events.as_deref(), Some("http://192.168.1.64/onvif/Events"));
    assert_eq!(s.imaging.as_deref(), Some("http://192.168.1.64/onvif/Imaging"));
    assert_eq!(s.media2, None);

    let svcs = parse_services(&body(&env(
        r#"<tds:GetServicesResponse><tds:Service><tds:Namespace>http://www.onvif.org/ver10/device/wsdl</tds:Namespace><tds:XAddr>http://10.0.0.2/onvif/device_service</tds:XAddr></tds:Service><tds:Service><tds:Namespace>http://www.onvif.org/ver20/media/wsdl</tds:Namespace><tds:XAddr>http://10.0.0.2/onvif/media2</tds:XAddr></tds:Service><tds:Service><tds:Namespace>http://www.onvif.org/ver10/media/wsdl</tds:Namespace><tds:XAddr>http://10.0.0.2/onvif/media</tds:XAddr></tds:Service><tds:Service><tds:Namespace>http://www.onvif.org/ver10/events/wsdl</tds:Namespace><tds:XAddr>http://10.0.0.2/onvif/event</tds:XAddr></tds:Service></tds:GetServicesResponse>"#,
    )));
    assert_eq!(svcs.media2.as_deref(), Some("http://10.0.0.2/onvif/media2"));
    assert_eq!(svcs.media.as_deref(), Some("http://10.0.0.2/onvif/media"));
    assert_eq!(svcs.events.as_deref(), Some("http://10.0.0.2/onvif/event"));
    assert_eq!(svcs.ptz, None);

    let p = parse_profiles(&body(&env(PROFILES)));
    assert_eq!(p.len(), 2);
    assert_eq!((p[0].token.as_str(), p[0].name.as_str(), p[0].ptz), ("Profile_1", "mainStream", true));
    assert_eq!(p[0].video, Some(VideoEncoder { encoding: "H264".into(), width: 2560, height: 1440, fps: Some(25.0) }));
    assert_eq!((p[1].token.as_str(), p[1].ptz), ("Profile_2", false));
    assert_eq!(p[1].video.as_ref().unwrap().width, 640);

    assert_eq!(parse_media_uri(&body(&env(STREAM_URI))).as_deref(), Some("rtsp://127.0.0.1:554/Streaming/Channels/101?transportmode=unicast&profile=Profile_1"));
    assert_eq!(parse_media_uri(&body(&env(&snapshot_uri("http://192.168.1.64")))).as_deref(), Some("http://192.168.1.64/onvif-http/snapshot?Profile_1"));

    let pr = parse_presets(&body(&env(PRESETS)));
    assert_eq!(pr, vec![Preset { token: "1".into(), name: "Gate".into() }, Preset { token: "2".into(), name: "Drive & Door".into() }]);

    let mac = parse_mac(&body(&env(
        r#"<tds:GetNetworkInterfacesResponse><tds:NetworkInterfaces token="eth0"><tt:Enabled>true</tt:Enabled><tt:Info><tt:Name>eth0</tt:Name><tt:HwAddress>EC:71:DB:12:34:56</tt:HwAddress><tt:MTU>1500</tt:MTU></tt:Info></tds:NetworkInterfaces></tds:GetNetworkInterfacesResponse>"#,
    )));
    assert_eq!(mac.as_deref(), Some("ec:71:db:12:34:56"));
}

#[test]
fn profile_selection_xaddr_rewrite_and_vectors() {
    let mk = |token: &str, name: &str, enc: Option<&str>| Profile {
        token: token.into(),
        name: name.into(),
        video: enc.map(|e| VideoEncoder { encoding: e.into(), ..Default::default() }),
        ptz: false,
    };
    let ps = vec![mk("audio", "audio", None), mk("p1", "main", Some("H265")), mk("p2", "sub", Some("H264")), mk("p3", "third", Some("JPEG"))];
    assert_eq!(select_profiles(&ps, None, false).unwrap()[0].token, "p2");
    assert_eq!(select_profiles(&ps, None, true).unwrap().len(), 3);
    assert_eq!(select_profiles(&ps, Some("MAIN"), false).unwrap()[0].token, "p1");
    assert_eq!(select_profiles(&ps, Some("p3"), false).unwrap()[0].token, "p3");
    assert!(select_profiles(&ps, Some("nope"), false).is_err());
    assert_eq!(select_profiles(&ps[1..2], None, false).unwrap()[0].token, "p1");
    assert!(select_profiles(&ps[..1], None, false).is_err());

    let base = base_url("cam.lan", 8000).unwrap();
    assert_eq!(base.as_str(), "http://cam.lan:8000/");
    assert_eq!(rewrite_xaddr("http://192.168.0.64/onvif/Media", &base), "http://cam.lan:8000/onvif/Media");
    assert_eq!(rewrite_xaddr("http://cam.lan:8899/onvif/Events", &base), "http://cam.lan:8899/onvif/Events");
    assert_eq!(base_url("fe80::1", 80).unwrap().host_str(), Some("[fe80::1]"));
    assert!(base_url("http://u:p@cam", 80).is_err());
    assert!(base_url("file:///etc", 80).is_err());

    let v = PtzVector { pan: Some(-0.1), tilt: None, zoom: Some(0.5) };
    assert_eq!(v.xml(), r#"<tt:PanTilt x="-0.1" y="0"/><tt:Zoom x="0.5"/>"#);
    assert_eq!(PtzVector { pan: Some(2.0), tilt: Some(-0.0), zoom: None }.xml(), r#"<tt:PanTilt x="1" y="0"/>"#);
    assert_eq!(PtzVector::default().xml(), "");
}

// ---------------- events ----------------

#[test]
fn parses_pull_messages_and_maps_topics() {
    let n = parse_notifications(&body(&env(PULL_EVENTS)));
    assert_eq!(n.len(), 3);
    assert_eq!(n[0].topic, "RuleEngine/CellMotionDetector/Motion");
    assert_eq!(n[0].operation.as_deref(), Some("Changed"));
    assert_eq!(n[0].data, vec![("IsMotion".to_owned(), "true".to_owned())]);
    assert_eq!(n[0].source.len(), 3);
    let m = map_event(&n[0]);
    assert_eq!(m.len(), 1);
    assert_eq!((m[0].name.as_str(), m[0].device_class, m[0].on), ("Cell Motion Detection", "motion", true));
    assert_eq!(m[0].key, "ruleengine_cellmotiondetector_motion_videosourcetoken_videoanalyticstoken_mymotiondetectorrule");
    let t = map_event(&n[1]);
    assert_eq!((t[0].name.as_str(), t[0].device_class, t[0].on), ("Tamper Detection", "tamper", false));
    assert!(map_event(&n[2]).is_empty());

    let ev = |topic: &str, item: &str, v: &str| Notification { topic: topic.into(), data: vec![(item.into(), v.into())], ..Default::default() };
    let g = map_event(&ev("VideoSource/GlobalSceneChange/ImagingService", "State", "true"));
    assert_eq!((g[0].device_class, g[0].on), ("tamper", true));
    let p = map_event(&ev("RuleEngine/MyRuleDetector/PeopleDetect", "State", "1"));
    assert_eq!((p[0].name.as_str(), p[0].device_class, p[0].on), ("Person Detection", "occupancy", true));
    assert_eq!(map_event(&ev("RuleEngine/MyRuleDetector/VehicleDetect", "State", "false"))[0].name, "Vehicle Detection");
    assert_eq!(map_event(&ev("VideoSource/MotionAlarm", "State", "true"))[0].device_class, "motion");
    assert_eq!(map_event(&ev("RuleEngine/MotionRegionDetector/Motion", "State", "true"))[0].name, "Motion Region Detection");
    // Vendor topic with a well-known data item (TP-Link smart events).
    let tp = map_event(&ev("RuleEngine/TPSmartEventDetector/TPSmartEvent", "IsVehicle", "true"));
    assert_eq!((tp[0].name.as_str(), tp[0].on), ("Vehicle Detection", true));
    // Wrong data item on a known topic is not misread.
    assert!(map_event(&ev("VideoSource/MotionAlarm", "Other", "true")).is_empty());
    assert!(map_event(&ev("VideoSource/GlobalSceneChange", "State", "true")).is_empty());

    let sub = body(&env(&subscription("http://10.0.0.2")));
    assert_eq!(parse_subscription_address(&sub).as_deref(), Some("http://10.0.0.2/onvif/Events/PullSubManager_20261206T095830Z_0"));
}

// ---------------- discovery ----------------

#[test]
fn parses_ws_discovery() {
    let d = parse_probe_matches(PROBE_MATCH);
    assert_eq!(d.len(), 1);
    let d = &d[0];
    assert_eq!(d.endpoint, "urn:uuid:2419d68a-2dd2-21b2-a205-ec44f2c0e3b1");
    assert_eq!(d.name.as_deref(), Some("Front Door Cam"));
    assert_eq!(d.hardware.as_deref(), Some("DS-2CD2143G2-I"));
    assert_eq!((d.host.as_str(), d.port), ("192.168.1.64", 80));
    assert_eq!(d.xaddrs.len(), 2);
    assert_eq!(d.scopes.len(), 6);
    assert_eq!(relates_to(PROBE_MATCH).as_deref(), Some("uuid:0f0a8bd2-7c9e-4d6a-9a3c-4b6e9e0f1a2b"));

    let h = parse_hello(HELLO).unwrap();
    assert_eq!((h.host.as_str(), h.port), ("192.168.1.108", 8080));
    assert_eq!(h.name.as_deref(), Some("Dahua"));
    assert_eq!(h.hardware.as_deref(), Some("IPC-HDW2431T-AS-S2"));
    assert!(parse_hello(PROBE_MATCH).is_none());
    // A printer's Hello is not an ONVIF device.
    let printer = HELLO.replace("dn:NetworkVideoTransmitter", "wsdp:Device").replace("onvif://www.onvif.org/", "http://printer/");
    assert!(parse_hello(&printer).is_none());
    let bye = r#"<s:Envelope xmlns:s="x" xmlns:a="y" xmlns:d="z"><s:Body><d:Bye><a:EndpointReference><a:Address>urn:uuid:5a3c0b40-1dd2-11b2-8d4b-9c8ecd123456</a:Address></a:EndpointReference></d:Bye></s:Body></s:Envelope>"#;
    assert_eq!(parse_bye(bye).as_deref(), Some("urn:uuid:5a3c0b40-1dd2-11b2-8d4b-9c8ecd123456"));
    assert!(parse_probe_matches("garbage").is_empty());

    // Hello bookkeeping (no sockets involved).
    handle_announcement(HELLO);
    handle_announcement(HELLO);
    assert_eq!(seen().iter().filter(|d| d.endpoint == h.endpoint).count(), 1);
    handle_announcement(bye);
    assert!(seen().iter().all(|d| d.endpoint != h.endpoint));

    let p = probe_message("uuid:abc");
    let doc = xml::parse(&p).unwrap();
    assert_eq!(doc.find_text("Types").as_deref(), Some("dn:NetworkVideoTransmitter"));
    assert_eq!(doc.find_text("MessageID").as_deref(), Some("uuid:abc"));
}

// ---------------- loopback mock device ----------------

#[derive(Default)]
struct MockState {
    calls: Vec<(String, String)>,
    pulls: usize,
}

struct Mock {
    port: u16,
    state: Arc<Mutex<MockState>>,
}

impl Mock {
    fn actions(&self) -> Vec<String> {
        self.state.lock().calls.iter().map(|(a, _)| a.clone()).collect()
    }
    fn bodies(&self, action: &str) -> Vec<String> {
        self.state.lock().calls.iter().filter(|(a, _)| a == action).map(|(_, b)| b.clone()).collect()
    }
}

const PASSWORD: &str = "pa ss<word>";
const DIGEST_HDR: &str = r#"Digest realm="IP Camera(12345)", qop="auth", nonce="4e7a4d304e5455794e44633a3e5c2f8a", stale="FALSE""#;

fn http_response(status: &str, extra: &str, ctype: &str, body: &[u8]) -> Vec<u8> {
    let mut r = format!("HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n", body.len()).into_bytes();
    r.extend_from_slice(body);
    r
}

/// Verify the WS-Security token like a device would.
fn token_ok(body: &str) -> bool {
    let Ok(doc) = xml::parse(body) else {
        return false;
    };
    let (Some(user), Some(pw), Some(nonce), Some(created)) = (doc.find_text("Username"), doc.find_text("Password"), doc.find_text("Nonce"), doc.find_text("Created")) else {
        return false;
    };
    use base64::Engine;
    let Ok(n) = base64::engine::general_purpose::STANDARD.decode(nonce) else {
        return false;
    };
    user == "admin" && password_digest(&n, &created, PASSWORD) == pw && created.ends_with('Z')
}

fn digest_ok(authz: &str, path: &str) -> bool {
    let Some(rest) = authz.strip_prefix("Digest ") else {
        return false;
    };
    let p = parse_params(rest);
    let get = |k: &str| p.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone()).unwrap_or_default();
    let ch = DigestChallenge::parse(DIGEST_HDR).unwrap();
    let expect = ch.respond("POST", path, "admin", PASSWORD, 1, &get("cnonce"));
    expect.contains(&format!("response=\"{}\"", get("response"))) && get("uri") == path
}

async fn serve_one(mut sock: tokio::net::TcpStream, base: String, state: Arc<Mutex<MockState>>, require_digest: bool) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let header_end = loop {
        let Ok(n) = sock.read(&mut tmp).await else {
            return;
        };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let header = |name: &str| head.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_owned()));
    let len: usize = header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    while buf.len() < header_end + len {
        let Ok(n) = sock.read(&mut tmp).await else {
            return;
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..]).to_string();
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let out = if head.starts_with("GET ") {
        if path.starts_with("/onvif-http/snapshot") {
            http_response("200 OK", "", "image/jpeg", b"\xff\xd8\xff\xe0fakejpeg")
        } else {
            http_response("404 Not Found", "", "text/plain", b"")
        }
    } else {
        let ct = header("content-type").unwrap_or_default();
        let action = ct.split("action=\"").nth(1).and_then(|a| a.split('"').next()).unwrap_or("").rsplit('/').next().unwrap_or("").to_owned();
        state.lock().calls.push((action.clone(), body.clone()));
        let anonymous = action == "GetSystemDateAndTime";
        if require_digest && !anonymous && !header("authorization").is_some_and(|a| digest_ok(&a, &path)) {
            http_response("401 Unauthorized", &format!("WWW-Authenticate: {DIGEST_HDR}\r\n"), "text/plain", b"")
        } else if !anonymous && !token_ok(&body) {
            http_response("400 Bad Request", "", "application/soap+xml", env(FAULT).as_bytes())
        } else {
            let resp = match action.as_str() {
                "GetSystemDateAndTime" => SYSTEM_TIME.to_owned(),
                "GetDeviceInformation" => DEVICE_INFO.to_owned(),
                "GetCapabilities" => capabilities(&base),
                "GetProfiles" => PROFILES.to_owned(),
                "GetStreamUri" => STREAM_URI.to_owned(),
                "GetSnapshotUri" => snapshot_uri(&base),
                "GetPresets" => PRESETS.to_owned(),
                "ContinuousMove" => "<tptz:ContinuousMoveResponse/>".to_owned(),
                "RelativeMove" => "<tptz:RelativeMoveResponse/>".to_owned(),
                "GotoPreset" => "<tptz:GotoPresetResponse/>".to_owned(),
                "Stop" => "<tptz:StopResponse/>".to_owned(),
                "CreatePullPointSubscriptionRequest" => subscription(&base),
                "PullMessagesRequest" => {
                    let first = {
                        let mut s = state.lock();
                        s.pulls += 1;
                        s.pulls == 1
                    };
                    if first {
                        PULL_EVENTS.to_owned()
                    } else {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        "<tev:PullMessagesResponse><tev:CurrentTime>2026-12-06T09:58:32Z</tev:CurrentTime><tev:TerminationTime>2026-12-06T09:59:32Z</tev:TerminationTime></tev:PullMessagesResponse>".to_owned()
                    }
                }
                "RenewRequest" => "<wsnt:RenewResponse><wsnt:TerminationTime>2026-12-06T10:00:30Z</wsnt:TerminationTime></wsnt:RenewResponse>".to_owned(),
                "UnsubscribeRequest" => "<wsnt:UnsubscribeResponse/>".to_owned(),
                _ => FAULT.replace("ter:NotAuthorized", "ter:ActionNotSupported").replace("Sender not Authorized", "Optional Action Not Implemented"),
            };
            let status = if resp.contains("Fault>") { "500 Internal Server Error" } else { "200 OK" };
            http_response(status, "", "application/soap+xml; charset=utf-8", env(&resp).as_bytes())
        }
    };
    let _ = sock.write_all(&out).await;
    let _ = sock.shutdown().await;
}

async fn mock(require_digest: bool) -> Mock {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(MockState::default()));
    let st = state.clone();
    let base = format!("http://127.0.0.1:{port}");
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            tokio::spawn(serve_one(s, base.clone(), st.clone(), require_digest));
        }
    });
    Mock { port, state }
}

fn new_hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (storage, dir) = Storage::temp();
    (Hub::new(storage, dir.path().to_owned()).unwrap(), dir)
}

fn entry(port: u16, password: &str) -> ConfigEntry {
    let options = json!({"host": "127.0.0.1", "port": port, "username": "admin", "password": password}).as_object().cloned().unwrap();
    ConfigEntry { entry_id: "onv1".into(), domain: "onvif".into(), title: "Driveway".into(), options, enabled: true }
}

async fn wait_for(mut f: impl FnMut() -> bool) -> bool {
    for _ in 0..100 {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn loopback_setup_camera_ptz_and_events() {
    let m = mock(false).await;
    let (hub, _d) = new_hub();
    // Through the entry manager (SetupCtx inside) so unloading can be checked.
    let mgr = crate::integrations::IntegrationManager::new(hub.clone());
    let e = entry(m.port, PASSWORD);
    let e = mgr.create_entry("onvif", &e.title, e.options).await.unwrap();

    // Camera entity + attributes.
    let st = hub.states.get("camera.driveway").expect("camera entity");
    let a = &st.attributes;
    assert_eq!(a["brand"], json!("HIKVISION"));
    assert_eq!(a["model_name"], json!("DS-2DE2A404IW-DE3"));
    assert_eq!(a["onvif_profile"], json!("Profile_1"));
    assert_eq!(a["ptz"], json!(true));
    assert_eq!(a["ptz_presets"], json!([{"token": "1", "name": "Gate"}, {"token": "2", "name": "Drive & Door"}]));
    assert!(hub.states.get("camera.driveway_substream").is_none(), "only the main profile by default");
    let dev = hub.registry.devices().into_iter().find(|d| d.identifiers.contains(&"onvif:DS-2DE2A404IW-DE320201021CCWRF12345678".to_owned())).expect("device");
    assert_eq!(dev.manufacturer.as_deref(), Some("HIKVISION"));
    assert_eq!(dev.sw_version.as_deref(), Some("V5.6.15 build 200925"));

    let cam = camera::get(&hub, "camera.driveway").unwrap();
    assert_eq!(cam.source.stream_source().as_deref(), Some("rtsp://admin:pa%20ss%3Cword%3E@127.0.0.1:554/Streaming/Channels/101?transportmode=unicast&profile=Profile_1"));
    let img = cam.image().await.unwrap();
    assert_eq!(img.content_type, "image/jpeg");
    assert!(img.bytes.starts_with(b"\xff\xd8"));

    // PTZ: ContinuousMove (held: no auto stop) then Stop.
    let call = |data: Value| {
        let hub = hub.clone();
        async move { hub.call_service("onvif", "ptz", Target::entities(["camera.driveway"]), data.as_object().cloned().unwrap(), Context::new()).await }
    };
    call(json!({"move_mode": "ContinuousMove", "pan": "LEFT", "tilt": "UP", "distance": 0.6, "continuous_duration": 0})).await.unwrap();
    call(json!({"move_mode": "Stop"})).await.unwrap();
    let mv = m.bodies("ContinuousMove");
    assert_eq!(mv.len(), 1);
    assert!(mv[0].contains(r#"<tt:PanTilt x="-0.6" y="0.6"/>"#) && mv[0].contains("<tptz:ProfileToken>Profile_1</tptz:ProfileToken>"), "{}", mv[0]);
    assert!(!mv[0].contains("tt:Zoom"));
    let stops = m.bodies("Stop");
    assert_eq!(stops.len(), 1);
    assert!(stops[0].contains("<tptz:PanTilt>true</tptz:PanTilt><tptz:Zoom>true</tptz:Zoom>"));
    // ContinuousMove with a duration stops on its own.
    call(json!({"move_mode": "ContinuousMove", "zoom": "ZOOM_IN", "continuous_duration": 0.05})).await.unwrap();
    assert!(wait_for(|| m.bodies("Stop").len() == 2).await, "auto stop");
    // Default RelativeMove, GotoPreset, bad input.
    call(json!({"tilt": "down"})).await.unwrap();
    assert!(m.bodies("RelativeMove")[0].contains(r#"<tptz:Translation><tt:PanTilt x="0" y="-0.1"/></tptz:Translation><tptz:Speed><tt:PanTilt x="0.5" y="0.5"/></tptz:Speed>"#));
    call(json!({"move_mode": "GotoPreset", "preset": "2"})).await.unwrap();
    assert!(m.bodies("GotoPreset")[0].contains("<tptz:PresetToken>2</tptz:PresetToken>"));
    assert!(call(json!({"move_mode": "GotoPreset"})).await.is_err());
    assert!(call(json!({"pan": "UP"})).await.is_err());
    assert!(call(json!({"move_mode": "Spin"})).await.is_err());
    assert!(hub.call_service("onvif", "ptz", Target::entities(["camera.other"]), Default::default(), Context::new()).await.is_err());

    // Events: binary sensors appear once reported.
    assert!(wait_for(|| hub.states.get("binary_sensor.driveway_cell_motion_detection").is_some()).await, "motion sensor; calls: {:?}", m.actions());
    let ms = hub.states.get("binary_sensor.driveway_cell_motion_detection").unwrap();
    assert_eq!(ms.state, "on");
    assert_eq!(ms.attributes["device_class"], json!("motion"));
    let ts = hub.states.get("binary_sensor.driveway_tamper_detection").unwrap();
    assert_eq!((ts.state.as_str(), &ts.attributes["device_class"]), ("off", &json!("tamper")));
    let ents = hub.registry.entities();
    let motion_entry = ents.iter().find(|e| e.entity_id == "binary_sensor.driveway_cell_motion_detection").unwrap();
    assert_eq!(motion_entry.device_id.as_deref(), Some(dev.id.as_str()));
    let created = m.bodies("CreatePullPointSubscriptionRequest");
    assert!(created[0].contains("<tev:InitialTerminationTime>PT60S</tev:InitialTerminationTime>") && created[0].contains("<wsa:Action>"));
    assert!(m.bodies("PullMessagesRequest")[0].contains("<tev:Timeout>PT5S</tev:Timeout>"));
    // Secrets never go over the wire in clear inside SOAP.
    assert!(m.state.lock().calls.iter().all(|(_, b)| !b.contains(PASSWORD) && !b.contains("pa ss")));

    // Unload (disable): tasks aborted → registration + sink dropped.
    mgr.update_entry(&e.entry_id, None, None, Some(false)).await.unwrap();
    assert!(wait_for(|| TARGETS.lock().keys().all(|(k, _)| *k != hub_key(&hub))).await);
    assert!(wait_for(|| !hub.services.has("onvif", "ptz")).await);
    assert!(wait_for(|| hub.states.get("binary_sensor.driveway_cell_motion_detection").unwrap().state == "unavailable").await);
    assert_eq!(hub.states.get("camera.driveway").unwrap().state, "unavailable");
    assert!(wait_for(|| m.actions().iter().any(|a| a == "UnsubscribeRequest")).await, "unsubscribe on drop");
}

#[tokio::test]
async fn loopback_digest_auth_all_profiles_and_bad_password() {
    let m = mock(true).await;
    let (hub, _d) = new_hub();
    let mut e = entry(m.port, PASSWORD);
    e.options.insert("all_profiles".into(), json!(true));
    let mut ctx = SetupCtx::new(hub.clone(), e);
    Onvif.setup(&mut ctx).await.unwrap();
    assert!(hub.states.get("camera.driveway").is_some());
    let sub = hub.states.get("camera.driveway_substream").expect("second profile camera");
    assert_eq!(sub.attributes["onvif_profile"], json!("Profile_2"));
    assert!(sub.attributes.get("ptz").is_none());
    assert!(hub.call_service("onvif", "ptz", Target::entities(["camera.driveway_substream"]), Default::default(), Context::new()).await.unwrap_err().to_string().contains("PTZ"));
    drop(ctx);

    let m2 = mock(false).await;
    let (hub2, _d2) = new_hub();
    let mut ctx2 = SetupCtx::new(hub2.clone(), entry(m2.port, "wrong"));
    let err = Onvif.setup(&mut ctx2).await.unwrap_err().to_string();
    assert!(err.contains("authentication failed"), "{err}");
    assert!(!err.contains("wrong"));
}

#[tokio::test]
async fn soap_client_applies_device_clock_offset() {
    let m = mock(false).await;
    let s = Soap::new("admin", PASSWORD);
    let url = format!("http://127.0.0.1:{}/onvif/device_service", m.port);
    let t = get_system_time(&s, &url).await.unwrap();
    s.set_time_offset(t - chrono::Utc::now());
    s.call(&url, &format!("{NS_DEVICE}/GetDeviceInformation"), "<tds:GetDeviceInformation/>").await.unwrap();
    let b = m.bodies("GetDeviceInformation");
    let created = xml::parse(&b[0]).unwrap().find_text("Created").unwrap();
    assert!(created.starts_with("2026-12-06T09:58:"), "{created}");
    assert!(!m.bodies("GetSystemDateAndTime")[0].contains("UsernameToken"));
    // Faults become typed errors.
    let bad = Soap::new("admin", "nope");
    let e = bad.call(&url, &format!("{NS_DEVICE}/GetDeviceInformation"), "<tds:GetDeviceInformation/>").await.unwrap_err();
    assert!(is_auth_error(&e), "{e}");
    let e = s.call(&url, &format!("{NS_DEVICE}/GetZeroConfiguration"), "<tds:GetZeroConfiguration/>").await.unwrap_err();
    assert!(e.to_string().contains("ActionNotSupported") && !is_auth_error(&e));
}
