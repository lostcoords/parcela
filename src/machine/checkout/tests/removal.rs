use super::*;

fn sibling(repo: &Repo) -> Result<Checkout> {
    Ok(create(
        &repo.project,
        Create {
            name: "review".into(),
        },
        &[],
        None,
    )?
    .sibling
    .checkout)
}

fn run(repo: &Repo, args: &[&str]) -> String {
    let root = repo.destination("review");
    let mut all = vec!["-C", root.to_str().unwrap()];
    all.extend(args);
    repo.run("git", &all)
}

#[test]
fn clean_linked_git_only_never_removes_main_or_a_branch() -> Result<()> {
    let repo = Repo::new(false);
    let main = Sibling::prepare(&repo.project, None, None, None)?.checkout;
    assert!(GitRemoval::review(&main).is_err());
    let linked = sibling(&repo)?;
    let detached = GitRemoval::review(&linked)?;
    assert_eq!(detached.root, repo.destination("review"));
    assert_eq!(detached.branch, None);
    assert_eq!(
        detached.commit,
        repo.run("git", &["rev-parse", "HEAD"]).trim()
    );
    run(&repo, &["switch", "-c", "keep-branch"]);
    // Same commit, different branch than the owner approved.
    assert!(detached.remove(&linked).is_err());
    let attached = GitRemoval::review(&linked)?;
    assert_eq!(attached.branch.as_deref(), Some("keep-branch"));
    attached.remove(&linked)?;
    assert!(!attached.root.exists());
    assert!(main.source.join("parcela.yaml").is_file());
    assert_eq!(
        repo.run("git", &["rev-parse", "keep-branch"]).trim(),
        attached.commit
    );
    assert_eq!(
        repo.run("git", &["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        1
    );
    // A fresh checkout at the same path and commit is a separate registration.
    let new = sibling(&repo)?;
    assert!(detached.remove(&new).is_err());
    assert!(detached.remove(&linked).is_err());
    GitRemoval::review(&new)?.remove(&new)?;
    assert!(!detached.root.exists());
    Ok(())
}

#[test]
fn rechecks_tracked_untracked_ignored_and_invisible_changes_before_removal() -> Result<()> {
    let repo = Repo::new(false);
    let linked = sibling(&repo)?;
    let plan = GitRemoval::review(&linked)?;
    let root = &plan.root;
    let extra = root.join("private-notes");
    fs::write(&extra, "stay")?;
    assert!(plan.remove(&linked).is_err());
    fs::write(repo.root.join(".git/info/exclude"), "private-notes\n")?;
    let error = plan.remove(&linked).unwrap_err().to_string();
    assert!(
        error.contains("ignored") && !error.contains("private-notes"),
        "{error}"
    );
    assert_eq!(fs::read_to_string(&extra)?, "stay");
    fs::remove_file(extra)?;
    let tracked = "apps/web/src/readme";
    fs::write(root.join(tracked), "edited")?;
    assert!(plan.remove(&linked).is_err());
    run(&repo, &["update-index", "--assume-unchanged", tracked]);
    assert!(plan.remove(&linked).is_err());
    run(&repo, &["update-index", "--no-assume-unchanged", tracked]);
    run(&repo, &["update-index", "--skip-worktree", tracked]);
    assert!(plan.remove(&linked).is_err());
    run(&repo, &["update-index", "--no-skip-worktree", tracked]);
    run(&repo, &["add", tracked]);
    assert!(plan.remove(&linked).is_err());
    assert_eq!(fs::read_to_string(root.join(tracked))?, "edited");
    Ok(())
}

#[test]
fn refuses_locked_replaced_or_linked_to_a_different_repository() -> Result<()> {
    let repo = Repo::new(false);
    let linked = sibling(&repo)?;
    let plan = GitRemoval::review(&linked)?;
    let root = &plan.root;
    repo.run("git", &["worktree", "lock", root.to_str().unwrap()]);
    assert!(plan.remove(&linked).is_err());
    repo.run("git", &["worktree", "unlock", root.to_str().unwrap()]);
    let marker = root.join(".git");
    let original = fs::read(&marker)?;
    fs::remove_file(&marker)?;
    symlink(repo.root.join(".git"), &marker)?;
    assert!(plan.remove(&linked).is_err());
    fs::remove_file(&marker)?;
    fs::write(&marker, original)?;
    fs::create_dir(root.join(".jj"))?;
    assert!(plan.remove(&linked).is_err());
    fs::remove_dir(root.join(".jj"))?;
    fs::rename(root, root.with_extension("before"))?;
    symlink(&repo.root, root)?;
    assert!(plan.remove(&linked).is_err());
    assert!(root.is_symlink() && repo.project.join("parcela.yaml").is_file());
    Ok(())
}

#[test]
fn requires_a_reference_for_detached_commits_and_refuses_stale_revision() -> Result<()> {
    let repo = Repo::new(false);
    let linked = sibling(&repo)?;
    let plan = GitRemoval::review(&linked)?;
    run(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "save",
        ],
    );
    let error = GitRemoval::review(&linked).unwrap_err();
    assert!(error.to_string().contains("branch or tag"), "{error}");
    run(&repo, &["tag", "kept"]);
    assert!(plan.remove(&linked).is_err());
    let saved = GitRemoval::review(&linked)?;
    saved.remove(&linked)?;
    assert_eq!(repo.run("git", &["rev-parse", "kept"]).trim(), saved.commit);
    Ok(())
}

#[test]
fn does_not_run_checkout_filters_and_rejects_submodules() -> Result<()> {
    let repo = Repo::new(false);
    let linked = sibling(&repo)?;
    let plan = GitRemoval::review(&linked)?;
    let tracked = plan.root.join("apps/web/src/readme");
    fs::write(&tracked, "edited")?;
    repo.run(
        "git",
        &[
            "config",
            "filter.fixture.clean",
            "touch callback-ran && cat",
        ],
    );
    assert!(plan.remove(&linked).is_err());
    assert!(!plan.root.join("callback-ran").exists());
    repo.run("git", &["config", "--unset", "filter.fixture.clean"]);
    fs::write(&tracked, "original")?;
    run(
        &repo,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},nested", plan.commit),
        ],
    );
    run(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "nested",
        ],
    );
    run(&repo, &["tag", "submodules"]);
    let error = GitRemoval::review(&linked).unwrap_err();
    assert!(error.to_string().contains("clean, unlocked"), "{error}");
    Ok(())
}

#[test]
fn protects_nested_metadata_and_other_writers_even_when_git_reports_clean() -> Result<()> {
    let repo = Repo::new(false);
    let linked = sibling(&repo)?;
    let root = repo.destination("review");
    let nested = root.join("apps/.git");
    fs::create_dir(&nested)?;
    fs::write(nested.join("config"), "must stay")?;
    assert!(GitRemoval::review(&linked).is_err());
    fs::remove_file(nested.join("config"))?;
    fs::remove_dir(nested)?;
    let worktree = repo.root.join(".git/worktrees/mono-review");
    let lock = worktree.join("index.lock");
    fs::write(&lock, "editing")?;
    assert!(GitRemoval::review(&linked).is_err());
    fs::remove_file(lock)?;
    let mode = |dir: &Path, bits| fs::set_permissions(dir, fs::Permissions::from_mode(bits));
    for path in [
        repo._tmp.path(),
        &root.join("apps"),
        &worktree,
        &repo.root.join(".git"),
    ] {
        let old = fs::metadata(path)?.permissions().mode();
        mode(path, 0o775)?;
        assert!(
            GitRemoval::review(&linked).is_err(),
            "accepted {}",
            path.display()
        );
        mode(path, old)?;
    }
    GitRemoval::review(&linked)?;
    Ok(())
}

#[test]
fn preserves_commits_only_reachable_from_the_linked_head_reflog() -> Result<()> {
    let repo = Repo::new(false);
    let linked = sibling(&repo)?;
    let plan = GitRemoval::review(&linked)?;
    run(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "save",
        ],
    );
    let oid = run(&repo, &["rev-parse", "HEAD"]);
    run(&repo, &["switch", "--detach", &plan.commit]);
    let error = plan.remove(&linked).unwrap_err();
    assert!(error.to_string().contains("branch or tag"), "{error}");
    run(&repo, &["branch", "safe", oid.trim()]);
    GitRemoval::review(&linked)?;
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn repository_settings_cannot_hide_case_collisions_or_executable_changes() -> Result<()> {
    let repo = Repo::new(false);
    let linked = sibling(&repo)?;
    let plan = GitRemoval::review(&linked)?;
    let file = linked.source.join("src/readme");
    repo.run("git", &["config", "core.ignorecase", "true"]);
    let other = linked.source.join("src/README");
    fs::write(&other, "hidden")?;
    assert!(GitRemoval::review(&linked).is_err());
    assert_eq!(fs::read_to_string(&other)?, "hidden");
    fs::remove_file(other)?;
    repo.run("git", &["config", "core.filemode", "false"]);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
    assert!(plan.remove(&linked).is_err());
    assert!(file.exists());
    Ok(())
}
