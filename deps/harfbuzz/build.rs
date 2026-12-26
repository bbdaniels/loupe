use std::env;
use std::path::{Path, PathBuf};

fn harfbuzz() {
    use std::fs;

    if !Path::new("harfbuzz/.git").exists() {
        git_submodule_update();
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    let mut cfg = cc::Build::new();
    cfg.warnings(false);
    cfg.cpp(true);
    cfg.flag_if_supported("-fno-rtti");
    cfg.flag_if_supported("-fno-exceptions");
    cfg.flag_if_supported("-fno-threadsafe-statics");
    cfg.flag_if_supported("-std=c++11");
    cfg.flag_if_supported("-fno-stack-check");
    cfg.flag_if_supported("-Wno-format-overflow");

    let build_dir = out_dir.join("harfbuzz-build");
    fs::create_dir_all(&build_dir).unwrap();
    cfg.out_dir(&build_dir);

    let target = env::var("TARGET").unwrap();

    cfg.file("harfbuzz/src/harfbuzz.cc");
    cfg.define("HB_NO_MT", None);

    if !target.contains("windows") {
        cfg.define("HAVE_UNISTD_H", None);
        cfg.define("HAVE_SYS_MMAN_H", None);
    }

    // We know that these are present in our vendored freetype
    cfg.define("HAVE_FREETYPE", Some("1"));

    cfg.define("HAVE_FT_GET_VAR_BLEND_COORDINATES", Some("1"));
    cfg.define("HAVE_FT_SET_VAR_BLEND_COORDINATES", Some("1"));
    cfg.define("HAVE_FT_DONE_MM_VAR", Some("1"));
    cfg.define("HAVE_FT_GET_TRANSFORM", Some("1"));

    // Import the include dirs exported from deps/freetype/build.rs
    for inc in std::env::var("DEP_FREETYPE_INCLUDE").unwrap().split(';') {
        cfg.include(inc);
    }

    println!(
        "cargo:rustc-link-search={}",
        std::env::var("DEP_FREETYPE_LIB").unwrap()
    );
    println!("cargo:rustc-link-lib=freetype");
    println!("cargo:rustc-link-lib=png");
    println!("cargo:rustc-link-lib=z");

    if env::var_os("CARGO_FEATURE_FONT_PROGRAMS").is_some() {
        font_programs(&mut cfg);
    }

    cfg.compile("harfbuzz");
}

/// Turn on HarfBuzz's WebAssembly shaper. harfbuzz.cc already includes
/// hb-wasm-api.cc and hb-wasm-shape.cc; they compile to nothing unless
/// HAVE_WASM is defined. They need the WebAssembly Micro Runtime (wamr).
/// For macOS build the runtime with wamr-macos-map-jit.patch, or no program
/// starts in a signed app.
fn font_programs(cfg: &mut cc::Build) {
    // Printing any rerun-if line drops cargo's default (rerun when any file in
    // the package changes), so restore it for the package directory.
    println!("cargo:rerun-if-changed=.");
    println!("cargo:rerun-if-env-changed=WAMR_DIR");
    let wamr = PathBuf::from(env::var("WAMR_DIR").expect(
        "the font-programs feature needs WAMR_DIR, a prefix holding \
         include/wasm_export.h and lib/libiwasm.a",
    ));
    let include = wamr.join("include");
    let lib = wamr.join("lib");
    assert!(
        include.join("wasm_export.h").exists() && lib.join("libiwasm.a").exists(),
        "WAMR_DIR={} lacks include/wasm_export.h or lib/libiwasm.a",
        wamr.display()
    );
    // The library is copied into this crate, so a rebuilt one must be seen.
    println!(
        "cargo:rerun-if-changed={}",
        lib.join("libiwasm.a").display()
    );
    cfg.define("HAVE_WASM", Some("1"));
    cfg.include(&include);
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=iwasm");
    let target = env::var("TARGET").unwrap();
    if !target.contains("windows") {
        println!("cargo:rustc-link-lib=m");
        if !target.contains("apple") {
            println!("cargo:rustc-link-lib=dl");
        }
        println!("cargo:rustc-link-lib=pthread");
    }
}

fn git_submodule_update() {
    let _ = std::process::Command::new("git")
        .args(&["submodule", "update", "--init"])
        .status();
}

fn main() {
    harfbuzz();
    let out_dir = env::var("OUT_DIR").unwrap();
    println!("cargo:outdir={}", out_dir);
    println!("cargo:rustc-env=MACOSX_DEPLOYMENT_TARGET=10.12");
}
