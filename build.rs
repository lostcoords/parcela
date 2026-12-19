//! Sets PARCELA_VERSION: the Cargo version for a build of its release tag, else the version
//! plus the commit date and hash, like `0.4.0+20261020.4fed620`, and `.dirty` with local edits.
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("src/process/darwin.c")
            .compile("parcela_darwin");
    }
    println!("cargo:rerun-if-changed=src");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("src/machine/darwin.c")
            .file("src/machine/install/macos/sockets.c")
            .compile("parcela_machine_darwin");
        cc::Build::new()
            .file("src/machine/directory.m")
            .flag("-fobjc-arc")
            .compile("parcela_machine_directory");
        println!("cargo:rustc-link-lib=bsm");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=OpenDirectory");
    }
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs/tags");
    println!("cargo:rerun-if-env-changed=GITHUB_REF");
    // Source bundles built on a second machine have no Git metadata.
    println!("cargo:rerun-if-env-changed=PARCELA_BUILD_REVISION");
    let version = env!("CARGO_PKG_VERSION");
    let tag = format!("v{version}");
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
        .is_some_and(|status| !status.is_empty());
    let tagged = std::env::var("GITHUB_REF").ok() == Some(format!("refs/tags/{tag}"))
        || (!dirty
            && git(&["tag", "--points-at", "HEAD"])
                .is_some_and(|tags| tags.lines().any(|line| line == tag)));
    let full = if tagged {
        version.to_owned()
    } else {
        match git(&[
            "log",
            "-1",
            "--format=%cd.%h",
            "--date=format:%Y%m%d",
            "--abbrev=7",
        ]) {
            Some(build) if dirty => format!("{version}+{build}.dirty"),
            Some(build) => format!("{version}+{build}"),
            None => {
                let revision = std::env::var("PARCELA_BUILD_REVISION")
                    .ok()
                    .filter(|value| {
                        value.split_once('.').is_some_and(|(date, hash)| {
                            date.len() == 8
                                && date.bytes().all(|c| c.is_ascii_digit())
                                && (7..=40).contains(&hash.len())
                                && hash.bytes().all(|c| c.is_ascii_hexdigit())
                        })
                    })
                    .unwrap_or_else(|| "unknown".to_owned());
                format!("{version}+{revision}")
            }
        }
    };
    println!("cargo:rustc-env=PARCELA_VERSION={full}");
}
