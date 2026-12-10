// Ensure the UI folder exists so `rust-embed` compiles even before the UI is built.
fn main() {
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
