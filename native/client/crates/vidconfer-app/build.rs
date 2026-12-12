//! 1. Links `../vidconfer-core/compat/msvc_stl_compat.cpp` into the app (see that file and the
//!    core's build.rs): link arguments of a library's build script do not reach dependent
//!    binaries, so every binary package links the object itself.
//! 2. Embeds icon and version information into vidconfer.exe (Windows resources).

fn main() {
    println!("cargo:rerun-if-changed=../vidconfer-core/compat/msvc_stl_compat.cpp");
    println!("cargo:rerun-if-changed=assets/vidconfer.ico");
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.ends_with("windows-msvc") {
        return;
    }
    let objects = cc::Build::new()
        .cpp(true)
        .file("../vidconfer-core/compat/msvc_stl_compat.cpp")
        .flag("/std:c++17")
        .warnings(false)
        .compile_intermediates();
    for object in objects {
        println!("cargo:rustc-link-arg={}", object.display());
    }
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("assets/vidconfer.ico")
        .set("ProductName", "VidConfer")
        .set("FileDescription", "VidConfer für Windows")
        .set("CompanyName", "VidConfer")
        .set("LegalCopyright", "Apache-2.0");
    if let Err(error) = resource.compile() {
        // A missing resource compiler only costs the icon; the program works without it.
        println!("cargo:warning=Windows resources not embedded: {error}");
    }
}
