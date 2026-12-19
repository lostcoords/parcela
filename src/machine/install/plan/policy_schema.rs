//! Generate one operator schema with all supported private options. A narrower
//! build must never replace it with a partial description.
use super::{Identities, Machine, Request};
use anyhow::{Context, Result};
use serde_json::{Map, Value};

#[test]
fn native_schema_matches_the_installer() {
    crate::machine::schema::check(
        "policy-v1",
        serde_json::json!(schemars::schema_for!(Request)),
    );
}

fn example(guide: &str, index: usize) -> Result<String> {
    let path = format!("{}/specs/native-{guide}.md", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path)?
        .split("```yaml\n")
        .nth(index + 1)
        .and_then(|block| block.split_once("\n```"))
        .map(|(yaml, _)| yaml.to_owned())
        .with_context(|| format!("missing YAML example {index} in native-{guide}.md"))
}

fn plan(yaml: &str, previous: Option<&Machine>) -> Result<Machine> {
    let request: Request = serde_saphyr::from_str(yaml)?;
    assert_eq!(request.schema, 1);
    let mut ids = Identities::new(
        "alice:x:1001:1001::/home/alice:/bin/sh\n\
         bob:x:1002:1002::/home/bob:/bin/sh\n\
         parcela-review:x:952:952::/nonexistent:/usr/bin/nologin\n"
            .into(),
        "alice:x:1001:\nbob:x:1002:\nparcela-review:x:952:\n".into(),
    );
    Ok(request.apply(ids.roles()?, &mut ids, previous)?.0)
}

#[test]
fn documented_requests_parse_and_plan_offline() -> Result<()> {
    let local = plan(&example("installation", 0)?, None)?;
    assert_eq!(local.local.port, 32443);
    let boot = plan(&example("headless-boot", 0)?, None)?;
    assert!(boot.account(1001)?.headless);
    let lan = plan(&example("lan", 0)?, None)?;
    assert!(lan.account(1001)?.allow_lan);

    let services = example("tailnet-enrollment", 0)?;
    let machine = plan(&services, None)?;
    assert_eq!(machine.tailnet.unwrap().services.len(), 1);

    // The guides swap in a domains fragment, then add the read-only review inbox.
    let mut policy: Value = serde_saphyr::from_str(&services)?;
    policy["tailnet"]
        .as_object_mut()
        .unwrap()
        .remove("services");
    for (guide, index) in [("tailnet-enrollment", 1), ("review-control", 0)] {
        let fragment: Map<String, Value> = serde_saphyr::from_str(&example(guide, index)?)?;
        policy["tailnet"].as_object_mut().unwrap().extend(fragment);
        let machine = plan(&policy.to_string(), None)?;
        assert_eq!(machine.review().is_some(), guide == "review-control");
        assert_eq!(machine.tailnet.unwrap().zones.len(), 1);
    }
    Ok(())
}

#[test]
fn omission_preserves_network_settings_and_false_removes_them() -> Result<()> {
    let lan = plan(&example("lan", 0)?, None)?;
    let both = plan(&example("tailnet-enrollment", 0)?, Some(&lan))?;
    assert!(both.lan.is_some() && both.tailnet.is_some());
    assert_eq!(plan("schema: 1", Some(&both))?, both);
    assert_eq!(plan("schema: 1\nlan: null", Some(&both))?, both);
    for field in ["lan", "tailnet"] {
        assert!(plan(&format!("schema: 1\n{field}: true"), Some(&both)).is_err());
    }
    assert!(plan("schema: 1\ntailnet: null", Some(&both)).is_err());
    let local = plan("schema: 1\nlan: false\ntailnet: false", Some(&both))?;
    assert!(local.lan.is_none() && local.tailnet.is_none());
    assert!(!local.account(1001)?.allow_lan);
    Ok(())
}
