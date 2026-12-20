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
    assert!(WorktreeRemoval::review(&main).is_err());
    let linked = sibling(&repo)?;
    let detached = WorktreeRemoval::review(&linked)?;
    assert_eq!(detached.root, repo.destination("review"));
    assert_eq!(detached.branch, None);
    assert_eq!(
        detached.commit,
        repo.run("git", &["rev-parse", "HEAD"]).trim()
    );
    run(&repo, &["switch", "-c", "keep-branch"]);
    // Same commit, different branch than the owner approved.
    assert!(detached.remove(&linked).is_err());
    let attached = WorktreeRemoval::review(&linked)?;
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
    WorktreeRemoval::review(&new)?.remove(&new)?;
    assert!(!detached.root.exists());
    Ok(())
}

#[test]
fn rechecks_tracked_untracked_ignored_and_invisible_changes_before_removal() -> Result<()> {
    let repo = Repo::new(false);
    let linked = sibling(&repo)?;
    let plan = WorktreeRemoval::review(&linked)?;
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
    let plan = WorktreeRemoval::review(&linked)?;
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
    let plan = WorktreeRemoval::review(&linked)?;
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
    let error = WorktreeRemoval::review(&linked).unwrap_err();
    assert!(error.to_string().contains("branch or tag"), "{error}");
    run(&repo, &["tag", "kept"]);
    assert!(plan.remove(&linked).is_err());
    let saved = WorktreeRemoval::review(&linked)?;
    saved.remove(&linked)?;
    assert_eq!(repo.run("git", &["rev-parse", "kept"]).trim(), saved.commit);
    Ok(())
}

#[test]
fn does_not_run_checkout_filters_and_rejects_submodules() -> Result<()> {
    let repo = Repo::new(false);
    let linked = sibling(&repo)?;
    let plan = WorktreeRemoval::review(&linked)?;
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
    let error = WorktreeRemoval::review(&linked).unwrap_err();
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
    assert!(WorktreeRemoval::review(&linked).is_err());
    fs::remove_file(nested.join("config"))?;
    fs::remove_dir(nested)?;
    let worktree = repo.root.join(".git/worktrees/mono-review");
    let lock = worktree.join("index.lock");
    fs::write(&lock, "editing")?;
    assert!(WorktreeRemoval::review(&linked).is_err());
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
            WorktreeRemoval::review(&linked).is_err(),
            "accepted {}",
            path.display()
        );
        mode(path, old)?;
    }
    WorktreeRemoval::review(&linked)?;
    Ok(())
}

#[test]
fn preserves_commits_only_reachable_from_the_linked_head_reflog() -> Result<()> {
    let repo = Repo::new(false);
    let linked = sibling(&repo)?;
    let plan = WorktreeRemoval::review(&linked)?;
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
    WorktreeRemoval::review(&linked)?;
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn repository_settings_cannot_hide_case_collisions_or_executable_changes() -> Result<()> {
    let repo = Repo::new(false);
    let linked = sibling(&repo)?;
    let plan = WorktreeRemoval::review(&linked)?;
    let file = linked.source.join("src/readme");
    repo.run("git", &["config", "core.ignorecase", "true"]);
    let other = linked.source.join("src/README");
    fs::write(&other, "hidden")?;
    assert!(WorktreeRemoval::review(&linked).is_err());
    assert_eq!(fs::read_to_string(&other)?, "hidden");
    fs::remove_file(other)?;
    repo.run("git", &["config", "core.filemode", "false"]);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
    assert!(plan.remove(&linked).is_err());
    assert!(file.exists());
    Ok(())
}

#[test]
fn git_refuses_to_delete_the_last_readable_copy_of_a_blob() -> Result<()> {
    let repo = Repo::new(false);
    let linked = sibling(&repo)?;
    let plan = WorktreeRemoval::review(&linked)?;
    let id = repo.run("git", &["rev-parse", "HEAD:apps/web/src/readme"]);
    let id = id.trim();
    let object = repo.root.join(".git/objects").join(&id[..2]).join(&id[2..]);
    // A readable object with a different body cannot recover these bytes.
    let other = repo.run("git", &["rev-parse", "HEAD:.gitattributes"]);
    let other = other.trim();
    fs::remove_file(&object)?;
    fs::copy(
        repo.root
            .join(".git/objects")
            .join(&other[..2])
            .join(&other[2..]),
        &object,
    )?;
    assert!(plan.remove(&linked).is_err());
    fs::remove_file(object)?;
    assert!(plan.remove(&linked).is_err());
    assert_eq!(
        fs::read_to_string(linked.source.join("src/readme"))?,
        "original"
    );
    Ok(())
}

#[test]
fn git_clean_line_endings_can_still_contain_unrecorded_bytes() -> Result<()> {
    let repo = Repo::new(false);
    fs::write(repo.root.join(".gitattributes"), "note text eol=lf\n")?;
    fs::write(repo.root.join("note"), "original\n")?;
    repo.run("git", &["add", "."]);
    repo.commit("text");
    let linked = sibling(&repo)?;
    let plan = WorktreeRemoval::review(&linked)?;
    let note = plan.root.join("note");
    fs::write(&note, "original\r\n")?;
    assert!(run(&repo, &["diff", "--name-only"]).is_empty());
    assert!(plan.remove(&linked).is_err());
    assert_eq!(fs::read(&note)?, b"original\r\n");
    Ok(())
}

#[test]
fn protects_commits_reachable_only_from_the_linked_reset_or_fetch_metadata() -> Result<()> {
    for reference in ["ORIG_HEAD", "FETCH_HEAD"] {
        let repo = Repo::new(false);
        let linked = sibling(&repo)?;
        let plan = WorktreeRemoval::review(&linked)?;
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
        let oid = oid.trim();
        run(&repo, &["reset", "--hard", &plan.commit]);
        run(&repo, &["reflog", "expire", "--expire=all", "HEAD"]);
        if reference == "FETCH_HEAD" {
            let git = PathBuf::from(run(&repo, &["rev-parse", "--absolute-git-dir"]).trim());
            fs::remove_file(git.join("ORIG_HEAD"))?;
            fs::write(
                git.join("FETCH_HEAD"),
                format!("{oid}\t\tbranch 'pending'\n"),
            )?;
        }
        assert!(plan.remove(&linked).is_err(), "{reference}");
        run(&repo, &["branch", "saved", oid]);
        WorktreeRemoval::review(&linked)?.remove(&linked)?;
    }
    Ok(())
}

#[test]
fn compares_multi_megabyte_worktree_and_names_the_size_limit() -> Result<()> {
    let repo = Repo::new(false);
    fs::write(repo.root.join("asset.bin"), vec![0x42; 5 * 1024 * 1024])?;
    repo.run("git", &["add", "."]);
    repo.commit("asset");
    let linked = sibling(&repo)?;
    let plan = WorktreeRemoval::review(&linked)?;
    let file = plan.root.join("asset.bin");
    fs::OpenOptions::new()
        .write(true)
        .open(&file)?
        .set_len(64 * 1024 * 1024 + 1)?;
    let error = WorktreeRemoval::review(&linked).unwrap_err();
    assert!(error.to_string().contains("64 MiB"), "{error}");
    assert!(file.is_file());
    Ok(())
}

fn jj_linked(repo: &Repo) -> Result<Checkout> {
    fs::write(repo.root.join(".gitignore"), "private/\n")?;
    symlink("readme", repo.project.join("src/link"))?;
    let run = repo.root.join("run");
    fs::write(&run, "fixture")?;
    fs::set_permissions(run, fs::Permissions::from_mode(0o755))?;
    repo.run("jj", &["describe", "-m", "fixture"]);
    let root = repo.destination("task");
    repo.run(
        "jj",
        &[
            "workspace",
            "add",
            "--no-colocate",
            "--sparse-patterns",
            "full",
            "--revision",
            "@",
            "--name",
            "task",
            "--",
            root.to_str().unwrap(),
        ],
    );
    Ok(Sibling::prepare(&root.join("apps/web"), None, None, None)?.checkout)
}

#[test]
fn jj_removes_only_the_clean_linked_target_and_preserves_main_edits() -> Result<()> {
    let repo = Repo::new(true);
    let main = Sibling::prepare(&repo.project, None, None, None)?.checkout;
    assert!(WorktreeRemoval::review(&main).is_err());
    let linked = jj_linked(&repo)?;
    let revision = |rev| {
        repo.run(
            "jj",
            &[
                "--ignore-working-copy",
                "log",
                "--no-graph",
                "-r",
                rev,
                "-T",
                "self.commit_id()",
            ],
        )
    };
    let parent = revision("@");
    let current = revision("task@");
    let main_state = repo.root.join(".jj/working_copy/checkout");
    let before = fs::read(&main_state)?;
    fs::write(repo.project.join("src/readme"), "unsaved")?;
    fs::write(repo.root.join("untracked"), "important")?;
    let id = repo.root.join(".jj/repo/config-id");
    fs::write(&id, "0123456789abcdef0123")?;
    let plan = WorktreeRemoval::review(&linked)?;
    assert_eq!(plan.jj_workspace.as_deref(), Some("task"));
    assert_eq!(plan.commit, current);
    assert_eq!(plan.branch, None);
    assert_eq!(plan.root, repo.destination("task"));
    plan.remove(&linked)?;
    assert!(!plan.root.exists());
    assert_eq!(fs::read_to_string(&id)?, "0123456789abcdef0123");
    fs::remove_file(id)?;
    assert_eq!(revision("@"), parent);
    assert_eq!(fs::read(&main_state)?, before);
    assert_eq!(fs::read(repo.project.join("src/readme"))?, b"unsaved");
    assert_eq!(fs::read(repo.root.join("untracked"))?, b"important");
    Ok(())
}

#[test]
fn jj_never_snapshots_or_deletes_dirty_files_even_when_ignored() -> Result<()> {
    let repo = Repo::new(true);
    let linked = jj_linked(&repo)?;
    let plan = WorktreeRemoval::review(&linked)?;
    let op = || {
        repo.run(
            "jj",
            &[
                "--ignore-working-copy",
                "op",
                "log",
                "--limit=1",
                "--no-graph",
                "-T",
                "self.id()",
            ],
        )
    };
    let original = op();
    let refused = || {
        assert!(plan.remove(&linked).is_err());
        assert!(linked.source.exists());
        assert_eq!(op(), original);
    };
    let file = linked.source.join("src/readme");
    let modified = file.metadata()?.modified()?;
    fs::write(&file, "new text")?; // Same length and mtime as "original".
    fs::File::open(&file)?.set_modified(modified)?;
    refused();
    assert_eq!(fs::read(&file)?, b"new text");
    fs::remove_file(&file)?;
    refused();
    fs::write(&file, "original")?;
    let run = plan.root.join("run");
    fs::set_permissions(&run, fs::Permissions::from_mode(0o644))?;
    refused();
    fs::set_permissions(&run, fs::Permissions::from_mode(0o755))?;
    let link = linked.source.join("src/link");
    fs::remove_file(&link)?;
    symlink("secret", &link)?;
    refused();
    fs::remove_file(&link)?;
    symlink("readme", &link)?;
    for path in ["untracked", "private/token"] {
        let extra = plan.root.join(path);
        fs::create_dir_all(extra.parent().unwrap())?;
        fs::write(&extra, "do not lose")?;
        refused();
        assert_eq!(fs::read(&extra)?, b"do not lose");
        fs::remove_file(extra)?;
    }
    refused(); // Empty ignored directory.
    fs::remove_dir(plan.root.join("private"))?;
    assert_eq!(WorktreeRemoval::review(&linked)?, plan);
    Ok(())
}

#[test]
fn jj_refuses_changed_revisions_and_non_disposable_commits() -> Result<()> {
    let repo = Repo::new(true);
    let linked = jj_linked(&repo)?;
    let plan = WorktreeRemoval::review(&linked)?;
    let root = plan.root.to_str().unwrap();
    repo.run("jj", &["-R", root, "new"]);
    assert!(plan.remove(&linked).is_err());
    assert_ne!(WorktreeRemoval::review(&linked)?.commit, plan.commit);
    repo.run(
        "jj",
        &["-R", root, "describe", "-m", "preserve my empty commit"],
    );
    assert!(WorktreeRemoval::review(&linked).is_err());
    fs::write(linked.source.join("src/readme"), "recorded")?;
    repo.run("jj", &["-R", root, "describe", "-m", ""]);
    assert!(WorktreeRemoval::review(&linked).is_err());
    assert_eq!(fs::read(linked.source.join("src/readme"))?, b"recorded");
    Ok(())
}

#[test]
fn jj_rejects_colocated_targets_locks_and_extra_metadata() -> Result<()> {
    let repo = Repo::new(true);
    let linked = jj_linked(&repo)?;
    let plan = WorktreeRemoval::review(&linked)?;
    for path in [
        plan.root.join(".git"),
        plan.root.join(".jj/working_copy/working_copy.lock"),
        plan.root.join(".jj/important"),
        linked.source.join("src/.git"),
        linked.source.join("src/.jj"),
        repo.root.join(".jj/repo/op_heads/lock"),
        repo.root.join(".jj/repo/workspace_store/index.lock"),
        repo.root.join(".jj/repo/config.toml"),
    ] {
        fs::write(&path, "preserve")?;
        assert!(plan.remove(&linked).is_err(), "{}", path.display());
        assert_eq!(fs::read(&path)?, b"preserve");
        fs::remove_file(path)?;
    }
    let admin = plan.root.join(".jj/working_copy");
    let mode = admin.metadata()?.permissions();
    fs::set_permissions(&admin, fs::Permissions::from_mode(0o777))?;
    assert!(plan.remove(&linked).is_err());
    fs::set_permissions(&admin, mode)?;
    let shared = repo.root.join(".jj/repo/workspace_store");
    let mode = shared.metadata()?.permissions();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o777))?;
    assert!(plan.remove(&linked).is_err());
    fs::set_permissions(&shared, mode)?;
    assert_eq!(WorktreeRemoval::review(&linked)?, plan);

    let other = repo.destination("colocated");
    repo.run(
        "jj",
        &[
            "workspace",
            "add",
            "--colocate",
            "--revision",
            "@",
            "--name",
            "colocated",
            "--",
            other.to_str().unwrap(),
        ],
    );
    let colocated = Sibling::prepare(&other.join("apps/web"), None, None, None)?.checkout;
    assert!(other.join(".git").exists());
    assert!(WorktreeRemoval::review(&colocated).is_err());
    assert!(other.join(".git").exists());
    assert!(plan.root.exists());
    Ok(())
}

#[test]
fn jj_keeps_the_last_copy_when_a_recorded_blob_is_missing() -> Result<()> {
    let repo = Repo::new(true);
    let linked = jj_linked(&repo)?;
    let plan = WorktreeRemoval::review(&linked)?;
    let path = linked.source.join("src/readme");
    let id = repo.run(
        "jj",
        &[
            "-R",
            plan.root.to_str().unwrap(),
            "--ignore-working-copy",
            "file",
            "list",
            "-r",
            "@",
            "-T",
            "self.normal_value()",
            "--",
            path.to_str().unwrap(),
        ],
    );
    assert_eq!(id.len(), 40);
    assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
    fs::remove_file(repo.root.join(".git/objects").join(&id[..2]).join(&id[2..]))?;
    assert!(plan.remove(&linked).is_err());
    assert_eq!(fs::read(path)?, b"original");
    Ok(())
}

#[test]
fn jj_supports_an_internal_git_store_and_refuses_swapped_working_copy_metadata() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?.join("mono");
    let project = root.join("apps/web");
    let repo = Repo {
        _tmp: tmp,
        root,
        project,
    };
    fs::create_dir_all(repo.project.join("src"))?;
    repo.run("jj", &["git", "init", "--no-colocate"]);
    init(&repo.project, write("touch service-ran"))?;
    fs::write(repo.project.join("src/readme"), "original")?;
    let linked = jj_linked(&repo)?;
    let plan = WorktreeRemoval::review(&linked)?;
    assert!(!repo.root.join(".git").exists());
    let state = plan.root.join(".jj/working_copy/checkout");
    let before = fs::read(&state)?;
    fs::copy(repo.root.join(".jj/working_copy/checkout"), &state)?;
    assert!(plan.remove(&linked).is_err());
    assert!(linked.source.exists());
    fs::write(&state, before)?;
    plan.remove(&linked)?;
    assert!(!plan.root.exists());
    assert!(repo.project.join("parcela.yaml").is_file());
    Ok(())
}
