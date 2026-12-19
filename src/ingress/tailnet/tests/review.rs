use super::*;

const CONTROL: &str = "review.control.example";
const PREVIEWS: &str = "apps.reviews.example";

fn domains(account: Uuid) -> Result<Listener> {
    listener(Naming::Domains(HashMap::from([(
        account,
        "work.team.co.uk".into(),
    )])))
}

#[test]
fn operator_sites_must_be_disjoint_from_the_device_and_every_trusted_zone() -> Result<()> {
    let mut services = listener(Naming::Services)?;
    assert!(services.reviews(CONTROL, Some(PREVIEWS)).is_err());
    let owner = Uuid::new_v4();
    let mut device = domains(owner)?;
    for (control, previews) in [
        (DEVICE, PREVIEWS),
        (CONTROL, "team.ts.net"),
        ("review.ts.net", PREVIEWS),
        (CONTROL, "*.reviews.example"),
        (CONTROL, "preview.localhost"),
        (CONTROL, "review.control.example"),
        (CONTROL, "untrusted.control.example"),
        ("review.foo.co.uk", "app.foo.co.uk"),
        ("review.foo.github.io", "app.foo.github.io"),
        ("review.team.co.uk", PREVIEWS),
        (CONTROL, "pr.team.co.uk"),
        ("co.uk", PREVIEWS),
        (CONTROL, "github.io"),
        ("https://review.control.example", PREVIEWS),
        ("REVIEW.control.example", PREVIEWS),
        ("review.control.example.", PREVIEWS),
        (CONTROL, "127.0.0.1"),
    ] {
        assert!(
            device.reviews(control, Some(previews)).is_err(),
            "{control} {previews}"
        );
    }
    let long = format!(
        "{}.{}.{}.{}.example",
        "a".repeat(60),
        "b".repeat(60),
        "c".repeat(60),
        "d".repeat(60)
    );
    assert!(device.reviews(CONTROL, Some(&long)).is_err());
    let service = device.reviews(CONTROL, Some(PREVIEWS))?;
    assert_eq!(service.control(), CONTROL);
    assert!(device.reviews(CONTROL, Some(PREVIEWS)).is_err());
    for name in [CONTROL, "evil.apps.reviews.example", DEVICE] {
        assert!(
            device
                .reserve(name, owner, Uuid::new_v4(), 32, None)
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn read_only_inbox_has_no_preview_namespace() -> Result<()> {
    let account = Uuid::new_v4();
    let mut device = domains(account)?;
    assert!(device.reviews("review.team.co.uk", None).is_err());
    let inbox = device.reviews(CONTROL, None)?;
    let peer = device.peer("device", 12, NonZeroU64::MIN)?;
    let reviewer = inbox.approve(&peer, account)?;
    assert!(reviewer.active());
    assert!(reviewer.launch(Uuid::new_v4(), Uuid::new_v4()).is_err());
    assert!(reviewer.active());
    Ok(())
}

#[tokio::test]
async fn listener_approval_and_run_id_cannot_be_replayed_or_reassigned() -> Result<()> {
    let account = Uuid::new_v4();
    let mut first = domains(account)?;
    let mut next = domains(account)?;
    let site = first.reviews(CONTROL, Some(PREVIEWS))?;
    let other = next.reviews(CONTROL, Some(PREVIEWS))?;
    let peer = first.peer("device", 12, NonZeroU64::MIN)?;
    let mut restricted = first.peer("only-dashboard", 13, NonZeroU64::MIN)?;
    restricted.control_only();
    assert!(site.approve(&restricted, account).is_err());
    assert!(site.approve(&peer, Uuid::nil()).is_err());
    assert!(other.approve(&peer, account).is_err());
    let reviewer = site.approve(&peer, account)?;
    assert!(reviewer.active());
    assert_eq!(reviewer.account(), account);
    assert_ne!(reviewer.id(), account);
    assert!(site.approve(&peer, Uuid::new_v4()).is_err());
    assert!(site.admit(&peer).is_none(), "accepted before approval");
    let live = first.peer("device", 12, NonZeroU64::MIN)?;
    assert!(site.admit(&live).is_none(), "missing operator coverage");
    let wrong = first.peer("device", 13, NonZeroU64::MIN)?;
    assert!(site.admit(&wrong).is_none());
    let foreign = next.peer("device", 12, NonZeroU64::MIN)?;
    let replacement = other.approve(&foreign, account)?;
    assert_ne!(replacement.id(), reviewer.id());
    let run = Uuid::new_v4();
    let session = Uuid::new_v4();
    let launch = reviewer.launch(run, session)?;
    let host = launch.name();
    assert!(first.edge.routes.entry(&host).is_some());
    assert!(reviewer.launch(run, session).is_err());
    drop(launch);
    assert!(reviewer.launch(run, session).is_err());
    {
        let directory = first.edge.routes.names.read().unwrap();
        assert!(directory.retired.contains(&host) && !directory.entries.contains_key(&host));
    }
    let relaunched = replacement.launch(run, session)?;
    assert_ne!(host, relaunched.name());
    reviewer.revoke();
    reviewer.revoked().await;
    assert!(!reviewer.active());
    assert!(site.approve(&live, account).is_err());
    let rejoined = first.peer("device", 12, NonZeroU64::new(2).unwrap())?;
    let newer = site.approve(&rejoined, account)?;
    assert_ne!(newer.id(), reviewer.id());
    assert!(site.admit(&live).is_none());
    assert!(newer.launch(run, session).is_err());
    drop(first);
    newer.revoked().await;
    assert!(!newer.active() && replacement.active());
    assert!(newer.launch(Uuid::new_v4(), session).is_err());
    Ok(())
}

#[tokio::test]
async fn a_service_reconnect_needs_the_exact_retired_link_and_same_transport() -> Result<()> {
    let account = Uuid::new_v4();
    let mut listener = domains(account)?;
    let site = listener.reviews(CONTROL, Some(PREVIEWS))?;
    let source = listener.peer("mb", 12, NonZeroU64::MIN)?;
    let old = site.approve(&source, account)?;
    assert!(site.reconnect(&source, &old).is_err());
    old.revoke();
    assert!(site.approve(&source, account).is_err());
    let new = listener.peer("mb", 12, NonZeroU64::new(2).unwrap())?;
    let other = listener.peer("mb", 13, NonZeroU64::MIN)?;
    let mut reserved = listener.peer("mb", 12, NonZeroU64::MIN)?;
    reserved.control_only();
    for changed in [&new, &other, &reserved] {
        assert!(site.reconnect(changed, &old).is_err());
    }
    let retry = site.reconnect(&source, &old)?;
    assert_ne!(old.id(), retry.id());
    assert!(!old.active() && retry.active());
    assert_eq!(retry.account(), account);
    retry.revoke();
    assert!(site.reconnect(&source, &old).is_err());
    assert!(site.approve(&source, account).is_err());
    let current = site.approve(&new, account)?;
    current.revoke();
    assert!(site.reconnect(&source, &retry).is_err());
    Ok(())
}
