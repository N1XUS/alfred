use super::*;
use crate::integrations::upnp::testdev::FakeDevice;
use crate::integrations::ConfigEntry;
use std::time::Duration;

const DESC: &str = include_str!("fixtures/dms_description.xml");

fn hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (s, d) = crate::core::storage::Storage::temp();
    (Hub::new(s, d.path().to_owned()).unwrap(), d)
}

fn entry(opts: Value) -> crate::integrations::ConfigEntry {
    ConfigEntry { entry_id: "s1".into(), domain: DOMAIN.into(), title: "Server".into(), options: opts.as_object().cloned().unwrap(), enabled: true }
}

#[tokio::test]
async fn browse_and_resolve_a_media_server() {
    let dev = FakeDevice::start(vec![("/rootDesc.xml", DESC.to_owned())]).await;
    dev.respond("Browse:0:BrowseDirectChildren", &[("Result", include_str!("fixtures/browse_root.xml")), ("NumberReturned", "3"), ("TotalMatches", "3")]);
    dev.respond("Browse:1$4:BrowseDirectChildren", &[("Result", include_str!("../upnp/fixtures/didl_browse.xml")), ("NumberReturned", "3"), ("TotalMatches", "3")]);
    dev.respond("Browse:1$4:BrowseMetadata", &[("Result", include_str!("fixtures/browse_meta_music.xml"))]);
    dev.respond("Browse:1$4$34:BrowseMetadata", &[("Result", include_str!("fixtures/browse_meta_track.xml"))]);
    let (hub, _d) = hub();
    let e = entry(json!({"location": format!("{}/rootDesc.xml", dev.base)}));
    hub.storage.set("config_entries/s1", &e).unwrap();
    let mut ctx = SetupCtx::new(hub.clone(), e);
    DlnaDms.setup(&mut ctx).await.unwrap();
    assert!(hub.registry.devices().iter().any(|d| d.name == "NAS Media" && d.platform == DOMAIN));
    let stored: ConfigEntry = hub.storage.get("config_entries/s1").unwrap().unwrap();
    assert_eq!(stored.options["udn"], "4d696e69-444c-164e-9d41-001122334455");

    // Listed under the media sources root.
    let root = media_source::browse(&hub, None, None, None).await.unwrap();
    let src = root.children.iter().flatten().find(|c| c.title == "NAS Media").expect("server listed");
    assert_eq!(src.media_content_id, "media-source://dlna_dms/nas_media");

    // Server root → folders.
    let top = media_source::browse(&hub, None, Some("media-source://dlna_dms/nas_media"), None).await.unwrap();
    assert_eq!(top.title, "NAS Media");
    let names: Vec<&str> = top.children.iter().flatten().map(|c| c.title.as_str()).collect();
    assert_eq!(names, ["Music", "Video", "Pictures"]);
    assert!(top.children.iter().flatten().all(|c| c.can_expand && !c.can_play));
    assert_eq!(dev.last("Browse").unwrap()["ObjectID"], "0");

    // Folder with `$` in its id (url-encoded in the media id) → tracks / videos.
    let folder = media_source::browse(&hub, None, Some("media-source://dlna_dms/nas_media/1%244"), None).await.unwrap();
    assert_eq!(folder.title, "Albums");
    assert_eq!(folder.media_content_id, "media-source://dlna_dms/nas_media/1%244");
    let track = folder.children.iter().flatten().find(|c| c.title == "So What").unwrap();
    assert!(track.can_play && !track.can_expand);
    assert_eq!(track.media_class, "track");
    assert_eq!(track.media_content_type, "audio/x-flac");
    assert_eq!(track.media_content_id, "media-source://dlna_dms/nas_media/1%244%2434");
    assert!(track.thumbnail.as_deref().unwrap().starts_with("/api/media_source/proxy/"), "art proxied");
    assert_eq!(folder.children.iter().flatten().find(|c| c.title == "Big Buck Bunny").unwrap().media_class, "movie");

    // Resolve → the server's own URL (relative res made absolute).
    let r = media_source::resolve(&hub, &track.media_content_id, None).await.unwrap();
    assert_eq!(r.url, format!("{}/MediaItems/34.flac", dev.base));
    assert_eq!(r.mime_type.as_deref(), Some("audio/x-flac"));
    assert_eq!(r.title.as_deref(), Some("So What"));
    assert!(media_source::resolve(&hub, "media-source://dlna_dms/nas_media/1%244", None).await.unwrap_err().to_string().contains("folder"));

    // SOAP errors surface.
    dev.fault("Browse", 701);
    assert!(media_source::browse(&hub, None, Some("media-source://dlna_dms/nas_media/9"), None).await.is_err());

    // Entry unload (tasks aborted) drops the provider.
    for t in ctx.tasks.drain(..) {
        t.abort();
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    let root = media_source::browse(&hub, None, None, None).await.unwrap();
    assert!(root.children.iter().flatten().all(|c| c.title != "NAS Media"), "provider removed on unload");
}

#[tokio::test]
async fn offline_and_wrong_devices() {
    let (hub, _d) = hub();
    let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let loc = format!("http://127.0.0.1:{port}/rootDesc.xml");
    assert!(DlnaDms.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"location": loc})))).await.unwrap_err().to_string().contains("cannot reach"));
    // Known identity → loads; browsing reports unreachable.
    let mut ctx = SetupCtx::new(hub.clone(), entry(json!({"location": loc, "udn": "u1", "device_name": "Old NAS"})));
    DlnaDms.setup(&mut ctx).await.unwrap();
    assert!(media_source::browse(&hub, None, Some("media-source://dlna_dms/old_nas"), None).await.unwrap_err().to_string().contains("not reachable"));
    // A renderer is not a server.
    let dev = FakeDevice::start(vec![("/d.xml", include_str!("../upnp/fixtures/dmr_description.xml").to_owned())]).await;
    let err = DlnaDms.setup(&mut SetupCtx::new(hub.clone(), entry(json!({"location": format!("{}/d.xml", dev.base)})))).await.unwrap_err().to_string();
    assert!(err.contains("not a media server"), "{err}");
}

#[test]
fn discovery_matcher() {
    use crate::discovery::matchers::{match_ssdp, Owner, SsdpRecord};
    let owners = vec![(Owner { domain: DOMAIN.into(), name: "DLNA DMS".into(), kind: "builtin" }, DlnaDms.discovery())];
    let mut rec = SsdpRecord { host: "192.168.1.20".into(), ..Default::default() };
    rec.headers.insert("st".into(), "urn:schemas-upnp-org:device:MediaServer:1".into());
    rec.headers.insert("usn".into(), "uuid:4d69::urn:schemas-upnp-org:device:MediaServer:1".into());
    rec.headers.insert("location".into(), "http://192.168.1.20:8200/rootDesc.xml".into());
    let f = match_ssdp(&owners, &rec, Duration::from_secs(60));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].unique_id, "4d69");
    assert_eq!(f[0].options["location"], "http://192.168.1.20:8200/rootDesc.xml");
}
