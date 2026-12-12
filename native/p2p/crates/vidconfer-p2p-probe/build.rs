//! Links `compat/msvc_stl_compat.cpp` into the probe on Windows/MSVC. See that file: it
//! supplies vectorized STL helpers that LiveKit's prebuilt libwebrtc.lib needs but older MSVC
//! toolsets lack. The object is passed straight to the linker (not as an archive member), so
//! its /ALTERNATENAME directives are always seen; they only apply to unresolved symbols.

// Only a version pin (see Cargo.toml): webrtc-sys generates its bridge with cxx-build, and
// that must match the cxx runtime version.
use cxx_build as _;

fn main() {
    println!("cargo:rerun-if-changed=compat/msvc_stl_compat.cpp");
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.ends_with("windows-msvc") {
        return;
    }
    let objects = cc::Build::new()
        .cpp(true)
        .file("compat/msvc_stl_compat.cpp")
        .flag("/std:c++17")
        .warnings(false)
        .compile_intermediates();
    for object in objects {
        println!("cargo:rustc-link-arg={}", object.display());
    }
}
