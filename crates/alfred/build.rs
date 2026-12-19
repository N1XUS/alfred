// Ensure the UI folder exists so `rust-embed` compiles even before the UI is built, and embed the
// speech helper when there is one for the target.
fn main() {
    voice_helper();
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/dist");
    if !dist.join("index.html").exists() {
        let _ = std::fs::create_dir_all(&dist);
        let _ = std::fs::write(
            dist.join("index.html"),
            "<!doctype html><meta charset=utf-8><title>Alfred</title><p>UI not built. Run <code>npm ci && npm run build</code> in <code>ui/</code>, then rebuild.</p>",
        );
    } else if !dist.join("index.html.gz").exists() {
        // The embedded build ships text assets only as their .br/.gz forms (api/ui.rs).
        println!("cargo:warning=ui/dist has no precompressed files: rebuild it with `npm run build` in ui/");
    }
    println!("cargo:rerun-if-changed=../../ui/dist");
}

/// `crates/alfred-voice` built for the target's glibc (`scripts/build-voice-helper.sh`), gzipped into
/// the hub. Without it the hub builds as usual and says that voice commands are not available.
fn voice_helper() {
    println!("cargo:rustc-check-cfg=cfg(voice_helper)");
    println!("cargo:rerun-if-env-changed=ALFRED_VOICE_HELPER_DIR");
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") != "linux" {
        return;
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/voice-helper");
    let dir = match var("ALFRED_VOICE_HELPER_DIR") {
        d if d.is_empty() => root.join(var("CARGO_CFG_TARGET_ARCH")),
        d => d.into(),
    };
    let out = std::path::PathBuf::from(var("OUT_DIR"));
    let files = [("alfred-voice", "alfred-voice.gz"), ("libatomic.so.1", "libatomic.gz")];
    for (name, _) in files {
        println!("cargo:rerun-if-changed={}", dir.join(name).display());
    }
    if !files.iter().all(|(name, _)| dir.join(name).is_file()) {
        if var("PROFILE") == "release" {
            println!("cargo:warning=no speech helper in {}: this build cannot run voice commands on the hub (scripts/build-voice-helper.sh)", dir.display());
        }
        return;
    }
    for (name, gz) in files {
        let data = std::fs::read(dir.join(name)).expect("read the speech helper");
        let mut e = flate2::write::GzEncoder::new(vec![], flate2::Compression::best());
        std::io::Write::write_all(&mut e, &data).expect("gzip");
        std::fs::write(out.join(gz), e.finish().expect("gzip")).expect("write the speech helper");
    }
    println!("cargo:rustc-cfg=voice_helper");
}
