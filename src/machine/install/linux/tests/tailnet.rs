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

#[test]
fn enrollment_pin_and_per_account_authority_survive_only_matching_identity() -> Result<()> {
    let machine = apply(services(), None)?;
    assert_eq!(
        Machine::parse(&serde_json::to_string_pretty(&machine)?)?,
        machine
    );
    let policy = machine.tailnet.as_ref().unwrap();
    assert_eq!(policy.dashboard, [machine.account(1100)?.id].into());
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
        assert_eq!(policy.dashboard, [machine.account(1100)?.id].into());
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
