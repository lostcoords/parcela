use super::*;

const HOST: &str = "parcela-zzzzzzzzzzzzzzzz.tailfixture.ts.net";
const NET: &str = "test-network";

const EPOCH: Uuid = Uuid::from_u128(7);
fn agent() -> (Agent, Channel) {
    let mut a = Agent::new(
        Scope::new(Uuid::new_v4(), Uuid::new_v4(), NET, HOST).unwrap(),
        [],
    )
    .unwrap();
    let channel = a.attach(EPOCH).unwrap();
    (a, channel)
}

fn peer() -> Peer {
    Peer::verified(EPOCH, NET, "stable-node", 17, 9).unwrap()
}

fn token<T>(challenge: &Challenge<T>) -> &[u8] {
    challenge
        .set_cookie
        .split_once('=')
        .unwrap()
        .1
        .split_once(';')
        .unwrap()
        .0
        .as_bytes()
}

#[test]
fn only_the_actual_device_origin_and_identified_private_peer() {
    for host in [
        "",
        "localhost",
        "a.b.invalid",
        "alice.ts.net",
        "a.b.c.ts.net",
        "a.b.ts.net.",
        "a.b.ts.net:443",
        "a.b.ts.net/path",
        "a.b.ts.net#f",
        "A.b.ts.net",
        "a.*.ts.net",
        "a-.b.ts.net",
        "a@a.b.ts.net",
    ] {
        assert!(Scope::new(Uuid::new_v4(), Uuid::new_v4(), NET, host).is_err());
    }
    assert!(Scope::new(Uuid::nil(), Uuid::new_v4(), NET, HOST).is_err());
    assert!(Peer::verified(Uuid::nil(), NET, "node", 17, 1).is_err());
    for (net, node, user, epoch) in [
        ("", "n", 1, 1),
        ("net", "node/node", 1, 1),
        ("net", "n", 0, 1),
        ("net", "n", 1, 0),
    ] {
        assert!(Peer::verified(EPOCH, net, node, user, epoch).is_err())
    }
    let (a, _edge) = agent();
    assert_eq!(
        a.verifier.get_allowed_origins(),
        &[Url::parse(&format!("https://{HOST}")).unwrap()]
    );
    let origin = a.origin;
    assert!(
        exact_client(
            serde_json::json!({"origin":origin,"crossOrigin":false})
                .to_string()
                .as_bytes(),
            &origin
        )
        .is_ok()
    );
    for invalid in [
        serde_json::json!({"origin":origin,"topOrigin":origin}),
        serde_json::json!({"origin":origin,"crossOrigin":true}),
        serde_json::json!({"origin":format!("{origin}:1443")}),
        serde_json::json!({"origin":format!("{origin}/")}),
    ] {
        assert!(exact_client(invalid.to_string().as_bytes(), &origin).is_err());
    }
}

#[test]
fn invitation_dies_with_the_terminal_or_owner() {
    let (mut alice, _alicelink) = agent();
    let (mut bob, _boblink) = agent();
    let peer = peer();
    assert!(alice.begin_registration(&peer).is_err());
    let a = alice.invite().unwrap();
    assert!(alice.invite().is_err());
    let b = bob.invite().unwrap();
    assert!(alice.review(&b).is_err());
    assert!(bob.review(&a).is_err());
    assert!(alice.review(&a).unwrap().is_none());
    let ch = alice.begin_registration(&peer).unwrap();
    assert!(alice.begin_registration(&peer).is_err());
    drop(a);
    assert!(alice.finish_registration(&peer, token(&ch), b"{}").is_err());
    let _new = alice.invite().unwrap();
    assert!(
        alice
            .confirm(
                b,
                "0000-0000",
                || Some(peer.clone()),
                |_, _| panic!("unrelated terminal")
            )
            .is_err()
    );
    assert!(alice.begin_registration(&peer).is_ok());
}

#[test]
fn a_new_challenge_is_user_verified_and_discloses_no_account_identifiers() {
    let (mut agent, _agentlink) = agent();
    let peer = peer();
    let _terminal = agent.invite().unwrap();
    let ch = agent.begin_registration(&peer).unwrap();
    let options = serde_json::to_value(&ch.options).unwrap();
    let pk = &options["publicKey"];
    assert_eq!(pk["rp"]["id"], HOST);
    assert_eq!(pk["authenticatorSelection"]["userVerification"], "required");
    assert!(
        ch.set_cookie
            .ends_with("; Max-Age=120; Secure; HttpOnly; SameSite=Strict; Path=/")
    );
    let json = options.to_string();
    for secret in [
        agent.scope.enrollment.to_string(),
        agent.scope.installation.to_string(),
        NET.to_string(),
        peer.node.clone(),
        String::from_utf8(token(&ch).to_vec()).unwrap(),
    ] {
        assert!(!json.contains(&secret));
    }
    assert!(
        agent
            .finish_registration(&peer, b"not-the-browser", b"{}")
            .is_err()
    );
    assert!(agent.begin_registration(&peer).is_err());
    assert!(
        agent
            .finish_registration(&peer, token(&ch), &vec![0; BODY + 1])
            .is_err()
    );
    let next = agent.begin_registration(&peer).unwrap();
    assert_ne!(token(&ch), token(&next));
    assert_ne!(
        pk["challenge"],
        serde_json::to_value(&next.options).unwrap()["publicKey"]["challenge"]
    );
}

#[test]
fn a_changed_peer_cannot_continue_an_existing_ceremony() {
    let (mut a, _alink) = agent();
    let _terminal = a.invite().unwrap();
    let first = peer();
    let c = a.begin_registration(&first).unwrap();
    for other in [
        Peer::verified(EPOCH, "other", first.node(), 17, 9).unwrap(),
        Peer::verified(EPOCH, NET, "other", 17, 9).unwrap(),
        Peer::verified(EPOCH, NET, first.node(), 18, 9).unwrap(),
        Peer::verified(EPOCH, NET, first.node(), 17, 10).unwrap(),
    ] {
        assert!(a.finish_registration(&other, token(&c), b"{}").is_err());
        assert!(a.pairing.as_ref().unwrap().matches(&first));
    }
    a.disconnect(&first);
    assert!(a.pairing.is_none());
    assert!(a.finish_registration(&first, token(&c), b"{}").is_err());
}

#[test]
fn rate_limits_are_bounded_by_immutable_peer_and_account() {
    let (mut a, _alink) = agent();
    let p = peer();
    for _ in 0..6 {
        a.attempt(&p).unwrap();
    }
    assert!(
        a.attempt(&Peer::verified(EPOCH, NET, p.node(), 22, 11).unwrap())
            .is_err()
    );
    for i in 0..58 {
        a.attempt(&Peer::verified(EPOCH, NET, &format!("node{i}"), 22, 1).unwrap())
            .unwrap();
    }
    assert!(
        a.attempt(&Peer::verified(EPOCH, NET, "next", 22, 1).unwrap())
            .is_err()
    );
    for (_, expires) in &mut a.attempts {
        *expires = Duration::ZERO;
    }
    assert!(a.attempt(&p).is_ok());
}

#[test]
fn losing_an_edge_cancels_every_window_even_if_peer_numbers_repeat() {
    let (mut agent, one) = agent();
    let first = peer();
    let owner = agent.invite().unwrap();
    let browser = agent.begin_registration(&first).unwrap();
    drop(one);
    assert!(agent.review(&owner).is_err());
    assert!(agent.invite().is_err());
    assert!(
        agent
            .finish_registration(&first, token(&browser), b"{}")
            .is_err()
    );
    agent.disconnect_edge(EPOCH);
    assert!(agent.pairing.is_none());
    assert!(agent.attach(EPOCH).is_err());
    let two = agent.attach(Uuid::new_v4()).unwrap();
    let next = Peer::verified(
        two.epoch(),
        NET,
        first.node(),
        first.user(),
        first.incarnation(),
    )
    .unwrap();
    let current = agent.invite().unwrap();
    assert!(agent.begin_registration(&first).is_err());
    assert!(agent.begin_registration(&next).is_ok());
    agent.disconnect_edge(EPOCH);
    assert!(agent.review(&current).is_ok());
    let _replacement = agent.attach(Uuid::new_v4()).unwrap();
    assert!(agent.review(&current).is_err());
    assert!(agent.pairing.is_none());
}

#[test]
fn losing_the_channel_during_storage_refuses_publication() {
    let (agent, channel) = agent();
    let peer = peer();
    let live = || Some(peer.clone());
    let end = now() + CHALLENGE;
    assert!(CommitGuard::run(&agent.edge, &peer, end, &live, |_| Ok(())).is_err());
    assert!(
        CommitGuard::run(&agent.edge, &peer, end, &live, |guard| {
            guard.check()?;
            drop(channel);
            Ok(())
        })
        .is_err()
    );
}

#[test]
fn blocking_storage_cannot_outlive_the_confirmation_deadline() {
    let (agent, _channel) = agent();
    let peer = peer();
    let live = || Some(peer.clone());
    let end = now() + Duration::from_millis(200);
    let mut wrote = false;
    let result = CommitGuard::run(&agent.edge, &peer, end, &live, |guard| {
        guard.check()?;
        wrote = true;
        std::thread::sleep(end.saturating_sub(now()) + Duration::from_millis(1));
        Ok(())
    });
    assert!(wrote && result.is_err());
}
