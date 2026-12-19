use super::*;
use crate::review::{
    authority::{Authority, Browser, Inputs},
    budget::Budget,
    source::{Manifest, records},
};
use hyper::{
    HeaderMap,
    header::{COOKIE, ORIGIN},
};
use std::{fs::Permissions, io::Read, os::unix::fs::PermissionsExt, time::Instant};

const CONTROL: &str = "review.parcela.test";

fn login(authority: &mut Authority<GitHubApp>, peer: Uuid, valid: bool) -> Result<HeaderMap> {
    fn headers(cookie: &str) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        headers.insert(COOKIE, cookie.split_once(';').unwrap().0.parse()?);
        headers.insert(ORIGIN, format!("https://{CONTROL}").parse()?);
        Ok(headers)
    }
    let start = authority.begin(peer)?;
    let (_, query) = start.destination.split_once("&state=").unwrap();
    let (state, challenge) = query.split_once("&code_challenge=").unwrap();
    let challenge = challenge
        .strip_suffix("&code_challenge_method=S256")
        .unwrap();
    let code = if valid { challenge } else { "wrong" };
    let callback = format!("https://{CONTROL}/github/callback?state={state}&code=fixture_{code}");
    let browser = Browser {
        peer,
        headers: &headers(&start.set_cookie)?,
    };
    headers(&authority.callback(browser, &callback)?.set_cookie)
}

#[test]
fn changed_inbox_head_dismissal_and_role_loss_withdraw_authority() -> Result<()> {
    let (policy, app, installation, provider) = provider(CONTROL)?;
    let account = policy.account;
    let mut authority = Authority::new(policy, app)?;
    let peer = Uuid::new_v4();
    assert!(login(&mut authority, peer, false).is_err());
    let browser = Browser {
        peer,
        headers: &login(&mut authority, peer, true)?,
    };
    let inputs = Inputs {
        scope: "offline-v1".into(),
        image: "c".repeat(64),
    };
    let offer = authority.inspect(browser, 42, &inputs)?;
    assert_eq!(offer.details.review_id, 72);
    let (_, launch) = authority.confirm(browser, offer.operation, true, &inputs)?;
    assert!(!launch.revocation().ended());
    provider.change_head();
    let items = installation.bind(&authority)?.inbox(account)?;
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].review.as_deref(),
        Some("https://review.parcela.test/acme/shop/pull/42")
    );
    assert!(launch.revocation().ended());
    let next = authority.inspect(browser, 42, &inputs)?;
    assert_eq!(next.details.review_id, 73);
    assert_ne!(next.details.head, offer.details.head);
    provider.dismiss();
    assert!(
        authority
            .confirm(browser, next.operation, true, &inputs)
            .is_err()
    );
    authority.control_session(browser)?;
    provider.lose_access();
    assert!(authority.inspect(browser, 42, &inputs).is_err());
    assert!(authority.control_session(browser).is_err());
    assert_eq!(provider.counts(), (1, 1));
    Ok(())
}

#[test]
fn export_matches_the_kvm_fixture() -> Result<()> {
    export(false)
}

#[test]
fn cancellation_revokes_the_token_during_a_stalled_read() -> Result<()> {
    export(true)
}

fn export(cancel: bool) -> Result<()> {
    let (policy, app, installation, provider) = provider(CONTROL)?;
    let mut authority = Authority::new(policy, app)?;
    let peer = Uuid::new_v4();
    let browser = Browser {
        peer,
        headers: &login(&mut authority, peer, true)?,
    };

    let mut image = tempfile::tempfile()?;
    image.write_all(b"test")?;
    let digest = |data: &[u8]| repository::hex(&Sha256::digest(data));
    let artifact = json!({"bytes":4,"sha256":digest(b"test")});
    let bytes = serde_json::to_vec(&json!({
        "version":1,"account":Uuid::from_u128(1),"repository":1,"slug":"acme/shop",
        "scope":"signed-offline-fixture-v1","root":"web","recipe":"python-http-v1",
        "kernel":artifact,"initrd":artifact
    }))?;
    let manifest = Manifest::verify(&bytes, &digest(&bytes))?;
    let root = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()?;
    Budget::provision(root.path())?;
    let budget = Budget::open(root.path())?;
    let offer = authority.inspect(browser, 42, manifest.inputs())?;
    let (approved, mut launch) =
        authority.confirm(browser, offer.operation, true, manifest.inputs())?;
    let mut slot = budget.reserve(approved)?.unwrap();
    let installed = installation.bind(&authority)?;
    if cancel {
        let stop = launch.revocation();
        provider.hold_contents(true);
        thread::scope(|scope| {
            let cancel = scope.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(3);
                while !provider.holding() {
                    assert!(Instant::now() < deadline, "no contents read");
                    thread::sleep(Duration::from_millis(5));
                }
                assert_eq!(provider.counts(), (1, 0));
                stop.revoke();
                Instant::now()
            });
            assert!(
                installed
                    .prepare(&manifest, &mut launch, &mut slot, &image, &image)
                    .is_err()
            );
            assert!(cancel.join().unwrap().elapsed() < Duration::from_secs(2));
        });
        assert!(provider.holding());
        assert_eq!(provider.counts(), (1, 1));
        provider.hold_contents(false);
        return slot.cancel();
    }
    let prepared = installed.prepare(&manifest, &mut launch, &mut slot, &image, &image)?;
    assert_eq!(provider.counts(), (1, 1));
    let boot = prepared.before_boot(&authority, peer)?.start()?;
    let mut data = Vec::new();
    boot.source().read_to_end(&mut data)?;
    let files = records(&data, &boot.snapshot().sha256)?;
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].path, "app.py");
    assert_eq!(
        files[0].bytes,
        [b"# synthetic pull 42\n".as_slice(), repository::APP].concat()
    );
    assert_eq!(files[1].path, "data/seed.bin");
    assert_eq!(files[1].bytes, &[0, 255, 42]);
    assert!(files.iter().all(|file| !file.executable));
    Ok(())
}
