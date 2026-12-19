//! Packaging experiment. No host daemon or runtime tool invocation.
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let host = env::var("HOST").unwrap();
    let target = env::var("TARGET").unwrap();
    assert_eq!(
        target, host,
        "build the tsnet archive on the target platform"
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for name in ["build.tags", "go.sum", "go.mod"] {
        println!("cargo:rerun-if-changed={name}");
    }
    for f in std::fs::read_dir(".").unwrap() {
        let name = f.unwrap().file_name();
        if name.to_string_lossy().ends_with(".go") {
            println!("cargo:rerun-if-changed={}", name.to_string_lossy());
        }
    }
    let built = Command::new("go")
        .env("GOTOOLCHAIN", "local")
        .env("GOWORK", "off")
        .env("CGO_ENABLED", "1")
        .args([
            "build",
            "-buildmode=c-archive",
            "-trimpath",
            "-buildvcs=false",
            "-mod=readonly",
            "-tags",
            include_str!("build.tags").trim(),
            "-o",
        ])
        .arg(out.join("libparcela_tsnet.a"))
        .arg(".")
        .status()
        .expect("the transport build requires Go 1.27.5 or later and a C compiler");
    assert!(built.success(), "could not build the tsnet archive");
    println!("cargo:rustc-link-search=native={}", out.display());
    // The synthetic Go test owns the process and exports the real ABI. Do
    // not pack a second copy of its Go runtime into the Rust test archive.
    if cfg!(feature = "synthetic-edge") {
        println!("cargo:rustc-link-lib=static:-bundle=parcela_tsnet");
    } else {
        println!("cargo:rustc-link-lib=static=parcela_tsnet");
    }
    if target.ends_with("-apple-darwin") {
        for framework in ["CoreFoundation", "Security", "SystemConfiguration"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
