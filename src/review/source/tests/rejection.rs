use super::*;
use std::os::unix::fs::FileExt;

#[test]
fn the_manifest_is_pinned_bounded_and_cannot_select_commands_or_unsafe_roots() -> Result<()> {
    let policy = config(".");
    let bytes = serde_json::to_vec(&policy)?;
    assert!(Manifest::verify(&bytes, &"0".repeat(64)).is_err());
    let large = vec![b' '; 8193];
    assert!(Manifest::verify(&large, &sha256(&large)).is_err());
    for (field, bad) in [
        ("/version", json!(2)),
        ("/repository", json!(0)),
        ("/slug", json!("user/../other")),
        ("/scope", json!("*")),
        ("/recipe", json!("sh -c command")),
        ("/kernel/bytes", json!(0)),
        ("/kernel/bytes", json!((32 << 20) + 1)),
        ("/initrd/bytes", json!((384 << 20) + 1)),
        ("/kernel/sha256", json!("a".repeat(40))),
        ("/root", json!("../app")),
        ("/root", json!("/absolute")),
        ("/root", json!("src//web")),
        ("/root", json!("src/.Git")),
        ("/root", json!("web/.")),
        ("/root", json!("")),
    ] {
        let mut changed = policy.clone();
        *changed.pointer_mut(field).unwrap() = bad;
        let bytes = serde_json::to_vec(&changed)?;
        assert!(
            Manifest::verify(&bytes, &sha256(&bytes)).is_err(),
            "{field}"
        );
    }
    for prefix in [r#""version":1,"#, r#""args":[],"#] {
        let mut altered = bytes.clone();
        altered.splice(1..1, prefix.bytes());
        assert!(Manifest::verify(&altered, &sha256(&altered)).is_err());
    }
    Ok(())
}

#[test]
fn unrelated_or_cancelled_decisions_cannot_even_read_source() -> Result<()> {
    let changes: [fn(&mut Approved); 9] = [
        |a| a.run = Uuid::new_v4(),
        |a| a.confirm_by -= std::time::Duration::from_secs(10),
        |a| a.account = Uuid::new_v4(),
        |a| a.repository += 1,
        |a| a.actor += 1,
        |a| a.pull += 1,
        |a| a.head = BASE.into(),
        |a| a.base = HEAD.into(),
        |a| a.image = "a".repeat(64),
    ];
    for change in changes {
        let mut f = Fixture::with(".", HEAD, change)?;
        assert!(f.stage().is_err());
        assert!(f.objects.requested.is_empty());
        f.slot.cancel()?;
    }
    let mut f = Fixture::new()?;
    f.slot.cancel()?;
    assert!(f.stage().is_err());
    assert!(f.objects.requested.is_empty());
    Ok(())
}

#[test]
fn re_pinning_the_source_scope_or_substituting_an_image_invalidates_consent() -> Result<()> {
    let mut f = Fixture::new()?;
    let bytes = serde_json::to_vec(&config("lib"))?;
    f.manifest = Manifest::verify(&bytes, &sha256(&bytes))?;
    assert!(f.stage().is_err());
    assert!(f.objects.requested.is_empty());

    let mut f = Fixture::new()?;
    f.kernel.write_all_at(b"X", 0)?;
    assert!(f.stage().is_err());
    f.kernel.write_all_at(KERNEL, 0)?;
    f.initrd.set_len(1)?;
    assert!(f.stage().is_err());
    assert!(f.objects.requested.is_empty());
    f.slot.cancel()
}

#[test]
fn every_commit_tree_and_blob_is_checked_and_reader_errors_are_redacted() -> Result<()> {
    let mut f = Fixture::new()?;
    for id in [HEAD, BASE, ROOT, SUB, TEXT, BINARY] {
        f.objects.bodies.get_mut(id).unwrap().push(b'!');
        let error = f.stage().err().context("substituted Git object accepted")?;
        assert_eq!(error.to_string(), "unverified Git object");
        f.objects.bodies.get_mut(id).unwrap().pop();
    }
    f.objects.private = false;
    assert!(f.stage().is_err());
    f.objects.private = true;
    f.objects.repository += 1;
    assert!(f.stage().is_err());
    f.objects.repository -= 1;
    f.objects.bodies.remove(HEAD);
    let error = f.stage().err().context("missing Git object accepted")?;
    assert_eq!(format!("{error:#}"), "private review source unavailable");
    f.slot.cancel()
}

#[test]
fn logout_during_a_read_or_dismissal_after_sealing_prevents_handoff() -> Result<()> {
    let mut f = Fixture::new()?;
    f.objects.interrupt = Some(f.logout.clone());
    assert!(f.stage().is_err());
    assert_eq!(f.objects.requested, [BASE]);
    f.slot.cancel()?;

    let mut f = Fixture::new()?;
    let staged = f.manifest.prepare(
        &mut f.launch,
        &mut f.slot,
        &f.kernel,
        &f.initrd,
        &mut f.objects,
    )?;
    f.dismissed.set(true);
    assert!(staged.before_boot(&f.authority, f.peer).is_err());
    assert!(matches!(
        f.budget.pending()?.unwrap().phase,
        Phase::Reserved
    ));
    f.slot.cancel()?;

    let mut f = Fixture::new()?;
    f.peer = Uuid::new_v4();
    assert!(f.boot().is_err());
    f.slot.cancel()
}

#[test]
fn revocation_after_final_provider_approval_does_not_commit_a_start() -> Result<()> {
    for logout in [true, false] {
        let mut f = Fixture::new()?;
        let staged = f.manifest.prepare(
            &mut f.launch,
            &mut f.slot,
            &f.kernel,
            &f.initrd,
            &mut f.objects,
        )?;
        let approved = staged.before_boot(&f.authority, f.peer)?;
        assert!(approved.decision().boot_remaining().is_some());
        if logout {
            f.logout.revoke();
        } else {
            approved.decision().revocation().revoke();
        }
        assert!(approved.decision().boot_remaining().is_none());
        assert!(approved.start().is_err());
        assert!(matches!(
            f.budget.pending()?.unwrap().phase,
            Phase::Reserved
        ));
        f.slot.cancel()?;
        assert!(f.budget.pending()?.is_none());
    }
    Ok(())
}

// Construct correctly hashed but unsuitable objects. A hash match never
// makes a path, mode, external pointer, or amount of data safe.
fn rejected(mut objects: Synthetic, tree: Vec<u8>) -> Result<String> {
    let root = objects.add(Kind::Tree, tree);
    let head = objects.add(
        Kind::Commit,
        format!("tree {root}\nparent {BASE}\n{AUTHOR}").into_bytes(),
    );
    let mut f = Fixture::with(".", &head, |_| {})?;
    f.objects = objects;
    let error = f.stage().err().context("unsafe export accepted")?;
    f.slot.cancel()?;
    Ok(error.to_string())
}

#[test]
fn links_gitlinks_metadata_and_path_aliases_are_refused() -> Result<()> {
    for (mode, name) in [
        ("120000", "link"),
        ("160000", "module"),
        ("100664", "writeable"),
        ("040000", "bad"),
        ("100644", ".."),
        ("100644", "."),
        ("100644", "/tmp"),
        ("100644", "top/file"),
        ("100644", "a\\b"),
        ("100644", "C:other"),
        ("100644", "trailing."),
        ("100644", "a\nb"),
        ("100644", ".gIT"),
        ("100644", ".jj"),
        ("100644", "git~1"),
        ("100644", ".gitmodules"),
        ("100644", ".lfsconfig"),
        ("100644", ".git-credentials"),
        ("100644", ".ssh"),
        ("100644", ""),
    ] {
        assert_eq!(
            rejected(Synthetic::new(), entry(mode, name, TEXT))?,
            "unsupported review source"
        );
    }
    let file = |name| entry("100644", name, TEXT);
    for bytes in [
        [file("a"), file("a")].concat(),
        [file("A"), file("a")].concat(),
        [file("a"), entry("40000", "a", SUB)].concat(),
        [file("z"), file("a")].concat(),
        file("short")[..15].to_vec(),
    ] {
        assert!(matches!(
            rejected(Synthetic::new(), bytes)?.as_str(),
            "unsupported review source" | "unverified Git object"
        ));
    }
    let mut objects = Synthetic::new();
    let pointer = objects.add(
        Kind::Blob,
        b"version https://git-lfs.github.com/spec/v1\noid sha256:absent\n".to_vec(),
    );
    assert_eq!(
        rejected(objects, entry("100644", "large", &pointer))?,
        "unsupported review source"
    );
    Ok(())
}

#[test]
fn tree_and_blob_limits_count_repeated_objects_and_deep_paths() -> Result<()> {
    let limit = "review source limit exceeded";
    for count in [513, 1025] {
        let tree = (0..count)
            .flat_map(|i| entry("100644", &format!("f{i:04}"), TEXT))
            .collect();
        assert_eq!(rejected(Synthetic::new(), tree)?, limit);
    }
    for (name, count) in [("d".to_owned(), 32), ("d".repeat(255), 5)] {
        let mut objects = Synthetic::new();
        let mut tree = entry("100644", "file", TEXT);
        for _ in 0..count {
            let child = objects.add(Kind::Tree, tree);
            tree = entry("40000", &name, &child);
        }
        assert_eq!(rejected(objects, tree)?, limit);
    }
    for (size, count) in [((2 << 20) + 1, 1), (2 << 20, 9)] {
        let mut objects = Synthetic::new();
        let body = objects.add(Kind::Blob, vec![0x42; size]);
        let tree = (0..count)
            .flat_map(|i| entry("100644", &format!("f{i}"), &body))
            .collect();
        assert_eq!(rejected(objects, tree)?, limit);
    }
    Ok(())
}

#[test]
fn a_valid_object_digest_cannot_hide_an_ambiguous_or_malformed_commit() -> Result<()> {
    for body in [
        format!("tree {ROOT}\ntree {SUB}\n{AUTHOR}"),
        format!("tree {ROOT}\nparent refs/heads/main\n{AUTHOR}"),
        format!("tree {ROOT}\n continuation\n{AUTHOR}"),
        format!("tree {ROOT}\n{AUTHOR}\0"),
        format!("tree {ROOT}\n{AUTHOR}").replace("\n\n", "\n"),
        format!("tree {ROOT}\n{AUTHOR}").replace("committer", "author"),
    ] {
        let id = git::oid(Kind::Commit, body.as_bytes());
        let mut f = Fixture::with(".", &id, |_| {})?;
        f.objects.bodies.insert(id.clone(), body.into_bytes());
        assert!(f.stage().is_err());
        assert_eq!(f.objects.requested, [BASE, &id]);
        f.slot.cancel()?;
    }
    let mut f = Fixture::new()?;
    f.objects
        .bodies
        .insert(BASE.into(), vec![0; (128 << 10) + 1]);
    assert_eq!(
        f.stage().err().context("oversized commit")?.to_string(),
        "review source limit exceeded"
    );
    f.slot.cancel()
}

#[test]
fn signature_headers_and_commit_messages_never_enter_source() -> Result<()> {
    let body =
        format!("tree {ROOT}\n{AUTHOR}").replace("\n\n", "\ngpgsig signature\n body\n end\n\n");
    let head = git::oid(Kind::Commit, body.as_bytes());
    let mut f = Fixture::with(".", &head, |_| {})?;
    f.objects.bodies.insert(head, body.into_bytes());
    verify_descriptor(f.boot()?.source(), BUNDLE)
}
