//! Check the native examples with the CLI's offline project review.
//! The schema alone cannot enforce all service relationships.
#![cfg(feature = "native")]

use std::{fs, process::Command};

#[test]
fn documented_manifests_pass_offline_review() {
    let pages = [
        ("README", include_str!("../README.md"), 1),
        (
            "tutorial",
            include_str!("../docs/app/views/pages/tutorial.html.md"),
            1,
        ),
        (
            "frameworks",
            include_str!("../docs/app/views/pages/frameworks.html.md"),
            1,
        ),
        (
            "configuration",
            include_str!("../docs/app/views/pages/configuration.html.md"),
            2,
        ),
    ];
    for (page, text, expected) in pages {
        let mut count = 0;
        for block in text.split("\n```yaml\n").skip(1) {
            let (yaml, _) = block.split_once("\n```").expect("closed YAML block");
            if !yaml.lines().any(|line| line == "services:") {
                continue;
            }
            count += 1;
            let root = tempfile::tempdir().unwrap();
            let file = root.path().join("parcela.yaml");
            fs::write(&file, yaml).unwrap();
            let review = Command::new(env!("CARGO_BIN_EXE_parcela"))
                .env_clear()
                .env("HOME", root.path())
                .env("PATH", "/usr/bin:/bin")
                .env("PARCELA_NO_TRUST", "1")
                .current_dir(root.path())
                .args(["--json", "init"])
                .output()
                .unwrap();
            let error = String::from_utf8_lossy(&review.stderr);
            if cfg!(target_os = "macos") && yaml.contains("    compose:") {
                assert!(
                    !review.status.success() && error.contains("require a Linux account"),
                    "{page} #{count}: {error}"
                );
            } else {
                assert!(review.status.success(), "{page} #{count}: {error}");
                let plan: serde_json::Value = serde_json::from_slice(&review.stdout).unwrap();
                assert!(plan.is_object());
            }
            assert_eq!(fs::read_to_string(&file).unwrap(), yaml);
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        }
        assert_eq!(count, expected, "manifest coverage in {page}");
    }
}
