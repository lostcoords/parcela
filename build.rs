fn main() {
    println!("cargo:rerun-if-changed=src");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("src/process/darwin.c")
            .file("src/machine/trust/apple.c")
            .file("src/machine/darwin.c")
            .file("src/machine/install/macos/sockets.c")
            .compile("parcela_machine_darwin");
        cc::Build::new()
            .file("src/machine/directory.m")
            .flag("-fobjc-arc")
            .compile("parcela_machine_directory");
        println!("cargo:rustc-link-lib=bsm");
        println!("cargo:rustc-link-lib=framework=Security");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=OpenDirectory");
    }
}
