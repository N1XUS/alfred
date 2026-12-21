//! The whole path with the real helper program, a fake libvosk and a local download server.

use super::*;
use crate::core::storage::Storage;
use crate::core::Context as Ctx;
use crate::voice::stt::{transcribe_all, SttOptions};
use axum::extract::{Path as UrlPath, State as Ax};
use axum::response::IntoResponse;
use install::tests::{graph, zip};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::LazyLock;

const F: u32 = 0o100_644;

/// `alfred-voice` and the fake libvosk, built once with the toolchain that runs the tests.
static BUILT: LazyLock<(PathBuf, Vec<u8>)> = LazyLock::new(|| {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = root.join("target/voice-test");
    let ok = std::process::Command::new(env!("CARGO"))
        .args(["build", "-q", "--offline", "-p", "alfred-voice", "--bin", "alfred-voice", "--target-dir"])
        .arg(&dir)
        .current_dir(&root)
        .status();
    assert!(ok.unwrap().success(), "build alfred-voice");
    let lib = dir.join(format!("fake-{}.so", std::process::id()));
    let src = root.join("crates/alfred-voice/tests/fake_vosk.c");
    assert!(std::process::Command::new("cc").args(["-shared", "-fPIC", "-o"]).arg(&lib).arg(src).status().unwrap().success());
    let bytes = std::fs::read(&lib).unwrap();
    let _ = std::fs::remove_file(&lib);
    (std::fs::canonicalize(dir.join("debug/alfred-voice")).unwrap(), bytes)
});

/// What the download server does with one file.
#[derive(Clone)]
enum Serve {
    Ok(Vec<u8>),
    /// Promises everything, sends half.
    Truncated(Vec<u8>),
    /// Sends the start, then nothing.
    Stuck(Vec<u8>),
}

#[derive(Clone, Default)]
struct Files(Arc<Mutex<HashMap<String, Serve>>>, Arc<AtomicUsize>);

async fn file(Ax(f): Ax<Files>, UrlPath(name): UrlPath<String>) -> axum::response::Response {
    f.1.fetch_add(1, Ordering::SeqCst);
    let Some(s) = f.0.lock().get(&name).cloned() else { return axum::http::StatusCode::NOT_FOUND.into_response() };
    let (all, send, hang) = match s {
        Serve::Ok(b) => (b.len(), b, false),
        Serve::Truncated(b) => (b.len(), b[..b.len() / 2].to_vec(), false),
        Serve::Stuck(b) => (b.len(), b[..b.len() / 2].to_vec(), true),
    };
    let body = async_stream::stream! {
        yield Ok::<_, std::io::Error>(send);
        if hang {
            std::future::pending::<()>().await;
        }
    };
    ([(axum::http::header::CONTENT_LENGTH, all.to_string())], axum::body::Body::from_stream(body)).into_response()
}

struct T {
    hub: Arc<Hub>,
    voice: Arc<Voice>,
    files: Files,
    env: Env,
    dir: tempfile::TempDir,
}

fn artifact(files: &Files, url: &str, root: &str, content: &[(&str, &[u8], u32)]) -> Artifact {
    let names: Vec<String> = content.iter().map(|c| format!("{root}/{}", c.0)).collect();
    let list: Vec<(&str, &[u8], u32)> = names.iter().zip(content).map(|(n, c)| (n.as_str(), c.1, c.2)).collect();
    let z = zip(&list);
    let a = Artifact {
        url: format!("{url}/{root}"),
        size: z.len() as u64,
        sha256: hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&z)),
        unpacked: content.iter().map(|c| c.1.len() as u64).sum(),
        root: root.into(),
    };
    files.0.lock().insert(root.into(), Serve::Ok(z));
    a
}

async fn setup() -> T {
    let (s, dir) = Storage::temp();
    let hub = Hub::new(s, dir.path().to_owned()).unwrap();
    let ai = crate::ai::Assistant::new(hub.clone(), crate::automation::Engine::new(hub.clone()));
    let voice = Voice::get(&hub);
    voice.set_assistant(ai);
    let owner = crate::integrations::demo::virtual_owner("test");
    for (d, id, name, area, st) in [
        ("light", "a", "Люстра", "Кухня", "off"),
        ("light", "b", "Lamp", "Kitchen", "off"),
        ("light", "c", "Sonos", "Kitchen", "off"),
        ("lock", "d", "Двері", "Кухня", "locked"),
    ] {
        let e = hub.register_entity("test", Some(id), d, name, None, Some(area), Some(owner.clone()));
        hub.set_state(&e, st, json!({ "friendly_name": name }).as_object().cloned().unwrap(), Ctx::new());
    }
    let files = Files::default();
    let app = axum::Router::new().route("/{name}", axum::routing::get(file)).with_state(files.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await });
    let vocab = |lang: &str, more: &str| {
        let l = crate::intents::lang::lang(lang).unwrap();
        spoken::template_words(l).into_iter().chain(more.split(' ').map(str::to_owned)).collect::<Vec<_>>().join("\n") + "\n"
    };
    let model = |lang: &'static str, more: &str| Model {
        lang,
        memory_mb: 100,
        archive: artifact(&files, &url, &format!("model-{lang}"), &[("am/final.mdl", b"x", F), ("vocab.txt", vocab(lang, more).as_bytes(), F)]),
    };
    let manifest = Manifest {
        engine: artifact(&files, &url, "lib", &[("libvosk.so", &BUILT.1, F)]),
        models: vec![model("uk", "люстра люстру двері кухня кухні"), model("en", "lamp kitchen")],
    };
    let env = Env {
        manifest: Some(manifest),
        helper: Some(HelperSource::File(BUILT.0.clone())),
        backoff: vec![Duration::from_millis(20); 2],
        answer_timeout: Duration::from_secs(10),
        free_memory_mb: || Some(1000),
        free_disk: |_| Some(10 << 30),
    };
    voice.engine.set_env(env.clone());
    T { hub, voice, files, env, dir }
}

impl T {
    fn engine(&self) -> &Arc<Engine> {
        &self.voice.engine
    }
    fn phase(&self) -> Value {
        self.engine().status()["phase"].clone()
    }
    /// Wait for a status; fails with the last one.
    async fn until(&self, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..1000 {
            let s = self.engine().status();
            if f(&s) {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never {what}: {:#}", self.engine().status());
    }
    async fn enable(&self, lang: &str) -> Value {
        self.engine().enable(lang).unwrap();
        self.until("idle", |s| s["busy"] == false).await
    }
    async fn say(&self, text: &str) -> Result<String> {
        let mut pcm = format!("\u{1}\u{1}SAY {text}\u{1}\u{1}").into_bytes();
        pcm.resize(pcm.len() + 6400, 0);
        let p = self.voice.stt(ENTITY_ID)?;
        Ok(transcribe_all(p.as_ref(), &SttOptions::default(), &pcm).await?.text)
    }
    /// Files under `voice/engine`, without the helper.
    fn on_disk(&self) -> Vec<String> {
        let d = std::fs::read_dir(self.dir.path().join("voice/engine"));
        let mut v: Vec<String> = d.into_iter().flatten().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }
}

#[tokio::test]
async fn turn_on_speak_switch_language_turn_off() {
    let t = setup().await;
    let s = t.engine().status();
    assert_eq!((&s["available"], &s["phase"], &s["enabled"]), (&json!(true), &json!("off"), &json!(false)));
    assert!(s["languages"][0]["download_bytes"].as_u64().unwrap() > 0);
    let s = t.enable("uk-UA").await;
    assert_eq!((&s["phase"], &s["language"], &s["error"]), (&json!("ready"), &json!("uk"), &Value::Null), "{s:#}");
    assert_eq!(t.on_disk(), ["lib", "model-uk"], "downloads are cleaned up");
    assert_eq!(s["progress"]["done"], s["progress"]["total"]);

    // A command is recognised, small talk and half commands are not.
    assert_eq!(t.say("увімкни люстру").await.unwrap(), "увімкни люстру");
    assert_eq!(t.say("увімкни світло на кухні").await.unwrap(), "увімкни світло на кухні");
    for no in ["розкажи анекдот", "люстру", "увімкни", "не увімкни люстру", "увімкни люстру зараз", ""]
    {
        assert_eq!(t.say(no).await.unwrap(), "", "{no}");
    }
    // Names without a known word are reported, in both directions.
    let ids: Vec<&str> = s["unheard"].as_array().unwrap().iter().map(|u| u["name"].as_str().unwrap()).collect();
    assert_eq!(ids, ["Kitchen", "Lamp", "Sonos"]);
    for e in s["examples"].as_array().unwrap() {
        assert!(t.engine().current().unwrap().1.accepts(&e.as_str().unwrap().replace("50", "п'ятдесят").replace("21 градус", "двадцять один градус")), "{e}");
    }

    // It is the preferred pipeline and the first recogniser in it.
    let p = t.voice.pipeline(None).unwrap();
    assert_eq!((p.id.as_str(), p.language.as_str(), t.voice.stt_chain(&p)), (PIPELINE_ID, "uk", vec![ENTITY_ID.to_owned()]));

    // New name: a new grammar, the same process.
    let pid = t.engine().current().unwrap().0.pid;
    assert_eq!(t.say("увімкни обігрівач").await.unwrap(), "");
    let light = t.hub.states.all().into_iter().find(|s| s.name() == "Sonos").unwrap();
    t.hub.set_state(&light.entity_id, "off", json!({ "friendly_name": "Sonos", "aliases": ["двері кухня"] }).as_object().cloned().unwrap(), Ctx::new());
    t.engine().refresh().await;
    assert_eq!(t.say("увімкни двері кухня").await.unwrap(), "увімкни двері кухня");
    assert_eq!(t.engine().current().unwrap().0.pid, pid);

    // Other language: only its model is downloaded, the old one is deleted.
    let before = t.files.1.load(Ordering::SeqCst);
    let s = t.enable("en").await;
    assert_eq!((&s["phase"], &s["language"]), (&json!("ready"), &json!("en")), "{s:#}");
    assert_eq!(t.files.1.load(Ordering::SeqCst) - before, 1);
    assert_eq!(t.on_disk(), ["lib", "model-en"]);
    assert_eq!(t.say("turn on the lamp").await.unwrap(), "turn on the lamp");
    assert_eq!(t.say("увімкни люстру").await.unwrap(), "");

    // Off: provider and pipeline are gone, files stay; on again without a download.
    t.engine().disable(false).await.unwrap();
    assert!(t.voice.provider(ENTITY_ID).is_none() && t.voice.saved_preferred().is_none());
    assert_eq!((t.phase(), t.on_disk().len()), (json!("off"), 2));
    let before = t.files.1.load(Ordering::SeqCst);
    assert_eq!(t.enable("en").await["phase"], "ready");
    assert_eq!(t.files.1.load(Ordering::SeqCst), before);
    t.engine().disable(true).await.unwrap();
    assert!(t.on_disk().is_empty());
}

#[tokio::test]
async fn the_users_own_pipeline_comes_back() {
    let t = setup().await;
    let mine = t.voice.save_pipeline(Pipeline { name: "Mine".into(), ..Default::default() }).unwrap();
    t.voice.set_preferred(&mine.id).unwrap();
    t.enable("uk").await;
    t.enable("en").await;
    assert_eq!(t.voice.preferred_id().as_deref(), Some(PIPELINE_ID));
    t.engine().disable(false).await.unwrap();
    assert_eq!(t.voice.preferred_id(), Some(mine.id));
    // One the user changed is not deleted.
    t.enable("en").await;
    t.voice.save_pipeline(Pipeline { stt_min_confidence: 0.5, ..pipeline("en") }).unwrap();
    t.engine().disable(false).await.unwrap();
    assert!(t.voice.pipelines().iter().any(|p| p.id == PIPELINE_ID));
}

#[tokio::test]
async fn bad_downloads_install_nothing() {
    let t = setup().await;
    let good = t.files.0.lock()["model-uk"].clone();
    let Serve::Ok(bytes) = good.clone() else { unreachable!() };
    let mut evil = bytes.clone();
    let n = evil.len() / 2;
    evil[n] ^= 1;
    for (serve, want) in [
        (Some(Serve::Ok(evil)), "damaged"),
        (Some(Serve::Ok(bytes[..n].to_vec())), "damaged"),
        (Some(Serve::Ok([bytes.clone(), vec![0; 9]].concat())), "damaged"),
        (Some(Serve::Truncated(bytes.clone())), "no_internet"),
        (None, "no_internet"),
    ] {
        match serve {
            Some(s) => t.files.0.lock().insert("model-uk".into(), s),
            None => t.files.0.lock().remove("model-uk"),
        };
        let s = t.enable("uk").await;
        assert_eq!((&s["phase"], &s["enabled"]), (&json!("failed"), &json!(false)), "{s:#}");
        assert!(s["error"].to_string().contains(&format!("voice.engine.error.{want}")), "{want}: {}", s["error"]);
        assert!(t.on_disk().iter().all(|f| f == "lib"), "{want}: {:?}", t.on_disk());
    }
    // A hostile archive with a matching checksum still cannot write outside.
    let z = zip(&[("model-uk/../../../../evil", b"x", F)]);
    let mut env = t.env.clone();
    let a = &mut env.manifest.as_mut().unwrap().models[0].archive;
    (a.size, a.sha256) = (z.len() as u64, hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&z)));
    t.files.0.lock().insert("model-uk".into(), Serve::Ok(z));
    t.engine().set_env(env);
    assert_eq!(t.enable("uk").await["phase"], "failed");
    assert!(!t.dir.path().join("evil").exists());
    // Retry works once the server is fine again.
    t.files.0.lock().insert("model-uk".into(), good);
    t.engine().set_env(t.env.clone());
    assert_eq!(t.enable("uk").await["phase"], "ready");
}

#[tokio::test]
async fn cancel_leaves_everything_as_it_was() {
    let t = setup().await;
    t.enable("en").await;
    let Serve::Ok(b) = t.files.0.lock()["model-uk"].clone() else { unreachable!() };
    t.files.0.lock().insert("model-uk".into(), Serve::Stuck(b));
    t.engine().enable("uk").unwrap();
    t.until("downloading", |s| s["progress"]["done"].as_u64() > Some(0)).await;
    // Meanwhile: no second setup, no turning off, and the old language still works.
    assert!(t.engine().enable("uk").is_err() && t.engine().disable(false).await.is_err());
    assert_eq!(t.say("turn on the lamp").await.unwrap(), "turn on the lamp");
    t.engine().cancel();
    let s = t.until("idle", |s| s["busy"] == false).await;
    assert_eq!((&s["phase"], &s["language"], &s["error"]), (&json!("ready"), &json!("en"), &Value::Null));
    assert_eq!(t.on_disk(), ["lib", "model-en"]);
}

#[tokio::test]
async fn checks_space_memory_language_and_device_first() {
    let t = setup().await;
    let with = |f: &dyn Fn(&mut Env)| {
        let mut e = t.env.clone();
        f(&mut e);
        t.engine().set_env(e);
    };
    with(&|e| e.free_disk = |_| Some(50 << 20));
    assert!(t.enable("uk").await["error"].to_string().contains("no_space"));
    with(&|e| e.free_memory_mb = || Some(60));
    let s = t.enable("uk").await;
    assert_eq!(s["error"]["text"], "Not enough free memory: 100 MB needed, 60 MB free.");
    assert_eq!(t.files.1.load(Ordering::SeqCst), 0, "nothing was downloaded");
    with(&|_| {});
    assert!(t.engine().enable("de").is_err());
    with(&|e| e.helper = None);
    assert!(t.engine().enable("uk").is_err());
    assert_eq!(t.engine().status()["available"], false);
}

#[tokio::test]
async fn a_new_language_that_does_not_start_keeps_the_old_one() {
    let t = setup().await;
    t.enable("en").await;
    // An intact archive without a usable model.
    let files = t.files.clone();
    let mut env = t.env.clone();
    let m = env.manifest.as_mut().unwrap();
    let url = m.engine.url.trim_end_matches("/lib").to_owned();
    m.models[0].archive = artifact(&files, &url, "model-uk", &[("vocab.txt", b"x\n", F)]);
    t.engine().set_env(env);
    let s = t.enable("uk").await;
    assert_eq!((&s["phase"], &s["language"]), (&json!("ready"), &json!("en")), "{s:#}");
    assert!(s["error"].to_string().contains("no_start"));
    assert_eq!(t.say("turn off the lamp").await.unwrap(), "turn off the lamp");
    assert_eq!(t.on_disk(), ["lib", "model-en"]);
}

#[tokio::test]
async fn restarts_after_crashes_then_gives_up_into_a_repair() {
    let t = setup().await;
    t.enable("uk").await;
    let issue = || crate::repairs::collect(&t.hub, None, None, None).issues.iter().any(|i| i.id == "voice:engine");
    let pid = |t: &T| t.engine().current().and_then(|c| c.0.pid);
    for _ in 0..2 {
        let old = pid(&t);
        assert!(t.say("CRASH").await.is_err(), "an error now, not a timeout");
        t.until("restarted", |s| s["phase"] == "ready" && pid(&t).is_some() && pid(&t) != old).await;
        assert_eq!(t.say("увімкни люстру").await.unwrap(), "увімкни люстру");
        assert!(!issue());
    }
    assert!(t.say("CRASH").await.is_err());
    let s = t.until("given up", |s| s["phase"] == "failed").await;
    assert!(s["error"].to_string().contains("crashed"));
    assert!(issue());
    assert!(!t.voice.provider(ENTITY_ID).unwrap().available);
    assert!(t.say("увімкни люстру").await.is_err());
    // The same button starts it again.
    assert_eq!(t.enable("uk").await["phase"], "ready");
    assert!(!issue());
}

#[tokio::test]
async fn a_hanging_engine_is_replaced() {
    let t = setup().await;
    t.enable("uk").await;
    let mut env = t.env.clone();
    env.answer_timeout = Duration::from_millis(200);
    t.engine().set_env(env);
    let old = t.engine().current().unwrap().0.pid;
    let at = Instant::now();
    assert!(t.say("HANG").await.is_err());
    assert!(at.elapsed() < Duration::from_secs(5), "the configured limit counts: {:?}", at.elapsed());
    t.until("restarted", |s| s["phase"] == "ready" && t.engine().current().is_some_and(|c| c.0.pid != old)).await;
    assert_eq!(t.say("вимкни люстру").await.unwrap(), "вимкни люстру");
}

#[tokio::test]
async fn starts_with_the_hub_and_asks_for_files_after_a_restore() {
    let t = setup().await;
    t.enable("uk").await;
    t.engine().shutdown().await;
    assert!(t.engine().current().is_none());
    t.engine().boot();
    t.until("ready", |s| s["phase"] == "ready").await;
    assert_eq!(t.say("увімкни люстру").await.unwrap(), "увімкни люстру");
    t.engine().shutdown().await;
    // Backups keep the choice, not the files.
    let list = crate::core::backups::archive_names_for_test(&t.hub);
    assert!(!list.iter().any(|n| n.starts_with("voice/engine")), "{list:?}");
    std::fs::remove_dir_all(t.dir.path().join("voice/engine")).unwrap();
    t.engine().boot();
    let s = t.engine().status();
    assert!(s["phase"] == "failed" && s["enabled"] == true && s["error"].to_string().contains("missing"), "{s:#}");
    assert!(s["languages"][0]["download_bytes"].as_u64().unwrap() > 0);
    // A cancelled download does not hide that.
    let good = t.files.0.lock()["model-uk"].clone();
    let Serve::Ok(b) = good.clone() else { unreachable!() };
    t.files.0.lock().insert("model-uk".into(), Serve::Stuck(b));
    t.engine().enable("uk").unwrap();
    t.until("downloading", |s| s["progress"]["done"].as_u64() > Some(0)).await;
    t.engine().cancel();
    let s = t.until("idle", |s| s["busy"] == false).await;
    assert!(s["phase"] == "failed" && s["error"].to_string().contains("missing"), "{s:#}");
    t.files.0.lock().insert("model-uk".into(), good);
    assert_eq!(t.enable("uk").await["phase"], "ready");
}

/// The helper sees nothing of the hub's environment.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_environment_is_scrubbed() {
    let t = setup().await;
    t.enable("uk").await;
    let pid = t.engine().current().unwrap().0.pid.unwrap();
    assert_eq!(std::fs::read(format!("/proc/{pid}/environ")).unwrap(), b"");
    assert_eq!(std::fs::read_to_string(format!("/proc/{pid}/oom_score_adj")).unwrap().trim(), "900");
}

#[test]
fn only_exact_and_certain_sentences_count() {
    let (s, d) = Storage::temp();
    let hub = Hub::new(s, d.path().to_owned()).unwrap();
    let sp = spoken::build(&hub, &crate::intents::en::LANG, &|_| true);
    let doc = |words: &[(&str, f32)]| {
        let r: Vec<Value> = words.iter().map(|(w, c)| json!({ "word": w, "conf": c })).collect();
        json!({ "result": r, "text": words.iter().map(|w| w.0).collect::<Vec<_>>().join(" ") }).to_string().into_bytes()
    };
    let ok = doc(&[("turn", 1.0), ("off", 1.0), ("the", 0.9), ("lights", 1.0)]);
    assert_eq!(helper::transcript(&ok, &sp).0, "turn off the lights");
    // Split by a pause: still one sentence.
    let two = [doc(&[("turn", 1.0), ("off", 1.0)]), doc(&[("lights", 1.0)])].join(&0x1e);
    assert_eq!(helper::transcript(&two, &sp).0, "turn off lights");
    for bad in [
        doc(&[("turn", 1.0), ("off", 0.4), ("the", 1.0), ("lights", 1.0)]),
        doc(&[("turn", 0.6), ("off", 0.6), ("the", 0.6), ("lights", 0.6)]),
        doc(&[("[unk]", 1.0), ("turn", 1.0), ("off", 1.0), ("lights", 1.0)]),
        doc(&[("lights", 1.0)]),
        b"garbage".to_vec(),
        vec![],
    ] {
        assert_eq!(helper::transcript(&bad, &sp).0, "", "{}", String::from_utf8_lossy(&bad));
    }
}

/// Words of the sentence templates against the list recorded from the real models
/// (`known-words.txt`, checked by `real_engine`): a word the model lacks can never be heard.
#[test]
fn template_words_are_in_the_models() {
    let known: std::collections::HashSet<&str> = include_str!("known-words.txt").lines().collect();
    for l in crate::intents::lang::LANGS.iter().filter(|l| l.has_voice()) {
        let missing: Vec<String> = spoken::template_words(l).into_iter().filter(|w| !known.contains(w.as_str())).collect();
        assert!(missing.is_empty(), "{}: not recorded as known to the speech model: {missing:?}", l.code);
    }
}

/// Every accepted sentence is one the intent engine understands.
#[tokio::test]
async fn sentences_are_intents() {
    let t = setup().await;
    for l in crate::intents::lang::LANGS.iter().filter(|l| l.has_voice()) {
        let s = spoken::build(&t.hub, l, &|_| true);
        assert!(s.count > 100, "{}", s.count);
        let mut kinds = std::collections::BTreeSet::new();
        for p in &s.phrases {
            kinds.insert(crate::intents::classify(p).unwrap_or_else(|| panic!("{}: {p}", l.code)).0);
        }
        assert!(kinds.len() >= 8, "{kinds:?}");
        assert!(s.phrases.len() <= s.count);
    }
}

#[test]
fn the_word_list_fix_matches_a_grammar_to_the_graph() {
    // Through the same entry point the installer uses (details in install.rs).
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("graph")).unwrap();
    std::fs::write(d.path().join("graph/words.txt"), "<eps> 0\nа 1\nб 2\n").unwrap();
    std::fs::write(d.path().join("graph/Gr.fst"), graph(&[(2, 1), (1, 2)])).unwrap();
    assert!(install::align_vocabulary(d.path()).unwrap());
    assert_eq!(std::fs::read_to_string(d.path().join("graph/words.txt")).unwrap(), "<eps> 0\nб 1\nа 2\n");
}

/// The real engine and models, for a person to run: needs the five files of the manifest and a
/// helper that runs on this machine (on a Mac: a script that starts one in a Linux container).
/// `ALFRED_TEST_VOSK_DIR` = the zip files; `ALFRED_TEST_VOICE_HELPER` = the helper;
/// `ALFRED_TEST_VOICE_WAVS` = `<lang>-<n>.wav` (16 kHz mono) next to `phrases.tsv`
/// (file, expected transcript: empty = must not be recognised).
#[tokio::test]
#[ignore = "needs the real speech engine and models (130 MB, not in the repository)"]
async fn real_engine() {
    let var = |k: &str| PathBuf::from(std::env::var(k).unwrap_or_else(|_| panic!("set {k}")));
    let (dl, helper, wavs) = (var("ALFRED_TEST_VOSK_DIR"), var("ALFRED_TEST_VOICE_HELPER"), var("ALFRED_TEST_VOICE_WAVS"));
    let t = setup().await;
    for (d, id, name, area) in [
        ("light", "r1", "Лампа", "Вітальня"),
        ("light", "r2", "Торшер", "Вітальня"),
        ("light", "r3", "Ceiling Light", "Living Room"),
        ("climate", "r4", "Обігрівач", "Ванна"),
        ("cover", "r5", "Штори", "Спальня"),
        ("cover", "r6", "Blinds", "Bedroom"),
        ("scene", "r7", "Вечір", "Вітальня"),
        ("lock", "r8", "Front Door", "Hall"),
        ("switch", "r9", "Телевізор", "Спальня"),
    ] {
        let e = t.hub.register_entity("test", Some(id), d, name, None, Some(area), None);
        t.hub.set_state(&e, "off", json!({ "friendly_name": name }).as_object().cloned().unwrap(), Ctx::new());
    }
    let mut m = Manifest::pinned("aarch64").unwrap();
    let base = t.env.manifest.as_ref().unwrap().engine.url.trim_end_matches("/lib").to_owned();
    for a in std::iter::once(&mut m.engine).chain(m.models.iter_mut().map(|x| &mut x.archive)) {
        t.files.0.lock().insert(a.root.clone(), Serve::Ok(std::fs::read(dl.join(format!("{}.zip", a.root))).unwrap()));
        a.url = format!("{base}/{}", a.root);
    }
    t.engine().set_env(Env { manifest: Some(m), helper: Some(HelperSource::File(helper)), ..t.env.clone() });
    let recorded: std::collections::BTreeSet<&str> = include_str!("known-words.txt").lines().collect();
    let (mut known, mut wrong) = (std::collections::BTreeSet::new(), vec![]);
    for lang in ["uk", "en"] {
        let started = Instant::now();
        t.engine().enable(lang).unwrap();
        let s = loop {
            let s = t.engine().status();
            if s["busy"] == false {
                break s;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_eq!(s["phase"], "ready", "{s:#}");
        println!("{lang}: installed and ready in {:?}; {} sentences; unheard {}; examples {}", started.elapsed(), s["sentences"], s["unheard"], s["examples"]);
        let l = crate::intents::lang::lang(lang).unwrap();
        let words = spoken::template_words(l);
        let list: Vec<&str> = words.iter().map(String::as_str).collect();
        let unknown = t.engine().current().unwrap().0.unknown(&list).await.unwrap();
        println!("{lang}: template words the model lacks: {unknown:?}");
        known.extend(words.into_iter().filter(|w| !unknown.contains(w)));
        for line in std::fs::read_to_string(wavs.join("phrases.tsv")).unwrap().lines().filter(|l| l.starts_with(lang)) {
            let (file, want) = line.split_once('\t').unwrap();
            let (_, pcm) = crate::voice::audio::wav_decode(&std::fs::read(wavs.join(format!("{file}.wav"))).unwrap()).unwrap();
            // A microphone is open a moment before the first word.
            let pcm = [vec![0; 9600], pcm].concat();
            let p = t.voice.stt(ENTITY_ID).unwrap();
            let at = Instant::now();
            let r = transcribe_all(p.as_ref(), &SttOptions::default(), &pcm).await.unwrap();
            println!("{file}: {:?} ({:?}, {} ms of audio in {} ms)", r.text, r.confidence, pcm.len() / 32, at.elapsed().as_millis());
            if r.text != want {
                wrong.push(format!("{file}: wanted {want:?}, got {:?}", r.text));
            }
        }
    }
    if let Ok(p) = std::env::var("ALFRED_TEST_VOICE_RECORD") {
        std::fs::write(p, known.iter().map(|w| format!("{w}\n")).collect::<String>()).unwrap();
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(recorded, known.iter().map(String::as_str).collect(), "known-words.txt is out of date");
}
