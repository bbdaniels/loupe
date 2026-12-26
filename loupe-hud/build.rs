//! Compiles the os_log shim (src/platform/os_log_shim.c) when the target
//! is macOS. `os_log_with_type` is a C macro that builds its format buffer
//! at compile time, so Rust cannot call it directly; the shim is the
//! smallest C that does what Swift's `os.Logger` does. On any other target
//! nothing is built.

fn main() {
    println!("cargo:rerun-if-changed=src/platform/os_log_shim.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new().file("src/platform/os_log_shim.c").compile("loupe_os_log_shim");
    }
}
