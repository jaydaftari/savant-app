//! Links clang's runtime on macOS. ONNX Runtime's Core ML code asks which macOS version it runs on
//! (`__isPlatformVersionAtLeast`), and that lives in clang's runtime, which Rust doesn't link on its
//! own: release builds, with link-time optimization, fail without it. This runs while building
//! only; Savant itself never starts other programs.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let dir = Command::new("clang")
        .arg("--print-runtime-dir")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|dir| Path::new(dir).join("libclang_rt.osx.a").is_file());
    match dir {
        Some(dir) => {
            println!("cargo:rustc-link-search=native={dir}");
            println!("cargo:rustc-link-lib=static=clang_rt.osx");
        }
        None => println!("cargo:warning=clang's runtime (libclang_rt.osx.a) wasn't found; release builds may not link"),
    }
}
