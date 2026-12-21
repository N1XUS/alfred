use super::*;
use crate::integrations::helpers_ext::testutil::hub;
use chrono::TimeZone;

fn roundtrip(len: usize) {
    let data: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
    let mut enc = Vec::new();
    encrypt(data.as_slice(), &mut enc, "correct horse").unwrap();
    assert!(enc.starts_with(MAGIC));
    let mut out = Vec::new();
    decrypt(enc.as_slice(), &mut out, "correct horse").unwrap();
    assert_eq!(out, data, "len {len}");
}

#[test]
fn encryption_roundtrips_any_size() {
    for len in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK + 7] {
        roundtrip(len);
    }
}

#[test]
fn decryption_rejects_wrong_password_truncation_and_tampering() {
    let data = vec![7u8; 2 * CHUNK + 100];
    let mut enc = Vec::new();
    encrypt(data.as_slice(), &mut enc, "secret-pass").unwrap();
    let err = decrypt(enc.as_slice(), &mut Vec::new(), "wrong-pass").unwrap_err();
    assert!(format!("{err}").contains("wrong password"), "{err}");
    // Drop the last chunk: the previous one was not flagged last → truncated.
    let last_len = CHUNK + 16;
    let cut = &enc[..enc.len() - (100 + 16 + 4)];
    assert!(cut.len() > last_len);
    assert!(decrypt(cut, &mut Vec::new(), "secret-pass").is_err());
    let mut bad = enc.clone();
    let i = bad.len() / 2;
    bad[i] ^= 1;
    assert!(decrypt(bad.as_slice(), &mut Vec::new(), "secret-pass").is_err());
    let mut extra = enc.clone();
    extra.push(0);
    assert!(decrypt(extra.as_slice(), &mut Vec::new(), "secret-pass").is_err());
}

fn cfg(every: Every, at: &str, weekday: u32) -> Config {
    Config { enabled: true, every, at: at.into(), weekday, since: Some(Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()), ..Default::default() }
}

#[test]
fn schedule_due_catches_up_and_respects_since() {
    let tz: chrono_tz::Tz = "Europe/Amsterdam".parse().unwrap();
    let c = cfg(Every::Daily, "03:30", 0);
    // 2026-12-08 03:30 Amsterdam = 02:30 UTC.
    let before = Utc.with_ymd_and_hms(2026, 12, 8, 2, 29, 0).unwrap();
    let after = Utc.with_ymd_and_hms(2026, 12, 8, 2, 31, 0).unwrap();
    let st = Status { last_attempt: Some(Utc.with_ymd_and_hms(2026, 12, 7, 2, 30, 5).unwrap()), ..Default::default() };
    assert!(!due(&c, &st, tz, before));
    assert!(due(&c, &st, tz, after));
    // Hub was off at 03:30 and starts at noon: still due (catch-up).
    assert!(due(&c, &st, tz, Utc.with_ymd_and_hms(2026, 12, 8, 11, 0, 0).unwrap()));
    let done = Status { last_attempt: Some(after), ..Default::default() };
    assert!(!due(&c, &done, tz, Utc.with_ymd_and_hms(2026, 12, 8, 11, 0, 0).unwrap()));
    // Switched on after today's slot: no immediate backup.
    let fresh = Config { since: Some(Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap()), ..c.clone() };
    assert!(!due(&fresh, &Status::default(), tz, Utc.with_ymd_and_hms(2026, 12, 8, 10, 0, 0).unwrap()));
    assert_eq!(next_run(&c, tz, after), Some(Utc.with_ymd_and_hms(2026, 12, 9, 2, 30, 0).unwrap()));
    // Failure retry.
    let failed = Status { last_attempt: Some(after), retry_at: Some(after + chrono::Duration::hours(1)), ..Default::default() };
    assert!(!due(&c, &failed, tz, after + chrono::Duration::minutes(30)));
    assert!(due(&c, &failed, tz, after + chrono::Duration::minutes(61)));
    assert!(!due(&Config { enabled: false, ..c }, &st, tz, after));
}

#[test]
fn weekly_schedule_picks_weekday() {
    let tz = chrono_tz::UTC;
    // 2026-12-08 is a Tuesday (weekday 1).
    let c = cfg(Every::Weekly, "02:00", 4); // Friday
    let now = Utc.with_ymd_and_hms(2026, 12, 8, 12, 0, 0).unwrap();
    assert_eq!(next_run(&c, tz, now), Some(Utc.with_ymd_and_hms(2026, 12, 11, 2, 0, 0).unwrap()));
    let st = Status { last_attempt: Some(Utc.with_ymd_and_hms(2026, 12, 4, 2, 0, 1).unwrap()), ..Default::default() };
    assert!(!due(&c, &st, tz, now));
    assert!(due(&c, &st, tz, Utc.with_ymd_and_hms(2026, 12, 11, 2, 0, 0).unwrap()));
}

#[test]
fn config_update_validates_and_keeps_secrets() {
    let (h, _d) = hub();
    let c = update_config(&h, &json!({"enabled": true, "at": "04:15", "keep": 3, "password": "longenough", "webdav": {"url": "https://nas.local/dav", "username": "u", "password": "p"}})).unwrap();
    assert!(c.since.is_some());
    assert_eq!(c.password.as_deref(), Some("longenough"));
    let pubc = public_config(&h);
    assert_eq!(pubc["encrypted"], true);
    assert!(pubc.get("password").is_none());
    assert_eq!(pubc["webdav"]["has_password"], true);
    assert!(pubc["webdav"].get("password").is_none());
    assert!(!pubc.to_string().contains("longenough"));
    // Omitted passwords are kept; null clears.
    let c = update_config(&h, &json!({"keep": 5, "webdav": {"url": "https://nas.local/dav2", "username": "u"}})).unwrap();
    assert_eq!(c.password.as_deref(), Some("longenough"));
    assert_eq!(c.webdav.as_ref().unwrap().password, "p");
    let c = update_config(&h, &json!({"password": null})).unwrap();
    assert!(c.password.is_none());
    for bad in [
        json!({"at": "25:00"}),
        json!({"keep": 0}),
        json!({"password": "short"}),
        json!({"copy_to": "relative/dir"}),
        json!({"weekday": 7}),
        json!({"nope": 1}),
        json!({"webdav": {"url": "ftp://x"}}),
    ] {
        assert!(update_config(&h, &bad).is_err(), "{bad}");
    }
}

#[test]
fn names_are_validated() {
    assert!(valid_name("alfred-backup-20261208-033000.tar.gz"));
    assert!(valid_name("alfred-backup-20261208-033000.tar.gz.enc"));
    assert!(valid_name("alfred-backup-20261208-033000-uploaded.tar.gz"));
    for bad in ["../alfred.redb", "alfred-backup-../../x.tar.gz", "alfred-backup-a/b.tar.gz", "x.tar.gz", "alfred-backup-1.tar.gz.enc.sh"] {
        assert!(!valid_name(bad), "{bad}");
    }
}

#[tokio::test]
async fn backups_rotate_copy_and_restore_encrypted() {
    let (h, _d) = hub();
    std::fs::write(h.config_dir.join("alfred.toml"), "[http]\nport = 8123\n").unwrap();
    h.storage.set("test/marker", &"hello").unwrap();
    let nas = tempfile::tempdir().unwrap();
    update_config(&h, &json!({"keep": 2, "copy_to": nas.path().to_string_lossy()})).unwrap();
    let mut names = Vec::new();
    for _ in 0..3 {
        names.push(run(&h, false).await.unwrap().name);
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    }
    let local: Vec<String> = list(&h).into_iter().map(|i| i.name).collect();
    assert_eq!(local, vec![names[2].clone(), names[1].clone()]);
    assert_eq!(list_in(nas.path()).len(), 2);
    assert_eq!(h.states.get(ENTITY).unwrap().attributes["backup"], json!(names[2]));

    // Encrypted backup restores only with the password.
    update_config(&h, &json!({"password": "hunter2hunter2"})).unwrap();
    let info = run(&h, false).await.unwrap();
    assert!(info.encrypted && info.name.ends_with(".tar.gz.enc"));
    let path = path_of(&h, &info.name).unwrap();
    assert!(is_encrypted(&path));
    let out = h.config_dir.join("restore-test.tar.gz");
    assert!(prepare_restore(&path, None, &out).is_err());
    assert!(prepare_restore(&path, Some("wrong-password"), &out).is_err());
    assert!(!out.exists());
    prepare_restore(&path, Some("hunter2hunter2"), &out).unwrap();
    let unpack = tempfile::tempdir().unwrap();
    tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(&out).unwrap())).unpack(unpack.path()).unwrap();
    assert!(unpack.path().join("alfred.toml").exists());
    let restored = crate::core::storage::Storage::open(&unpack.path().join("alfred.redb")).unwrap();
    assert_eq!(restored.get::<String>("test/marker").unwrap().as_deref(), Some("hello"));

    // Deleting and path checks.
    assert!(path_of(&h, "../alfred.redb").is_err());
    delete(&h, &info.name).unwrap();
    assert!(path_of(&h, &info.name).is_err());
}

#[tokio::test]
async fn copy_failures_warn_but_keep_local_backup() {
    let (h, _d) = hub();
    update_config(&h, &json!({"copy_to": "/nonexistent/alfred-nas"})).unwrap();
    let i = run(&h, false).await.unwrap();
    let st = status(&h);
    assert_eq!(st.last_name.as_deref(), Some(i.name.as_str()));
    assert!(st.last_error.is_none());
    assert_eq!(st.warnings.len(), 1, "{:?}", st.warnings);
}

#[tokio::test]
async fn webdav_upload_and_retention() {
    use axum::extract::{Path as AxPath, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::put;
    type Files = Arc<parking_lot::Mutex<Vec<(String, usize, bool)>>>;
    let files: Files = Default::default();
    async fn up(State(f): State<Files>, AxPath(n): AxPath<String>, hd: HeaderMap, body: axum::body::Bytes) -> StatusCode {
        f.lock().push((n, body.len(), hd.get("authorization").is_some()));
        StatusCode::CREATED
    }
    async fn del(State(f): State<Files>, AxPath(n): AxPath<String>) -> StatusCode {
        f.lock().retain(|x| x.0 != n);
        StatusCode::NO_CONTENT
    }
    let app = axum::Router::new().route("/dav/{name}", put(up).delete(del)).with_state(files.clone());
    let addr = crate::testkit::serve(app).await;

    let (h, _d) = hub();
    // SSRF guard (#49): a local WebDAV address needs "Allow local network addresses".
    let e = update_config(&h, &json!({"keep": 1, "webdav": {"url": format!("http://{addr}/dav/"), "username": "alfred", "password": "pw"}})).unwrap_err();
    assert_eq!(crate::i18n::msg_of(&e).map(|m| m.key), Some("net.error.local_blocked"), "{e:#}");
    update_config(&h, &json!({"keep": 1, "webdav": {"url": format!("http://localhost:{}/dav/", addr.port()), "username": "alfred", "password": "pw"}}))
        .unwrap();
    run(&h, false).await.unwrap();
    assert!(status(&h).warnings.iter().any(|w| w.contains("local network")), "names resolving to loopback refused: {:?}", status(&h).warnings);
    assert!(files.lock().is_empty());
    // Another host (localhost → 127.0.0.1): the password is entered again.
    let c = update_config(&h, &json!({"webdav": {"url": format!("http://{addr}/dav/"), "username": "alfred", "allow_local": true}})).unwrap();
    assert_eq!(c.webdav.as_ref().unwrap().password, "", "not sent to a new host");
    let c = update_config(&h, &json!({"webdav": {"url": format!("http://{addr}/dav/"), "username": "alfred", "password": "pw"}})).unwrap();
    assert_eq!(public_config(&h)["webdav"]["allow_local"], true);
    assert_eq!(c.webdav.as_ref().unwrap().password, "pw");
    let c = update_config(&h, &json!({"webdav": {"url": format!("http://{addr}/dav/"), "username": "alfred"}})).unwrap();
    assert!(c.webdav.as_ref().unwrap().allow_local, "absent keeps the setting");
    let a = run(&h, false).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let b = run(&h, false).await.unwrap();
    let f = files.lock().clone();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0].0, b.name);
    assert!(f[0].1 > 0 && f[0].2);
    assert_ne!(a.name, b.name);
    assert!(status(&h).warnings.is_empty());
}

#[tokio::test]
async fn uploads_are_checked() {
    let (h, _d) = hub();
    let put = |data: &[u8]| {
        let p = upload_temp(&h);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, data).unwrap();
        p
    };
    assert!(save_upload(&h, &put(b"hello")).is_err());
    assert!(save_upload(&h, &put(b"")).is_err());
    let tmp = put(&[0x1f, 0x8b, 0, 0]);
    let n = save_upload(&h, &tmp).unwrap();
    assert!(!tmp.exists(), "moved, not copied");
    assert!(list(&h).iter().all(|i| !i.name.starts_with('.')), "temp files are never listed");
    assert!(valid_name(&n) && n.ends_with(".tar.gz"));
    // A gzip header alone is not a backup.
    assert!(stage_restore(&h, &n, None).await.is_err());
    assert!(!h.config_dir.join(PENDING).exists());
}

#[test]
fn restore_refuses_symlinks_and_hard_links() {
    for kind in [tar::EntryType::Symlink, tar::EntryType::Link] {
        let mut b = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(kind);
        h.set_size(0);
        h.set_mode(0o777);
        b.append_link(&mut h, "www", "/").unwrap();
        let data = b.into_inner().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let e = unpack_backup(&data[..], dst.path()).unwrap_err();
        assert!(e.to_string().contains("link"), "{e}");
        assert!(std::fs::symlink_metadata(dst.path().join("www")).is_err(), "nothing planted");
    }
    // Plain files and folders unpack.
    let mut b = tar::Builder::new(Vec::new());
    let mut h = tar::Header::new_gnu();
    h.set_size(2);
    h.set_mode(0o644);
    b.append_data(&mut h, "www/a.txt", &b"hi"[..]).unwrap();
    let data = b.into_inner().unwrap();
    let dst = tempfile::tempdir().unwrap();
    unpack_backup(&data[..], dst.path()).unwrap();
    assert_eq!(std::fs::read_to_string(dst.path().join("www/a.txt")).unwrap(), "hi");
}

/// The saved NAS password goes only to the server (scheme, host, port) and user it was
/// saved for: pointing backups elsewhere needs it entered again.
#[test]
fn nas_password_stays_with_its_server() {
    let (h, _d) = hub();
    update_config(&h, &json!({"webdav": {"url": "https://nas.local/dav", "username": "u", "password": "p"}})).unwrap();
    for (url, user) in
        [("https://evil.example/dav", "u"), ("http://nas.local/dav", "u"), ("https://nas.local:8443/dav", "u"), ("https://nas.local/dav", "other")]
    {
        update_config(&h, &json!({"webdav": {"url": "https://nas.local/dav", "username": "u", "password": "p"}})).unwrap();
        let c = update_config(&h, &json!({"webdav": {"url": url, "username": user}})).unwrap();
        assert_eq!(c.webdav.as_ref().unwrap().password, "", "{url} {user}");
    }
}

fn tar_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    for (name, data) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        b.append_data(&mut h, name, *data).unwrap();
    }
    b.into_inner().unwrap()
}

/// A backup cannot install a program: staged update builds and hidden files in it are
/// skipped, and too many files are refused.
#[test]
fn restore_never_unpacks_update_builds_or_hidden_files() {
    let data = tar_of(&[("alfred.redb", b"db"), ("update/alfred", b"\x7fELF"), ("update/pending.json", b"{}"), (".restore-x", b"x"), ("themes/a.json", b"{}")]);
    let dst = tempfile::tempdir().unwrap();
    unpack_backup(&data[..], dst.path()).unwrap();
    assert!(dst.path().join("alfred.redb").exists());
    assert!(dst.path().join("themes/a.json").exists());
    assert!(!dst.path().join("update").exists());
    assert!(!dst.path().join(".restore-x").exists());
    // Caps on files and unpacked size (small limits here; the real ones are 200 000 / 8 GiB).
    let five = tar_of(&[("a", b"1"), ("b", b"2"), ("c", b"3"), ("d", b"4"), ("e", b"5")]);
    assert!(unpack_limited(&five[..], tempfile::tempdir().unwrap().path(), 1 << 20, 4).is_err());
    assert!(unpack_limited(&five[..], tempfile::tempdir().unwrap().path(), 4, 100).is_err());
    unpack_limited(&five[..], tempfile::tempdir().unwrap().path(), 5, 5).unwrap();
}

/// A restored alfred.toml keeps the hub's own `[update]` (which builds it trusts).
#[test]
fn restore_keeps_the_hubs_update_settings() {
    let d = tempfile::tempdir().unwrap();
    let (restored, current) = (d.path().join("restored.toml"), d.path().join("current.toml"));
    std::fs::write(&restored, "[http]\nport = 8123\n[update]\npublic_key = \"attacker\"\n").unwrap();
    std::fs::write(&current, "[update]\npublic_key = \"real\"\n").unwrap();
    keep_update_settings(&restored, &current).unwrap();
    let t: toml::Table = toml::from_str(&std::fs::read_to_string(&restored).unwrap()).unwrap();
    assert_eq!(t["update"]["public_key"].as_str(), Some("real"));
    assert_eq!(t["http"]["port"].as_integer(), Some(8123));
    // No [update] on the hub: the backup's is dropped.
    std::fs::write(&restored, "[update]\npublic_key = \"attacker\"\n").unwrap();
    std::fs::remove_file(&current).unwrap();
    keep_update_settings(&restored, &current).unwrap();
    assert!(!std::fs::read_to_string(&restored).unwrap().contains("attacker"));
}
