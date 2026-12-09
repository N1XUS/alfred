use super::*;
use crate::core::storage::Storage;
use crate::integrations::ConfigEntry;

struct Fake {
    n: AtomicUsize,
}

#[async_trait]
impl CameraSource for Fake {
    async fn snapshot(&self) -> Result<Image> {
        let i = self.n.fetch_add(1, Ordering::SeqCst);
        Ok(Image::jpeg(format!("\u{ff}frame{i}").into_bytes()))
    }
    fn frame_interval(&self) -> Duration {
        Duration::from_millis(200)
    }
}

fn hub() -> (Arc<Hub>, tempfile::TempDir) {
    let (storage, dir) = Storage::temp();
    (Hub::new(storage, dir.path().to_owned()).unwrap(), dir)
}

fn ctx(hub: &Arc<Hub>) -> SetupCtx {
    SetupCtx::new(hub.clone(), ConfigEntry { entry_id: "e1".into(), domain: "generic".into(), title: "t".into(), options: Default::default(), enabled: true })
}

#[tokio::test]
async fn entity_tokens_and_rate_limit() {
    let (hub, _d) = hub();
    let mut c = ctx(&hub);
    let cam = add_camera(&mut c, "door", "Front door", None, Arc::new(Fake { n: AtomicUsize::new(0) }));
    assert_eq!(cam.entity_id, "camera.front_door");
    let st = hub.states.get("camera.front_door").unwrap();
    assert_eq!(st.state, "idle");
    let tok = st.attributes["access_token"].as_str().unwrap().to_owned();
    assert_eq!(st.attributes["entity_picture"], json!(format!("/api/camera_proxy/camera.front_door?token={tok}")));
    assert!(cam.token_valid(&tok));
    assert!(!cam.token_valid("") && !cam.token_valid("nope"));
    // Rotation keeps the previous token valid, drops the one before.
    cam.rotate_token();
    let tok2 = cam.access_token();
    assert!(cam.token_valid(&tok) && cam.token_valid(&tok2));
    cam.rotate_token();
    assert!(!cam.token_valid(&tok) && cam.token_valid(&tok2));
    assert_eq!(hub.states.get("camera.front_door").unwrap().attributes["access_token"], json!(cam.access_token()));
    // Lookup via the entity owner.
    assert!(Arc::ptr_eq(&get(&hub, "camera.front_door").unwrap(), &cam));
    assert!(get(&hub, "light.x").is_none());
    // Frame interval caches images.
    let a = cam.image().await.unwrap();
    let b = cam.image().await.unwrap();
    assert_eq!(a.bytes, b.bytes);
    tokio::time::sleep(Duration::from_millis(220)).await;
    assert_ne!(cam.image().await.unwrap().bytes, a.bytes);
}

#[tokio::test]
async fn services_on_off_snapshot_and_streaming_state() {
    let (hub, dir) = hub();
    let mut c = ctx(&hub);
    let cam = add_camera(&mut c, "yard", "Yard", None, Arc::new(Fake { n: AtomicUsize::new(0) }));
    let call = |svc: &str, data: Value| {
        let hub = hub.clone();
        let svc = svc.to_owned();
        async move { hub.call_service("camera", &svc, crate::core::Target::entities(["camera.yard"]), data.as_object().cloned().unwrap_or_default(), Context::new()).await }
    };
    let r = call("snapshot", json!({"filename": "snaps/{object_id}.jpg"})).await.unwrap();
    let path = dir.path().join("media/snaps/yard.jpg");
    assert!(path.exists(), "{:?}", r.response);
    assert!(call("snapshot", json!({"filename": "../escape.jpg"})).await.is_err());
    assert!(call("snapshot", json!({"filename": "/etc/passwd"})).await.is_err());
    call("turn_off", json!({})).await.unwrap();
    assert_eq!(hub.states.get("camera.yard").unwrap().state, "off");
    assert!(cam.image().await.is_err());
    call("turn_on", json!({})).await.unwrap();
    assert_eq!(hub.states.get("camera.yard").unwrap().state, "idle");
    {
        let _v = cam.viewer();
        assert_eq!(hub.states.get("camera.yard").unwrap().state, "streaming");
    }
    assert_eq!(hub.states.get("camera.yard").unwrap().state, "idle");
    // Unsupported motion detection is an error, record without go2rtc too.
    assert!(call("enable_motion_detection", json!({})).await.is_err());
    assert!(call("record", json!({"filename": "r.mp4"})).await.is_err());
    // MJPEG from snapshots.
    let mut up = cam.mjpeg(Some(50.0)).await.unwrap();
    assert!(up.content_type.contains("boundary=frame"));
    let first = up.body.next().await.unwrap().unwrap();
    let mut p = mjpeg::MjpegParser::new("frame");
    let mut frames = p.push(&first);
    frames.extend(p.push(b"--frame\r\n\r\n"));
    assert!(frames[0].starts_with("\u{ff}frame".as_bytes()));
}

#[test]
fn media_paths() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("media");
    let p = resolve_media_path(&root, "a/{entity_id}.jpg", "camera.x").unwrap();
    assert!(p.ends_with("a/camera.x.jpg"));
    let abs = root.canonicalize().unwrap().join("b.jpg");
    assert_eq!(resolve_media_path(&root, abs.to_str().unwrap(), "camera.x").unwrap(), abs);
    for bad in ["", "../x", "a/../../x", "/tmp/x.jpg", "./"] {
        assert!(resolve_media_path(&root, bad, "camera.x").is_err(), "{bad}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(d.path(), root.join("link")).unwrap();
        assert!(resolve_media_path(&root, "link/x.jpg", "camera.x").is_err());
    }
}

#[tokio::test]
async fn first_chunk_skips_empty_and_detects_silence() {
    use futures::StreamExt;
    let up = |chunks: Vec<&'static [u8]>| Upstream { content_type: "multipart/x-mixed-replace".into(), body: futures::stream::iter(chunks.into_iter().map(|c| Ok(Bytes::from_static(c)))).boxed() };
    // go2rtc's empty 200 for an H264 source
    assert!(super::first_chunk(up(vec![])).await.is_none());
    assert!(super::first_chunk(up(vec![b"", b""])).await.is_none());
    let got = super::first_chunk(up(vec![b"", b"--frame", b"rest"])).await.expect("data");
    let all: Vec<Bytes> = got.body.map(|r| r.unwrap()).collect().await;
    assert_eq!(all, vec![Bytes::from_static(b"--frame"), Bytes::from_static(b"rest")]);
}

#[test]
fn fps_interval_is_clamped() {
    assert_eq!(fps_interval(1e-30), Some(Duration::from_secs(10)));
    assert_eq!(fps_interval(1e30), Some(Duration::from_secs_f64(1.0 / 30.0)));
    assert_eq!(fps_interval(f64::INFINITY), Some(Duration::from_secs_f64(1.0 / 30.0)));
    assert_eq!(fps_interval(2.0), Some(Duration::from_millis(500)));
    assert_eq!(fps_interval(0.0), None);
    assert_eq!(fps_interval(-1.0), None);
    assert_eq!(fps_interval(f64::NAN), None);
}
