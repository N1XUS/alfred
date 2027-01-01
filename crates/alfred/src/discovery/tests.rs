use super::matchers::{match_mdns, match_ssdp, norm_type, render, MdnsRecord, Owner, SsdpRecord};
use super::ssdp::{msearch, parse, parse_description, Kind};
use super::*;
use crate::core::storage::Storage;
use serde_json::json;
use std::collections::BTreeMap;

fn owners() -> Vec<(Owner, Matchers)> {
    let (storage, dir) = Storage::temp();
    let i = IntegrationManager::new(Hub::new(storage, dir.path().to_owned()).unwrap());
    i.list()
        .iter()
        .map(|i| (Owner { domain: i.domain().into(), name: i.name().into(), kind: "builtin" }, i.discovery()))
        .filter(|(_, m)| !m.is_empty())
        .collect()
}

fn txt(kv: &[(&str, &str)]) -> BTreeMap<String, String> {
    kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn found(domain: &str, uid: &str, host: &str, src: Source, ttl: Option<Duration>) -> Found {
    Found {
        domain: domain.into(),
        unique_id: uid.into(),
        name: uid.into(),
        host: host.into(),
        port: None,
        source: src,
        properties: BTreeMap::new(),
        options: Map::new(),
        aliases: vec![],
        ttl,
    }
}

// ------------------------------------------------------------------ SSDP

const HUE_NOTIFY: &str = "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nCACHE-CONTROL: max-age=100\r\nLOCATION: http://192.168.1.30:80/description.xml\r\nSERVER: Hue/1.0 UPnP/1.0 IpBridge/1.65.0\r\nNTS: ssdp:alive\r\nhue-bridgeid: 001788FFFE2A3B4C\r\nNT: upnp:rootdevice\r\nUSN: uuid:2f402f80-da50-11e1-9b23-001788255acc::upnp:rootdevice\r\n\r\n";

#[test]
fn parses_ssdp_messages() {
    let (k, h) = parse(HUE_NOTIFY.as_bytes()).unwrap();
    assert_eq!(k, Kind::Alive);
    assert_eq!(h["hue-bridgeid"], "001788FFFE2A3B4C");
    assert_eq!(h["location"], "http://192.168.1.30:80/description.xml");
    let rec = SsdpRecord { host: "192.168.1.30".into(), headers: h, description: BTreeMap::new() };
    assert_eq!(rec.uuid(), "2f402f80-da50-11e1-9b23-001788255acc");
    assert_eq!(rec.max_age(), Some(100));
    assert_eq!(rec.port(), Some(80));

    let bye = HUE_NOTIFY.replace("ssdp:alive", "ssdp:byebye");
    assert_eq!(parse(bye.as_bytes()).unwrap().0, Kind::ByeBye);
    let resp = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age = 1800\r\nST: urn:schemas-upnp-org:device:MediaRenderer:1\r\nUSN: uuid:abc::urn:schemas-upnp-org:device:MediaRenderer:1\r\nLocation: http://10.0.0.5:49152/desc.xml\r\n\r\n";
    let (k, h) = parse(resp.as_bytes()).unwrap();
    assert_eq!(k, Kind::Response);
    assert_eq!(h["st"], "urn:schemas-upnp-org:device:MediaRenderer:1");
    let rec = SsdpRecord { host: "10.0.0.5".into(), headers: h, description: BTreeMap::new() };
    assert_eq!(rec.max_age(), Some(1800));
    assert_eq!(rec.uuid(), "abc");
    // Our own (and others') M-SEARCH requests, junk and binary are ignored.
    assert!(parse(msearch("ssdp:all", 2).as_bytes()).is_none());
    assert!(parse(b"hello").is_none());
    assert!(parse(&[0xff, 0xfe, 0x00]).is_none());
    // LF-only line endings still parse.
    assert!(parse(b"NOTIFY * HTTP/1.1\nNTS: ssdp:alive\nNT: x\nUSN: uuid:1\n\n").is_some());
}

#[test]
fn parses_upnp_description() {
    let xml = r#"<?xml version="1.0"?><root><device><friendlyName>Living &amp; TV</friendlyName><manufacturer>Acme</manufacturer><modelName>Box 2</modelName><UDN>uuid:x</UDN></device></root>"#;
    let d = parse_description(xml);
    assert_eq!(d["friendlyname"], "Living & TV");
    assert_eq!(d["manufacturer"], "Acme");
    assert_eq!(d["model"], "Box 2");
    assert!(!d.contains_key("serial"));
}

#[test]
fn ssdp_matches_hue_and_plugin_manufacturer() {
    let (_, h) = parse(HUE_NOTIFY.as_bytes()).unwrap();
    let rec = SsdpRecord { host: "192.168.1.30".into(), headers: h, description: BTreeMap::new() };
    let f = match_ssdp(&owners(), &rec, Duration::from_secs(60));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].domain, "hue");
    assert_eq!(f[0].unique_id, "001788fffe2a3b4c");
    assert_eq!(f[0].options["host"], "192.168.1.30");
    assert_eq!(f[0].ttl, Some(Duration::from_secs(60)));

    // A plugin matcher needing the description only matches once it is fetched.
    let plugin = SsdpMatcher {
        st: Some("urn:schemas-upnp-org:device:MediaRenderer:1".into()),
        manufacturer: Some("acme".into()),
        prefill: [("url".to_owned(), "http://{host}:{port}/".to_owned())].into(),
        ..Default::default()
    };
    let owners = vec![(Owner { domain: "acme".into(), name: "Acme".into(), kind: "plugin" }, Matchers { ssdp: vec![plugin], ..Default::default() })];
    let resp = "HTTP/1.1 200 OK\r\nST: urn:schemas-upnp-org:device:MediaRenderer:1\r\nUSN: uuid:ABC-1::x\r\nLOCATION: http://10.0.0.5:49152/d.xml\r\n\r\n";
    let (_, h) = parse(resp.as_bytes()).unwrap();
    let mut rec = SsdpRecord { host: "10.0.0.5".into(), headers: h, description: BTreeMap::new() };
    assert!(match_ssdp(&owners, &rec, Duration::from_secs(1)).is_empty());
    rec.description = txt(&[("manufacturer", "ACME Corp"), ("friendlyname", "Den speaker")]);
    let f = match_ssdp(&owners, &rec, Duration::from_secs(1));
    assert_eq!(f.len(), 1);
    assert_eq!((f[0].unique_id.as_str(), f[0].name.as_str()), ("abc-1", "Den speaker"));
    assert_eq!(f[0].options["url"], "http://10.0.0.5:49152/");
    rec.description = txt(&[("manufacturer", "Other")]);
    assert!(match_ssdp(&owners, &rec, Duration::from_secs(1)).is_empty());
    // An empty matcher never matches everything.
    let owners = vec![(Owner { domain: "x".into(), name: "X".into(), kind: "plugin" }, Matchers { ssdp: vec![SsdpMatcher::default()], ..Default::default() })];
    assert!(match_ssdp(&owners, &rec, Duration::from_secs(1)).is_empty());
}

// ------------------------------------------------------------------ mDNS matchers

#[test]
fn template_rendering() {
    let var = |k: &str| match k {
        "a" => Some("A".to_owned()),
        "empty" => Some(String::new()),
        _ => None,
    };
    assert_eq!(render("{missing|empty|a}-x", &var), "A-x");
    assert_eq!(render("lit {a} {none}", &var), "lit A ");
    assert_eq!(render("open {a", &var), "open {a");
    assert_eq!(norm_type("_Hue._tcp.local."), "_hue._tcp");
    assert_eq!(norm_type("_hue._tcp"), "_hue._tcp");
}

#[test]
fn mdns_matches_builtins() {
    let o = owners();
    let esp = MdnsRecord {
        service_type: "_esphomelib._tcp.local.".into(),
        instance: "kitchen-plug".into(),
        hostname: "kitchen-plug.local.".into(),
        host: "192.168.1.50".into(),
        port: 6053,
        txt: txt(&[("mac", "A1B2C3D4E5F6"), ("friendly_name", "Kitchen plug"), ("version", "2024.6.1")]),
    };
    let f = match_mdns(&o, &esp);
    assert_eq!(f.len(), 1);
    let f = &f[0];
    assert_eq!((f.domain.as_str(), f.unique_id.as_str(), f.name.as_str()), ("esphome", "a1b2c3d4e5f6", "Kitchen plug"));
    assert_eq!(f.options, json!({"host": "192.168.1.50", "port": 6053}).as_object().cloned().unwrap());
    assert!(f.aliases.contains(&"kitchen-plug.local".to_owned()));
    assert_eq!(f.properties["version"], "2024.6.1");

    // Shelly Gen1 via _http._tcp (name prefix), unrelated _http services ignored.
    let gen1 =
        MdnsRecord { service_type: "_http._tcp.local.".into(), instance: "shelly1-ABC123".into(), host: "192.168.1.41".into(), port: 80, ..Default::default() };
    let f = match_mdns(&o, &gen1);
    assert_eq!(f.len(), 1);
    assert_eq!((f[0].domain.as_str(), f[0].unique_id.as_str()), ("shelly", "shelly1-abc123"));
    let printer =
        MdnsRecord { service_type: "_http._tcp.local.".into(), instance: "Office printer".into(), host: "192.168.1.9".into(), port: 80, ..Default::default() };
    assert!(match_mdns(&o, &printer).is_empty());
    // Gen2 _shelly._tcp and its _http twin dedupe to the same key.
    let gen2 = MdnsRecord {
        service_type: "_shelly._tcp.local.".into(),
        instance: "ShellyPlus1-A8032AB1".into(),
        host: "192.168.1.42".into(),
        port: 80,
        ..Default::default()
    };
    let twin = MdnsRecord { service_type: "_http._tcp.local.".into(), ..gen2.clone() };
    assert_eq!(match_mdns(&o, &gen2)[0].key(), match_mdns(&o, &twin)[0].key());

    let hue = MdnsRecord {
        service_type: "_hue._tcp.local.".into(),
        instance: "Philips Hue - 2A3B4C".into(),
        host: "192.168.1.30".into(),
        port: 443,
        txt: txt(&[("bridgeid", "001788fffe2a3b4c"), ("modelid", "BSB002")]),
        ..Default::default()
    };
    let f = match_mdns(&o, &hue);
    assert_eq!(f[0].unique_id, "001788fffe2a3b4c");
    assert_eq!(f[0].name, "Philips Hue - 2A3B4C");
    // Same bridge via SSDP lands on the same key (dedupe across sources).
    let (_, h) = parse(HUE_NOTIFY.as_bytes()).unwrap();
    let s = match_ssdp(&o, &SsdpRecord { host: "192.168.1.30".into(), headers: h, description: BTreeMap::new() }, Duration::from_secs(1));
    assert_eq!(s[0].key(), f[0].key());
}

#[test]
fn mdns_txt_and_plugin_matchers() {
    let m = Matchers {
        mdns: vec![MdnsMatcher {
            service_type: "_acme._tcp".into(),
            txt: [("model".to_owned(), "x1".to_owned()), ("id".to_owned(), "*".to_owned())].into(),
            unique_id: Some("{txt:id}".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    let o = vec![(Owner { domain: "acme".into(), name: "Acme".into(), kind: "plugin" }, m)];
    let mut rec = MdnsRecord {
        service_type: "_acme._tcp.local.".into(),
        instance: "acme-1".into(),
        host: "10.0.0.7".into(),
        port: 1,
        txt: txt(&[("model", "X1"), ("id", "Dev/7")]),
        ..Default::default()
    };
    let f = match_mdns(&o, &rec);
    assert_eq!(f[0].unique_id, "dev_7");
    assert_eq!(f[0].options["host"], "10.0.0.7");
    rec.txt.remove("id");
    assert!(match_mdns(&o, &rec).is_empty());
    // Plugin manifests parse the same matchers from TOML.
    let toml = "id = \"acme\"\nname = \"Acme\"\ncommand = [\"x\"]\n[discovery]\nmdns = [{ type = \"_acme._tcp\", name_prefix = \"acme\" }]\nssdp = [{ st = \"urn:acme\", manufacturer = \"Acme\" }]\n";
    let man: crate::plugins::Manifest = toml::from_str(toml).unwrap();
    assert_eq!(man.discovery.mdns[0].name_prefix.as_deref(), Some("acme"));
    assert!(man.discovery.ssdp[0].needs_description());
    // Plugins cannot switch on the built-in Tuya listener.
    let man: crate::plugins::Manifest = toml::from_str("id = \"t\"\nname = \"T\"\ncommand = [\"x\"]\n[discovery]\ntuya = true\n")
        .unwrap_or_else(|_| toml::from_str("id = \"t\"\nname = \"T\"\ncommand = [\"x\"]\n").unwrap());
    assert!(!man.discovery.tuya);
}

// ------------------------------------------------------------------ store

#[test]
fn store_dedupes_and_merges_sources() {
    let mut s = Store::default();
    let now = Instant::now();
    let mut a = found("hue", "b1", "192.168.1.30", Source::Mdns, None);
    a.name = "Hue - mDNS".into();
    a.aliases = vec!["hue.local".into()];
    assert!(s.upsert(a.clone(), now));
    assert!(!s.upsert(a.clone(), now), "same data is not a change");
    let mut b = found("hue", "b1", "192.168.1.30", Source::Ssdp, Some(Duration::from_secs(10)));
    b.name = "Philips Hue Bridge".into();
    s.upsert(b, now);
    assert_eq!(s.items().count(), 1);
    let it = s.get("hue:b1").unwrap();
    assert_eq!(it.found.name, "Hue - mDNS", "mDNS name kept over the SSDP fallback");
    assert_eq!(it.found.aliases, vec!["hue.local".to_owned()]);
    assert_eq!(it.sources.len(), 2);
    // Host change is a visible change.
    a.host = "192.168.1.31".into();
    assert!(s.upsert(a, now));
    // SSDP byebye leaves the mDNS source; mDNS removal drops the item.
    assert!(!s.remove_source("hue:b1", Source::Ssdp));
    assert!(s.remove_source("hue:b1", Source::Mdns));
    assert!(s.get("hue:b1").is_none());
}

#[test]
fn store_expires_stale_sources() {
    let mut s = Store::default();
    let now = Instant::now();
    s.upsert(found("tuya", "d1", "10.0.0.2", Source::Tuya, Some(Duration::from_secs(60))), now);
    s.upsert(found("esphome", "e1", "10.0.0.3", Source::Mdns, None), now);
    assert!(!s.expire(now + Duration::from_secs(30)));
    // A refresh pushes the expiry out.
    s.upsert(found("tuya", "d1", "10.0.0.2", Source::Tuya, Some(Duration::from_secs(60))), now + Duration::from_secs(30));
    assert!(!s.expire(now + Duration::from_secs(80)));
    assert!(s.expire(now + Duration::from_secs(91)));
    assert!(s.get("tuya:d1").is_none());
    assert!(s.get("esphome:e1").is_some(), "mDNS items live until removed");
}

#[test]
fn store_caps_size() {
    let mut s = Store::default();
    let now = Instant::now();
    for i in 0..MAX_ITEMS + 10 {
        s.upsert(found("x", &format!("u{i}"), "h", Source::Ssdp, None), now);
    }
    assert_eq!(s.items().count(), MAX_ITEMS);
}

#[test]
fn ignore_and_unignore() {
    let mut s = Store::default();
    assert!(s.ignore("x:nope").is_err());
    s.upsert(found("shelly", "s1", "h", Source::Mdns, None), Instant::now());
    s.ignore("shelly:s1").unwrap();
    assert!(s.is_ignored("shelly:s1"));
    assert_eq!(s.ignored["shelly:s1"].domain, "shelly");
    assert!(s.unignore("shelly:s1"));
    assert!(!s.unignore("shelly:s1"));
}

// ------------------------------------------------------------------ configured check

#[test]
fn configured_matching_uses_whole_tokens() {
    let opts = json!({"host": "192.168.1.50:6053", "devices": "- device_id: bf0123abc\n  ip: 192.168.1.77\n", "name": "x"}).as_object().cloned().unwrap();
    let mut t = BTreeSet::new();
    option_tokens(&opts, &mut t);
    assert!(is_configured(&found("esphome", "z", "192.168.1.50", Source::Mdns, None), &t), "host:port yields host");
    assert!(!is_configured(&found("esphome", "z", "192.168.1.5", Source::Mdns, None), &t), "no prefix matches");
    assert!(is_configured(&found("tuya", "bf0123abc", "10.9.9.9", Source::Tuya, None), &t));
    assert!(is_configured(&found("tuya", "zz", "192.168.1.77", Source::Tuya, None), &t));
    let mut f = found("esphome", "aabb", "10.1.1.1", Source::Mdns, None);
    f.aliases = vec!["kitchen.local".into()];
    let mut t2 = BTreeSet::new();
    option_tokens(json!({"host": "Kitchen.local"}).as_object().unwrap(), &mut t2);
    assert!(is_configured(&f, &t2));
    assert!(!is_configured(&f, &BTreeSet::new()));
}

#[test]
fn tuya_found_is_passive_prefill_and_merges() {
    let a = crate::integrations::tuya::protocol::Announcement {
        id: "bf9876543210fedcba01x2".into(),
        ip: "192.168.1.60".into(),
        version: "3.3".into(),
        product_key: Some("keyabc".into()),
    };
    let f = tuya::found(&a);
    assert_eq!(f.key(), "tuya:bf9876543210fedcba01x2");
    assert_eq!(f.options["discovery"], false, "pre-filled entry keeps the integration's active probing off");
    let devs: Vec<Value> = serde_yaml_ng::from_str(f.options["devices"].as_str().unwrap()).unwrap();
    assert_eq!(devs[0]["ip"], "192.168.1.60");
    assert_eq!(devs[0]["local_key"], "");

    let mut existing = json!({"devices": "- device_id: other\n  local_key: k\n"}).as_object().cloned().unwrap();
    tuya_merge_device(&mut existing, &f).unwrap();
    let devs: Vec<Value> = serde_yaml_ng::from_str(existing["devices"].as_str().unwrap()).unwrap();
    assert_eq!(devs.len(), 2);
    assert_eq!(devs[0]["device_id"], "other");
    assert_eq!(devs[1]["device_id"], "bf9876543210fedcba01x2");
    let mut arr = json!({"devices": [{"device_id": "a"}]}).as_object().cloned().unwrap();
    tuya_merge_device(&mut arr, &f).unwrap();
    assert_eq!(arr["devices"].as_array().unwrap().len(), 2);
    let mut empty = Map::new();
    tuya_merge_device(&mut empty, &f).unwrap();
    assert!(empty["devices"].is_string());
    let mut bad = json!({"devices": "{not: [a list"}).as_object().cloned().unwrap();
    assert!(tuya_merge_device(&mut bad, &f).is_err());
}

// ------------------------------------------------------------------ manager

fn manager() -> (Arc<Discovery>, Arc<IntegrationManager>, Arc<Hub>, tempfile::TempDir) {
    let (storage, dir) = Storage::temp();
    let hub = Hub::new(storage, dir.path().to_owned()).unwrap();
    let integrations = IntegrationManager::new(hub.clone());
    let plugins = PluginManager::new(hub.clone());
    let d = Discovery::new(hub.clone(), integrations.clone(), plugins, DiscoveryConfig::default());
    (d, integrations, hub, dir)
}

#[tokio::test]
async fn manager_lists_hides_configured_and_persists_ignores() {
    let (d, integrations, hub, _dir) = manager();
    let mut esp = found("esphome", "aabbcc", "192.168.1.50", Source::Mdns, None);
    esp.options = json!({"host": "192.168.1.50", "port": 6053}).as_object().cloned().unwrap();
    d.upsert(esp);
    d.upsert(found("shelly", "shelly1-x", "192.168.1.41", Source::Mdns, None));
    assert_eq!(d.list().len(), 2);
    assert_eq!(d.visible_count(), 2);
    let l = d.list();
    let e = l.iter().find(|v| v["domain"] == "esphome").unwrap();
    assert_eq!(e["integration"], "ESPHome");
    assert_eq!(e["kind"], "builtin");

    // Flow is pre-filled and creates nothing by itself.
    let fl = d.flow("esphome:aabbcc").unwrap();
    assert_eq!((fl.domain.as_str(), fl.entry_id.as_deref()), ("esphome", None));
    assert_eq!(fl.options["host"], "192.168.1.50");
    assert!(integrations.entries().is_empty());
    assert!(d.flow("esphome:nope").unwrap_err().to_string().contains("not found"));

    // Once configured (entry storing that host) the discovery is hidden.
    hub.storage
        .set(
            "config_entries/x1",
            &crate::integrations::ConfigEntry {
                entry_id: "x1".into(),
                domain: "esphome".into(),
                title: "K".into(),
                options: fl.options.clone(),
                enabled: false,
            },
        )
        .unwrap();
    assert_eq!(d.list().len(), 1);
    assert_eq!(d.visible_count(), 1);

    // Ignore persists across a restart; ignored items stay listed (flagged) but are not counted.
    d.ignore("shelly:shelly1-x").unwrap();
    assert_eq!(d.visible_count(), 0);
    let d2 = Discovery::new(hub.clone(), integrations.clone(), PluginManager::new(hub.clone()), DiscoveryConfig::default());
    let l = d2.list();
    assert_eq!(l.len(), 1, "not seen yet after restart, still listed as ignored");
    assert_eq!(l[0]["ignored"], true);
    d2.unignore("shelly:shelly1-x").unwrap();
    assert!(d2.unignore("shelly:shelly1-x").is_err());
    assert!(d2.list().is_empty());
}

#[tokio::test]
async fn tuya_flow_edits_the_single_entry() {
    let (d, _i, hub, _dir) = manager();
    let a = crate::integrations::tuya::protocol::Announcement { id: "dev1".into(), ip: "192.168.1.60".into(), version: "3.4".into(), product_key: None };
    d.upsert(tuya::found(&a));
    let fl = d.flow("tuya:dev1").unwrap();
    assert!(fl.entry_id.is_none());
    hub.storage
        .set(
            "config_entries/t1",
            &crate::integrations::ConfigEntry {
                entry_id: "t1".into(),
                domain: "tuya".into(),
                title: "Tuya".into(),
                options: json!({"devices": [{"device_id": "zzz", "local_key": "k"}]}).as_object().cloned().unwrap(),
                enabled: false,
            },
        )
        .unwrap();
    let fl = d.flow("tuya:dev1").unwrap();
    assert_eq!(fl.entry_id.as_deref(), Some("t1"));
    assert_eq!(fl.options["devices"].as_array().unwrap().len(), 2);
    assert!(fl.options.get("discovery").is_none(), "existing entry settings are not changed");
}

#[tokio::test]
async fn disabled_config_starts_nothing() {
    let (storage, dir) = Storage::temp();
    let hub = Hub::new(storage, dir.path().to_owned()).unwrap();
    let d =
        Discovery::new(hub.clone(), IntegrationManager::new(hub.clone()), PluginManager::new(hub), DiscoveryConfig { enabled: false, ..Default::default() });
    d.start();
    assert!(d.tasks.lock().is_empty());
}

#[tokio::test]
async fn changes_fire_a_debounced_event() {
    let (storage, dir) = Storage::temp();
    let hub = Hub::new(storage, dir.path().to_owned()).unwrap();
    let cfg = DiscoveryConfig { mdns: false, ssdp: false, tuya: false, ..Default::default() };
    let d = Discovery::new(hub.clone(), IntegrationManager::new(hub.clone()), PluginManager::new(hub.clone()), cfg);
    let mut rx = hub.bus.subscribe();
    d.start();
    for i in 0..5 {
        d.upsert(found("shelly", &format!("s{i}"), "h", Source::Mdns, None));
    }
    let ev = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(e) = rx.recv().await {
                if e.event_type == EVENT_DISCOVERY_UPDATED {
                    return e;
                }
            }
        }
    })
    .await
    .expect("discovery_updated fired");
    assert_eq!(ev.data["count"], 5, "burst coalesced into one event with the final count");
    d.shutdown();
}

/// A lifetime from the network must never overflow the clock: one such packet would stop the hub.
#[test]
fn a_huge_lifetime_is_capped() {
    for age in ["18446744073709551615", "9223372036854775807", "99999999999"] {
        let notify = HUE_NOTIFY.replace("max-age=100", &format!("max-age={age}"));
        let (_, h) = parse(notify.as_bytes()).unwrap();
        let rec = SsdpRecord { host: "192.168.1.30".into(), headers: h, description: BTreeMap::new() };
        assert!(rec.max_age().unwrap() <= 86_400, "{age}");
    }
    let mut s = Store::default();
    let now = Instant::now();
    assert!(s.upsert(found("hue", "a", "h", Source::Ssdp, Some(Duration::MAX)), now));
    // Still expires some day.
    assert!(s.get("hue:a").unwrap().sources[&Source::Ssdp].is_some());
}

#[tokio::test]
async fn a_hostile_ssdp_packet_is_survived() {
    let (storage, dir) = Storage::temp();
    let hub = Hub::new(storage, dir.path().to_owned()).unwrap();
    let d =
        Discovery::new(hub.clone(), IntegrationManager::new(hub.clone()), PluginManager::new(hub), DiscoveryConfig { enabled: false, ..Default::default() });
    let notify = HUE_NOTIFY.replace("max-age=100", "max-age=18446744073709551615");
    let (mut descs, mut keys) = (HashMap::new(), HashMap::new());
    let from = "192.168.1.30:1900".parse().unwrap();
    super::ssdp::handle(&d, &reqwest::Client::new(), &mut descs, &mut keys, notify.as_bytes(), from, Duration::from_secs(60)).await;
    assert_eq!(d.store.lock().items().count(), 1, "the bridge is still found");
}
