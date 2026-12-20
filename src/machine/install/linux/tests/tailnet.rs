use super::*;
use crate::machine::install::enrollment::{Receipt, verify};
use serde_json::{Value, json};

const DEVICE: &str = "parcela-aaaaaaaaaaaaaaaa";
const SERVICE: &str = "app-bbbbbbbbbb.team.ts.net";

fn services() -> Value {
    json!({
        "schema":1,
        "accounts":[{"login":"alice","headless":true},{"login":"bob"}],
        "tailnet":{
            "name":DEVICE,
            "device":{"fqdn":format!("{DEVICE}-2.team.ts.net"),"tailnet":"tail1","node":"node1","ips":["100.98.1.1","fd7a:115c:a1e0::11"]},
            "names":"services",
            "acknowledge_public_ct":true,
            "apps":["bob"],"dashboard":["alice"],
            "services":[{"owner":"bob","fqdn":SERVICE,"ips":["100.98.1.2"],"sole_host":"node1"}]
        }
    })
}

fn zone(login: &str, suffix: &str) -> Value {
    let base = format!("{EDGE_STATE}/certificates/{suffix}");
    json!({"owner":login,"suffix":suffix,"certificate":format!("{base}/chain.pem"),"key":format!("{base}/key.pem")})
}

fn domains() -> Value {
    let mut req = services();
    req["tailnet"].as_object_mut().unwrap().remove("services");
    req["tailnet"]["names"] = json!("domains");
    req["tailnet"]["zones"] = json!([zone("bob", "preview.example")]);
    req
}

fn apply(doc: Value, current: Option<&Machine>) -> Result<Machine> {
    let (mut ids, roles) = fixture();
    // Journal::begin reserves the active and earlier proof groups on this boot.
    if let Some(machine) = current {
        ids.reserve(machine.accounts.iter().map(|a| a.proof_gid));
    }
    let req: Request = serde_saphyr::from_str(&serde_json::to_string(&doc)?)?;
    let resumed: Request = serde_json::from_slice(&serde_json::to_vec(&req)?)?;
    ensure!(
        resumed == req && !req.empty(),
        "request lost during journal roundtrip"
    );
    Ok(req.apply(roles, &mut ids, current)?.0)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
#[test]
fn review_enrollment_adds_one_sandboxed_job_and_one_retirable_socket_directory() -> Result<()> {
    use super::systemd::review;
    use crate::machine::install::provision::directories;
    use std::path::Path;

    let original = apply(services(), None)?;
    let mut machine = original.clone();
    let grant = Uuid::from_u128(1);
    let assignment = Review {
        uid: 888,
        grant,
        account: machine.account(1100)?.id,
        control: "review.example".into(),
        preview_zone: None,
        peers_sha256: SHA256.into(),
        settings_sha256: SHA256.into(),
    };
    // An inbox-only journal has no VM grant. Upgrading or removing it
    // must not require adding a new field to the administrator's policy.
    let inbox = serde_json::to_value(&assignment)?;
    assert!(inbox.get("preview_zone").is_none());
    assert_eq!(serde_json::from_value::<Review>(inbox)?, assignment);
    machine.tailnet.as_mut().unwrap().review = Some(assignment);
    let job = review::JOB;
    let fragment = format!("/etc/systemd/system/{job}");
    let link = format!("/etc/systemd/system/multi-user.target.wants/{job}");
    assert!(boot::is_job(job) && !JOBS.contains(&job));
    assert_eq!(units(&original), units(&machine));
    assert!(!documents(&original).contains_key(&fragment));
    assert!(!links(&original).contains_key(&link));
    assert_eq!(links(&machine)[&link], fragment);
    let docs = documents(&machine);
    let service = &docs[&fragment];
    assert!(service.contains("RestrictNamespaces=yes"));
    assert!(!service.contains("AF_NETLINK"));
    assert!(!service.contains("/dev/kvm") && !service.contains("/review/budget"));
    if cfg!(feature = "native-review-vm") {
        let mut explicit = machine.clone();
        explicit
            .tailnet
            .as_mut()
            .unwrap()
            .review
            .as_mut()
            .unwrap()
            .preview_zone = Some("preview.example".into());
        let execution = &documents(&explicit)[&fragment];
        for line in [
            "PrivateDevices=yes",
            "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK",
            "BindPaths=-/dev/kvm",
            "DeviceAllow=/dev/kvm rw",
            "CapabilityBoundingSet=",
            "NoNewPrivileges=yes",
            "KillMode=mixed",
            "TimeoutStopSec=20s",
            "RestrictSUIDSGID=no",
            "NoExecPaths=-/var/lib/parcela/review/budget /run/parcela/review /tmp /var/tmp",
            "MemoryMax=2304M",
            "ReadWritePaths=-/var/lib/parcela/review/budget",
            "ReadWritePaths=/proc/sys/user",
        ] {
            assert!(execution.lines().any(|v| v == line), "missing {line}");
        }
        assert!(!execution.contains("RestrictNamespaces=yes"));
        assert!(!execution.contains("SupplementaryGroups"));
    }
    for line in [
        "Type=exec",
        "User=888",
        "Group=888",
        "ExecStart=/opt/parcela/bin/parcela __review",
        "After=parcela-edge.service",
        "KillMode=control-group",
        "NoNewPrivileges=yes",
        "CapabilityBoundingSet=",
        "PrivateTmp=yes",
        "PrivateDevices=yes",
        "ProtectSystem=strict",
        "ProtectHome=yes",
        "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6",
        "ReadWritePaths=/run/parcela/review",
    ] {
        assert!(service.lines().any(|s| s == line), "missing {line}");
    }
    for path in [
        MAINTENANCE,
        SIGNER,
        EDGE_STATE,
        APPROVALS,
        "/run/parcela/edge",
        "/run/parcela/issuer",
    ] {
        assert!(service.contains(&format!("-{path}")));
    }
    for a in &machine.accounts {
        assert!(service.contains(&format!("InaccessiblePaths=-{}", a.runtime().display())));
    }
    for forbidden in [
        "Listen",
        "EnvironmentFile",
        "SupplementaryGroups",
        "KVM",
        "DeviceAllow",
        SHA256,
    ] {
        assert!(!service.contains(forbidden));
    }
    assert_eq!(service.matches("ReadWritePaths=").count(), 1);
    assert!(!runtime(&original).contains(review::RUNTIME));
    assert!(
        docs[TMPFILES]
            .lines()
            .any(|s| s == "d /run/parcela/review 2750 888 parcela-edge -")
    );
    let extra = directories(&machine)
        .into_iter()
        .filter(|d| !directories(&original).iter().any(|old| old.path == d.path))
        .collect::<Vec<_>>();
    assert_eq!(extra.len(), 1);
    let dir = &extra[0];
    assert_eq!(dir.path, Path::new(review::RUNTIME));
    assert_eq!(
        (dir.uid, dir.gid, dir.mode),
        (888, machine.edge_uid, 0o2750)
    );

    let mut updated = machine.clone();
    updated
        .tailnet
        .as_mut()
        .unwrap()
        .review
        .as_mut()
        .unwrap()
        .grant = Uuid::from_u128(2);
    let old = deployment(&machine);
    let change =
        |action: &str| json!([{"service":job, "action":action, "unit":fragment, "link":link}]);
    assert_eq!(
        json!(boot::changes(&old, Some(&deployment(&updated)))),
        change("restart")
    );
    assert_eq!(
        json!(boot::changes(&old, Some(&deployment(&original)))),
        change("remove")
    );
    assert_eq!(review::retirement(&machine, Some(&updated)), None);
    assert_eq!(
        review::retirement(&machine, Some(&original)),
        Some(format!("review-{grant}"))
    );
    assert_eq!(
        review::retirement(&machine, None),
        review::retirement(&machine, Some(&original))
    );
    assert_ne!(
        review::retirement(&machine, None),
        review::retirement(&updated, None)
    );
    Ok(())
}

#[test]
fn enrollment_pin_and_per_account_authority_survive_only_matching_identity() -> Result<()> {
    let machine = apply(services(), None)?;
    assert_eq!(
        Machine::parse(&serde_json::to_string_pretty(&machine)?)?,
        machine
    );
    let policy = machine.tailnet.as_ref().unwrap();
    assert_eq!(policy.dashboard.grants().len(), 1);
    assert!(policy.dashboard.contains(&machine.account(1100)?.id));
    assert_eq!(policy.apps, [machine.account(1101)?.id].into());
    assert_eq!(policy.services[SERVICE].owner, machine.account(1101)?.id);
    assert!(policy.config().dashboard);
    assert_eq!(
        policy.config().directory,
        Path::new(EDGE_STATE).join("tsnet")
    );
    assert!(matches!(
        policy.config().names,
        parcela_tsnet::Naming::Services
    ));
    assert!(verify(None, &machine).is_err());
    let receipt = json!({"installation":machine.id,"name":DEVICE,"device":policy.device});
    let pinned: Receipt = serde_json::from_value(receipt.clone())?;
    verify(Some(&pinned), &machine)?;
    for (path, value) in [
        ("/installation", json!(Uuid::new_v4())),
        ("/device", Value::Null),
        ("/device/node", json!("alternate")),
        ("/device/ips", json!(["100.98.1.10"])),
        ("/device/tailnet", json!("alternate")),
        ("/device/fqdn", json!(format!("{DEVICE}.team.ts.net"))),
    ] {
        let mut bad = receipt.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(
            verify(Some(&serde_json::from_value(bad)?), &machine).is_err(),
            "{path}"
        );
    }
    let off = apply(json!({"schema":1,"tailnet":false}), Some(&machine))?;
    assert!(off.tailnet.is_none());
    verify(Some(&pinned), &off)?;
    Ok(())
}

#[test]
fn dashboard_requires_enabled_headless_login_and_ct_in_both_modes() -> Result<()> {
    for doc in [domains(), services()] {
        for (field, value) in [
            ("/accounts/0/headless", json!(false)),
            ("/tailnet/acknowledge_public_ct", json!(false)),
            ("/tailnet/dashboard", json!(["bob"])),
            ("/tailnet/apps", json!(["alice"])),
            ("/tailnet/dashboard", json!(["unknown"])),
            ("/tailnet/apps", json!(["bob", "bob"])),
            ("/tailnet", Value::Null),
            ("/tailnet", json!(true)),
        ] {
            let mut bad = doc.clone();
            *bad.pointer_mut(field).unwrap() = value;
            assert!(apply(bad, None).is_err(), "{field}");
        }
        let mut secret = doc;
        secret["tailnet"]["auth_key"] = json!("forbidden");
        assert!(apply(secret, None).is_err());
    }
    let mut private = domains();
    private["tailnet"]["dashboard"] = json!([]);
    private["tailnet"]["acknowledge_public_ct"] = json!(false);
    assert!(!apply(private, None)?.tailnet.unwrap().config().dashboard);
    Ok(())
}

#[test]
fn unapproved_hostnames_nodes_vips_and_cross_zone_keys_are_rejected() -> Result<()> {
    for (path, value) in [
        ("/tailnet/name", json!("parcela-aaaaaaaaaaaaaaa1")),
        (
            "/tailnet/device/fqdn",
            json!(format!("{DEVICE}.a.team.ts.net")),
        ),
        (
            "/tailnet/device/fqdn",
            json!(format!("{DEVICE}-x.team.ts.net")),
        ),
        ("/tailnet/device/node", json!("")),
        (
            "/tailnet/device/node",
            json!("tskey-auth-offline-test-only"),
        ),
        (
            "/tailnet/device/ips",
            json!(["fd7a:115c:a1e0::11", "100.98.1.1"]),
        ),
        ("/tailnet/services/0/owner", json!("alice")),
        ("/tailnet/services/0/sole_host", json!("other")),
        (
            "/tailnet/services/0/fqdn",
            json!("app-aaaaaaaaaa.other.ts.net"),
        ),
        ("/tailnet/services/0/fqdn", json!("project.team.ts.net")),
    ] {
        let mut bad = services();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(apply(bad, None).is_err(), "{path}");
    }
    for ip in [
        "100.98.1.1",
        "127.0.0.1",
        "::1",
        "100.100.100.100",
        "100.115.92.1",
        "fd7a:115c:a1e0::53",
        "fd7a:115c:a1e0:b1a::1",
    ] {
        let mut bad = services();
        bad["tailnet"]["services"][0]["ips"] = json!([ip]);
        assert!(apply(bad, None).is_err(), "{ip}");
    }
    for fqdn in [SERVICE, "app-cccccccccc.team.ts.net"] {
        let mut bad = services();
        let mut duplicate = bad["tailnet"]["services"][0].clone();
        duplicate["fqdn"] = json!(fqdn);
        bad["tailnet"]["services"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        assert!(apply(bad, None).is_err());
    }
    for suffix in [
        "preview.example",
        "child.preview.example",
        "team.ts.net",
        "name.local",
        "name.localhost",
        "*.zone.example",
    ] {
        let mut bad = domains();
        bad["tailnet"]["apps"] = json!(["bob", "alice"]);
        bad["tailnet"]["zones"]
            .as_array_mut()
            .unwrap()
            .push(zone("alice", suffix));
        assert!(apply(bad, None).is_err(), "{suffix}");
    }
    let mut bad = domains();
    bad["tailnet"]["zones"][0]["key"] = json!("/var/lib/parcela/maintenance/root.pem");
    assert!(apply(bad, None).is_err());
    let machine = apply(domains(), None)?;
    let zone = &machine.tailnet.as_ref().unwrap().zones[&machine.account(1101)?.id];
    assert_eq!(zone.operator(machine.edge_uid).owner_uid, machine.edge_uid);
    Ok(())
}

#[test]
fn disable_withdraws_only_affected_approvals_and_reenrollment_grants_none() -> Result<()> {
    for doc in [domains(), services()] {
        let machine = apply(doc, None)?;
        let old = machine.account(1101)?.id;
        let disable = json!({"schema":1,"accounts":[{"login":"bob","enabled":false}]});
        let off = apply(disable, Some(&machine))?;
        let policy = off.tailnet.as_ref().unwrap();
        assert!(policy.apps.is_empty() && policy.services.is_empty() && policy.zones.is_empty());
        assert_eq!(policy.dashboard.grants().len(), 1);
        assert!(policy.dashboard.contains(&machine.account(1100)?.id));
        let reenroll = json!({"schema":1,"accounts":[{"login":"bob","reenroll":true}]});
        let fresh = apply(reenroll, Some(&off))?;
        assert_ne!(fresh.account(1101)?.id, old);
        assert!(fresh.tailnet.as_ref().unwrap().apps.is_empty());
        let local = json!({"schema":1,"accounts":[{"login":"alice","headless":false}]});
        assert!(apply(local, Some(&fresh))?.tailnet.is_none());
    }
    Ok(())
}

#[test]
fn transport_policy_opens_only_the_edge_and_never_demands_idle_apps() -> Result<()> {
    let machine = apply(services(), None)?;
    let off = apply(json!({"schema":1,"tailnet":false}), Some(&machine))?;
    let remote = units(&machine);
    let local = units(&off);
    for (path, text) in &remote {
        if path.ends_with(EDGE_JOB) {
            assert!(
                text.contains("AF_INET6 AF_NETLINK")
                    && text.contains("TS_NO_LOGS_NO_SUPPORT=true")
                    && text.contains("NoNewPrivileges=yes")
                    && !text.contains("IPAddressDeny=")
            );
            assert!(
                local[path].contains("IPAddressDeny=any")
                    && local[path].contains("IPAddressAllow=localhost")
            );
            assert!(!local[path].contains("TS_NO_LOGS_NO_SUPPORT"));
        } else {
            assert_eq!(*text, local[path]);
        }
    }
    let (mut ids, roles) = fixture();
    let mut journal = Journal::fresh(roles);
    journal.begin(Some(&enroll(&["alice", "bob"])), &mut ids, SHA256)?;
    journal.installed = journal.pending.take().unwrap().next;
    journal.installed.as_mut().unwrap().machine = off;
    journal.begin(Some(&Install::default()), &mut fixture().0, SHA256)?;
    journal
        .pending
        .as_mut()
        .unwrap()
        .next
        .as_mut()
        .unwrap()
        .machine = machine;
    assert!(journal.fence()?.is_none());
    Ok(())
}

fn two_dashboards() -> Value {
    let mut doc = services();
    doc["accounts"][1]["headless"] = json!(true);
    doc["tailnet"]["dashboard"] = json!(["alice", "bob"]);
    doc
}

fn grants(machine: &Machine) -> &BTreeMap<Uuid, Uuid> {
    machine.tailnet.as_ref().unwrap().dashboard.grants()
}

#[test]
fn only_continuous_dashboard_permission_preserves_an_authorization() -> Result<()> {
    let initial = apply(two_dashboards(), None)?;
    let alice = initial.account(1100)?.id;
    let bob = initial.account(1101)?.id;
    let original = grants(&initial);
    let saved = Machine::parse(&serde_json::to_string(&initial)?)?;
    assert_eq!(apply(two_dashboards(), Some(&saved))?, initial);
    let limits = apply(
        json!({"schema":1,"accounts":[{"login":"alice","streams":25}]}),
        Some(&saved),
    )?;
    assert!(limits.revision > initial.revision);
    assert_eq!(grants(&limits), original);

    // A private app naming change alone cannot invalidate dashboard pairing.
    let mut zones = domains();
    zones["tailnet"]["dashboard"] = json!(["bob", "alice"]);
    assert_eq!(grants(&apply(zones, Some(&saved))?), original);
    let mut only_bob = two_dashboards();
    only_bob["tailnet"]["dashboard"] = json!(["bob"]);
    for withdrawal in [
        only_bob,
        json!({"schema":1,"accounts":[{"login":"alice","headless":false}]}),
    ] {
        let removed = apply(withdrawal, Some(&initial))?;
        assert!(!grants(&removed).contains_key(&alice));
        let restored = apply(two_dashboards(), Some(&removed))?;
        assert_eq!(restored.account(1100)?.id, alice);
        assert_ne!(grants(&restored)[&alice], original[&alice]);
        assert_eq!(grants(&restored)[&bob], original[&bob]);
    }

    let off = apply(json!({"schema":1,"tailnet":false}), Some(&initial))?;
    let restored = apply(two_dashboards(), Some(&off))?;
    for owner in [alice, bob] {
        assert_ne!(grants(&restored)[&owner], original[&owner]);
    }
    let disabled = apply(
        json!({"schema":1,"accounts":[{"login":"alice","enabled":false}]}),
        Some(&initial),
    )?;
    let mut replace = two_dashboards();
    replace["accounts"][0]["reenroll"] = json!(true);
    let fresh = apply(replace, Some(&disabled))?;
    let replacement = fresh.account(1100)?.id;
    assert_ne!(replacement, alice);
    assert!(!grants(&fresh).contains_key(&alice));
    assert_ne!(grants(&fresh)[&replacement], original[&alice]);
    assert_eq!(grants(&fresh)[&bob], original[&bob]);
    Ok(())
}

#[test]
fn authorization_is_generated_by_the_installer_for_one_device() -> Result<()> {
    let initial = apply(two_dashboards(), None)?;
    let mut submitted = two_dashboards();
    submitted["tailnet"]["dashboard"] = json!(grants(&initial));
    assert!(apply(submitted, Some(&initial)).is_err());
    let mut alternate = two_dashboards();
    alternate["tailnet"]["device"]["ips"] = json!(["100.98.1.9"]);
    // The receipt separately rejects changed pins. Even the planning layer
    // cannot transfer a grant to a different device.
    let other = apply(alternate, Some(&initial))?;
    for (owner, grant) in grants(&initial) {
        assert_ne!(*grant, grants(&other)[owner]);
    }
    let alice = initial.account(1100)?.id;
    let bob = initial.account(1101)?.id;
    for duplicate in [initial.id, alice, Uuid::nil(), grants(&initial)[&bob]] {
        let mut bad = serde_json::to_value(&initial)?;
        bad["tailnet"]["dashboard"][alice.to_string()] = json!(duplicate);
        assert!(Machine::parse(&serde_json::to_string(&bad)?).is_err());
    }
    Ok(())
}
