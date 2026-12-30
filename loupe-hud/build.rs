//! Compiles the os_log shim (src/platform/os_log_shim.c) when the target
//! is macOS. `os_log_with_type` is a C macro that builds its format buffer
//! at compile time, so Rust cannot call it directly; the shim is the
//! smallest C that does what Swift's `os.Logger` does. On any other target
//! nothing is built.
//!
//! And links loupe-launcher as Xcode links the Swift Loupe Launcher:
//!
//! - without the libraries only loupe-hud calls (WebKit and what it brings),
//!   which the launcher would load at each launch;
//! - built on another system, stamped for macOS 14.0 with the SDK 27.3, read
//!   from the installed Swift launcher on 2026-12-29: AppKit chooses some of
//!   its behaviors by the SDK a program was linked with, and the SDK here is
//!   older. On a Mac the SDK is Xcode's own, and its linker stamps it.

fn main() {
    println!("cargo:rerun-if-changed=src/platform/os_log_shim.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new().file("src/platform/os_log_shim.c").compile("loupe_os_log_shim");
        println!("cargo:rustc-link-arg-bin=loupe-launcher=-Wl,-dead_strip_dylibs");
        if !std::env::var("HOST").is_ok_and(|h| h.contains("apple")) {
            println!("cargo:rustc-link-arg-bin=loupe-launcher=-Wl,-platform_version,macos,14.0,27.3");
        }
    }
}
