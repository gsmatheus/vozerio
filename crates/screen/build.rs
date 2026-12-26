//! Links libvpx and libyuv from vcpkg and generates their bindings, as RustDesk's build does.
use std::{env, path::PathBuf};

fn main() {
    let var = |name: &str| env::var(name).unwrap();
    let os = var("CARGO_CFG_TARGET_OS");
    let arch = match var("CARGO_CFG_TARGET_ARCH").as_str() { "x86_64" => "x64", "aarch64" => "arm64", _ => panic!("unsupported") };
    let triplet = if os == "windows" { format!("{arch}-windows-static") } else { format!("{arch}-{os}") };
    println!("cargo:rerun-if-env-changed=VCPKG_ROOT");
    let root = PathBuf::from(env::var("VCPKG_ROOT").expect("set VCPKG_ROOT")).join("installed").join(triplet);
    println!("cargo:rustc-link-search={}", root.join("lib").display());
    for (lib, names) in [("vpx", "^[vV].*"), ("yuv", ".*")] {
        println!("cargo:rustc-link-lib=static={lib}");
        let header = format!("src/bindings/{lib}_ffi.h");
        println!("cargo:rerun-if-changed={header}");
        bindgen::builder()
            .header(&header)
            .allowlist_type(names).allowlist_var(names).allowlist_function(names).rustified_enum(names)
            .trust_clang_mangling(false).layout_tests(false).generate_comments(false)
            .clang_arg(format!("-I{}", root.join("include").display()))
            .generate().unwrap()
            .write_to_file(PathBuf::from(var("OUT_DIR")).join(format!("{lib}_ffi.rs"))).unwrap();
    }
}
