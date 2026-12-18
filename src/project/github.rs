//! Local evidence for an explicit handoff. Never contact a remote or return
//! its raw URL, configuration or diagnostics to a browser.
use super::{discovery, git};
use crate::process;
use std::{path::Path, time::Duration};

pub(crate) fn comparison(source: &Path, branch: &str) -> Result<String, &'static str> {
    let changed = "Check the current Git branch and try again.";
    let current = discovery::git_at(source).ok_or(changed)?;
    if current.branch.as_deref() != Some(branch) {
        return Err(changed);
    }
    let head = current.head.ok_or(changed)?;
    let root = discovery::root(source).ok_or(changed)?;
    let read = |args: &[&str]| {
        let output = process::capture(
            git(root)
                .env_remove("GIT_CONFIG")
                .env("GIT_NO_LAZY_FETCH", "1")
                .env("GIT_ALLOW_PROTOCOL", "")
                .args(args),
            Duration::from_secs(2),
            8192,
        )
        .ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8(output.stdout).ok()
    };
    let origin = read(&[
        "config",
        "--local",
        "--no-includes",
        "--null",
        "--get-all",
        "remote.origin.url",
    ]);
    let repo = origin
        .as_deref()
        .and_then(|values| values.strip_suffix('\0'))
        .and_then(repository)
        .ok_or("Use a single github.com origin with SSH or HTTPS and no embedded credentials.")?;
    let reference = format!("refs/remotes/origin/{branch}");
    let remote = read(&["show-ref", "--verify", "--hash", &reference]);
    if remote.as_deref().map(str::trim_end) != Some(&head) {
        return Err(
            "The local origin tracking ref is missing or differs from HEAD. Check the branch before comparing.",
        );
    }
    Ok(repo.to_owned())
}

fn repository(origin: &str) -> Option<&str> {
    let path = [
        "git@github.com:",
        "ssh://git@github.com/",
        "https://github.com/",
    ]
    .iter()
    .find_map(|prefix| origin.strip_prefix(prefix))?
    .trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    valid_slug(path).then_some(path)
}

pub(crate) fn valid_slug(path: &str) -> bool {
    let Some((owner, repo)) = path.split_once('/') else {
        return false;
    };
    let valid = |part: &str| {
        !part.is_empty()
            && !matches!(part, "." | "..")
            && part
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'.' | b'_' | b'-'))
    };
    valid(owner) && valid(repo)
}

#[cfg(test)]
mod tests {
    use super::repository;

    #[test]
    fn requires_the_checked_out_commit_to_match_its_origin_tracking_ref() {
        use std::process::Command;
        let root = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let result = Command::new("git")
                .current_dir(root.path())
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("HOME", root.path())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args([
                    "-c",
                    "user.name=Example",
                    "-c",
                    "user.email=demo@example.invalid",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success());
        };
        let source = root.path().join("apps/site");
        std::fs::create_dir_all(&source).unwrap();
        let compare = || super::comparison(&source, "feature/draft");
        git(&["init", "-b", "feature/draft"]);
        git(&[
            "remote",
            "add",
            "origin",
            "git@github.com:example/review.git",
        ]);
        assert!(compare().is_err());
        git(&["commit", "--allow-empty", "-m", "first"]);
        assert!(compare().is_err());
        git(&["update-ref", "refs/remotes/origin/feature/draft", "HEAD"]);
        assert_eq!(compare().unwrap(), "example/review");
        #[cfg(unix)]
        {
            let links = tempfile::tempdir().unwrap();
            let alias = links.path().join("checkout");
            std::os::unix::fs::symlink(root.path(), &alias).unwrap();
            assert_eq!(
                super::comparison(&alias.join("apps/site"), "feature/draft").unwrap(),
                "example/review"
            );
        }
        assert!(super::comparison(&source, "another").is_err());
        git(&[
            "config",
            "--add",
            "remote.origin.url",
            "https://secret@github.com/example/review",
        ]);
        assert!(!compare().unwrap_err().contains("secret"));
        git(&["config", "--unset-all", "remote.origin.url", "secret"]);
        git(&["commit", "--allow-empty", "-m", "second"]);
        assert!(compare().is_err());
        git(&["checkout", "--detach", "HEAD~"]);
        assert!(compare().is_err());
    }

    #[test]
    fn only_allow_github_repository_paths() {
        for origin in [
            "https://github.com/Org/app.git",
            "git@github.com:Org/app",
            "ssh://git@github.com/Org/app.git/",
        ] {
            assert_eq!(repository(origin), Some("Org/app"));
        }
        for origin in [
            "https://github.com.attacker.test/org/repo",
            "https://github.com@attacker.test/org/repo",
            "https://token@github.com/org/repo",
            "git@github.com:org/..",
            "https://github.com/../repo",
            "https://github.com/org/repo/path",
            "https://github.com/o/r?token=x",
            "https://github.com/o/name%2fother",
            "https://github.com/o/r\0other",
            "ssh://git@github.com/o/r#private",
            "file:///tmp/o/r",
        ] {
            assert_eq!(repository(origin), None);
        }
    }
}
