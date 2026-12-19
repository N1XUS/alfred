//! libvosk.so asks for `libatomic.so.1`; the loader accepts any loaded library with that soname.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-cdylib-link-arg=-Wl,-soname,libatomic.so.1");
    }
}
