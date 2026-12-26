//! Compiles the AEC3 shim (native/webrtc-aec) against the WebRTC build `tools/fetch_aec.py`
//! leaves in vendor/webrtc-aec, and links it with that build's static libraries. The
//! shim builds an `EchoCanceller3` itself, whose header is not installed, so it also
//! reads the source the build was made from, with the defines the build used.

use std::env;
use std::path::PathBuf;

/// `tools/fetch_aec.py`'s REVISION.
const REVISION: &str = "r1";

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = manifest.join("../..");
    let shim = root.join("native/webrtc-aec");
    println!(
        "cargo:rerun-if-changed={}",
        shim.join("utter_aec.cc").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        shim.join("utter_aec.h").display()
    );

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let os = match target_os.as_str() {
        "macos" => "macos",
        "windows" => "windows",
        _ => return,
    };
    // A check for the other OS from this machine (`cargo check --target`): nothing links.
    if env::var("HOST").ok() != env::var("TARGET").ok() {
        println!(
            "cargo:warning=AEC3 is not compiled when cross-checking; it links only in a native build"
        );
        return;
    }
    let built = root.join(format!("vendor/webrtc-aec/{os}-{REVISION}"));
    println!(
        "cargo:rerun-if-changed={}",
        built.join("utter-x.json").display()
    );
    let include = built.join("include");
    let lib = built.join("lib");
    assert!(
        built.join("utter-x.json").is_file(),
        "{} is missing: run `make vendor` (tools/fetch_aec.py) first",
        built.display()
    );
    let source = root.join(format!(
        "vendor/webrtc-aec/src-{REVISION}/webrtc-audio-processing-2.1/webrtc"
    ));
    assert!(
        source.is_dir(),
        "{} is missing: run `make vendor` (tools/fetch_aec.py) first",
        source.display()
    );

    let mut build = cc::Build::new();
    build
        .cpp(true)
        // C++20 for MSVC, as the WebRTC build (fetch_aec.py).
        .std(if os == "windows" { "c++20" } else { "c++17" })
        .file(shim.join("utter_aec.cc"))
        .include(&shim)
        .include(include.join("webrtc-audio-processing-2"))
        .include(&include)
        .include(&source)
        .define("WEBRTC_LIBRARY_IMPL", None)
        // As meson builds the module: release, and the APM data dumper compiled out.
        .define("NDEBUG", None)
        .define("WEBRTC_APM_DEBUG_DUMP", "0")
        .warnings(false);
    if os == "windows" {
        // The static C runtime, as the WebRTC build and sherpa-onnx's libraries use.
        build
            .define("WEBRTC_WIN", None)
            .define("NOMINMAX", None)
            .static_crt(true);
    } else {
        build
            .define("WEBRTC_POSIX", None)
            .define("WEBRTC_MAC", None)
            .flag("-mmacosx-version-min=14.0");
    }
    build.compile("utter_aec");

    println!("cargo:rustc-link-search=native={}", lib.display());
    let mut libraries: Vec<String> = std::fs::read_dir(&lib)
        .unwrap_or_else(|e| panic!("{}: {e}", lib.display()))
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.ends_with(".a") || name.ends_with(".lib"))
        .collect();
    libraries.sort();
    for name in libraries {
        // Meson names static libraries `lib<name>.a` on every OS; MSVC's linker takes the file
        // name as it is, Apple's only `-l<name>`.
        match name.strip_prefix("lib").and_then(|n| n.strip_suffix(".a")) {
            Some(stem) if os == "macos" => println!("cargo:rustc-link-lib=static={stem}"),
            _ => println!("cargo:rustc-link-lib=static:+verbatim={name}"),
        }
    }
    if os == "macos" {
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
        println!("cargo:rustc-link-lib=framework=Foundation");
    } else {
        // WebRTC's clock (`rtc::SystemTimeNanos`) reads `timeGetTime`, in winmm.
        println!("cargo:rustc-link-lib=winmm");
    }
}
