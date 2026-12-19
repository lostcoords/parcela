use super::super::{plan::Request, platform::identities::Identities};
use super::*;
use serde_json::{Value, json};

const PASSWD: &str = "alice:x:1001:1001::/home/alice:/bin/sh\nparcela-review:x:952:952::/nonexistent:/usr/bin/nologin\n";
const GROUPS: &str = "parcela-review:x:952:\nalice:x:1001:\n";

fn selection() -> Value {
    json!({"schema":1,"accounts":[{"login":"alice"}],
        "tailnet":{"name":"parcela-abcdefghij234567","names":"domains",
        "device":{"node":"vm-device","tailnet":"vm-tailnet","ips":["100.64.77.1"],
            "fqdn":"parcela-abcdefghij234567.tail-test.ts.net"},
        "review":{"owner":"alice","control":"review.parcela.test",
            "peers":{"vm-peer-1":201},
            "github":{"client_id":"TypedClient","installation":17,"repository":19,"slug":"private/fixture","authors":[23],"reviewers":[22]}}}})
}

fn plan(value: Value, installed: Option<&Machine>) -> Result<Machine> {
    let request: Request = serde_json::from_value(value)?;
    let mut ids = Identities::new(PASSWD.into(), GROUPS.into());
    let roles = ids.roles()?;
    Ok(request.apply(roles, &mut ids, installed)?.0)
}

#[test]
fn one_selection_generates_two_protected_views_and_no_private_names_in_machine_policy() -> Result<()>
{
    let value = selection();
    let machine = plan(value.clone(), None)?;
    let policy = machine.review().unwrap();
    assert_eq!(policy.uid, 952);
    assert!(check_retired_group(&machine, &[952].into()).is_err());
    check_retired_group(&machine, &[953].into())?;
    assert_eq!(policy.account, machine.accounts[0].id);
    let text = serde_json::to_string(&machine)?;
    assert!(
        ["vm-peer-1", "TypedClient", "private/fixture"]
            .iter()
            .all(|key| !text.contains(key))
    );
    assert_eq!(machine, Machine::parse(&text)?);
    let request: Request = serde_json::from_value(value.clone())?;
    let [(peers, _), (settings, _)] = request.review().unwrap().documents()?;
    assert!(peers.contains("vm-peer-1") && !peers.contains("TypedClient"));
    assert!(!settings.contains("vm-peer-1") && settings.contains("TypedClient"));
    assert_eq!(
        pin(&machine, PEERS),
        Some((digest(peers.as_bytes()).as_str(), machine.edge_uid))
    );
    assert_eq!(
        pin(&machine, SETTINGS),
        Some((digest(settings.as_bytes()).as_str(), policy.uid))
    );
    assert_eq!(plan(value, Some(&machine))?, machine);
    assert_eq!(plan(json!({"schema":1}), Some(&machine))?, machine);
    Ok(())
}

#[test]
fn policy_replacement_retires_the_enrollment_and_disabling_the_owner_withdraws_review() -> Result<()>
{
    let original = plan(selection(), None)?;
    for pointer in [
        "/tailnet/review/peers/vm-peer-1",
        "/tailnet/review/github/repository",
    ] {
        let mut value = selection();
        *value.pointer_mut(pointer).unwrap() = json!(42);
        let changed = plan(value, Some(&original))?;
        assert_ne!(
            changed.review().unwrap().grant,
            original.review().unwrap().grant
        );
        assert!(changed.revision > original.revision);
    }
    let disabled = plan(
        json!({"schema":1,"accounts":[{"login":"alice","enabled":false}]}),
        Some(&original),
    )?;
    assert!(disabled.tailnet.is_none());
    let mut policy = selection();
    policy["tailnet"] = json!(false);
    let removed = plan(policy, Some(&original))?;
    assert!(removed.review().is_none());
    let restored = plan(selection(), Some(&removed))?;
    assert_ne!(
        original.review().unwrap().grant,
        restored.review().unwrap().grant
    );
    Ok(())
}

#[test]
fn reject_incomplete_or_overlapping_sites_and_unpinned_execution() {
    for (field, bad) in [
        ("owner", json!("bob")),
        ("zone", json!("apps.preview.test")),
        ("control", json!("review.alice.ts.net")),
        ("peers", json!({})),
        ("peers", json!({"node":0})),
        ("peers", json!({"not an identity":2})),
        ("peers", json!({"tskey-example":1})),
        ("token", json!("unexpected")),
    ] {
        let mut request = selection();
        request["tailnet"]["review"][field] = bad;
        assert!(plan(request, None).is_err(), "{field}");
    }
    let mut service = selection();
    service["tailnet"]["names"] = json!("services");
    service["tailnet"]["acknowledge_public_ct"] = json!(true);
    assert!(plan(service, None).is_err());
    let mut execution = selection();
    execution["tailnet"]["review"]["github"]["execution"] = json!({
        "manifest_sha256":"a".repeat(64),"emulator_sha256":"c".repeat(64),"max_lifetime_seconds":120});
    assert!(plan(execution, None).is_err());
}

#[test]
fn execution_needs_the_isolated_build_and_an_explicit_pinned_selection() -> Result<()> {
    let mut value = selection();
    let inbox = plan(value.clone(), None)?;
    let previous = inbox.review().unwrap();
    assert!(!previous.execution_enabled());
    let id = Uuid::new_v4();
    value["tailnet"]["review"]["github"]["execution"] = json!({
        "budget_id":id,"manifest_sha256":"a".repeat(64),
        "emulator_sha256":"c".repeat(64),"max_lifetime_seconds":120});
    // Neither a VM selection alone nor a wildcard alone grants an execution namespace.
    assert!(plan(value.clone(), Some(&inbox)).is_err());
    value["tailnet"]["review"]["zone"] = json!("untrusted.parcela.test");
    assert!(plan(value.clone(), Some(&inbox)).is_err());
    value["tailnet"]["review"]["zone"] = json!("apps.preview.test");
    let planned = plan(value.clone(), Some(&inbox));
    if !cfg!(feature = "native-review-vm") {
        assert!(planned.is_err());
        let mut forged = serde_json::to_value(inbox)?;
        forged["tailnet"]["review"]["preview_zone"] = json!("apps.preview.test");
        assert!(Machine::parse(&forged.to_string()).is_err());
        return Ok(());
    }
    let machine = planned?;
    let policy = machine.review().unwrap();
    assert!(policy.execution_enabled());
    assert_ne!(policy.grant, previous.grant);
    assert_ne!(policy.settings_sha256, previous.settings_sha256);
    assert_eq!(policy.peers_sha256, previous.peers_sha256);
    assert!(!serde_json::to_string(&machine)?.contains(&id.to_string()));
    let repeated = plan(value, Some(&machine))?;
    assert_eq!(machine.review(), repeated.review());
    let disabled = plan(selection(), Some(&machine))?;
    assert!(!disabled.review().unwrap().execution_enabled());
    assert_ne!(disabled.review().unwrap().grant, policy.grant);
    Ok(())
}

#[test]
fn only_a_dedicated_inactive_login_with_its_own_group_can_read_review_credentials() {
    for (passwd, groups) in [
        (PASSWD.replace("nologin", "bash"), GROUPS.to_string()),
        (
            PASSWD.replace("/nonexistent", "/home/other"),
            GROUPS.to_string(),
        ),
        (PASSWD.replace("952:952", "952:955"), GROUPS.to_string()),
        (PASSWD.replace("1001:1001", "1001:952"), GROUPS.to_string()),
        (PASSWD.replace("1001:1001", "952:1001"), GROUPS.to_string()),
        (PASSWD.to_string(), GROUPS.replace("x:952:", "x:952:alice")),
        (
            PASSWD.to_string(),
            GROUPS.replace("x:1001:", "x:1001:parcela-review"),
        ),
        (PASSWD.to_string(), format!("{GROUPS}other:x:952:\n")),
    ] {
        assert!(Identities::new(passwd, groups).review_uid().is_err());
    }
}
