//! Only copy over transport/tsnet/build.rs in a disposable parcelavm source tree.
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    assert_eq!(env::var("HOST").unwrap(), env::var("TARGET").unwrap());
    assert_eq!(env::var("CARGO_CFG_TARGET_OS").unwrap(), "linux");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let module = "../../tests/fixtures/embedded";
    println!("cargo:warning=Building parcelavm with the synthetic SDK");
    println!("cargo:rerun-if-changed={module}");
    let built = Command::new("go")
        .current_dir(module)
        .env("GOENV", "off")
        .env("GOWORK", "off")
        .env("GOTOOLCHAIN", "local")
        .env("GOPROXY", "off")
        .env("GOSUMDB", "off")
        .env("CGO_ENABLED", "1")
        .args([
            "build",
            "-buildmode=c-archive",
            "-trimpath",
            "-buildvcs=false",
            "-mod=readonly",
            "-o",
        ])
        .arg(out.join("libparcela_tsnet.a"))
        .arg(".")
        .status()
        .expect("parcelavm fixture requires Go and a C compiler");
    assert!(built.success(), "could not build the parcelavm fixture");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=parcela_tsnet");
}
