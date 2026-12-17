//! What a checkout declares in `parcela.yaml`, and its VCS checkouts and data.
pub mod checkout;
pub mod compose;
pub mod config;
pub mod discovery;
pub(crate) mod github;
pub mod review;
pub mod snapshots;
pub mod startup;

/// Every Git operation addresses the chosen checkout, even when a caller
/// (for example a Git hook) exports paths for a different repository.
fn git(root: &std::path::Path) -> std::process::Command {
    let mut command = std::process::Command::new("git");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
    ] {
        command.env_remove(key);
    }
    command
        .args([
            "--no-optional-locks",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-C",
        ])
        .arg(root);
    command
}
