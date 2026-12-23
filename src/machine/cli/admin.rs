//! Human views of the administrator's reports. Keep the fields explicit so
//! adding private material to a receipt cannot silently put it on a terminal.
use super::{View, safe};
use serde_json::Value;

type Fields = Vec<(&'static str, String)>;

fn text(value: &Value) -> String {
    match value {
        Value::String(s) => safe(s),
        Value::Number(n) => n.to_string(),
        _ => "unknown".into(),
    }
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn list(value: &Value) -> String {
    items(value).iter().map(text).collect::<Vec<_>>().join(", ")
}

fn section(view: View, title: &str, fields: &[(&str, String)]) -> String {
    format!("{}\n{}", view.title(title), view.fields(fields))
}

pub(super) fn trust(view: View, value: &Value) -> String {
    // --print and --export are literal outputs, including the PEM's final LF.
    if let Some(raw) = value.as_str() {
        return raw.to_owned();
    }
    let result = match (value["trusted"] == true, value["changed"] == true) {
        (true, true) => view.good("Root CA trusted"),
        (true, false) => view.good("Root CA already trusted"),
        (false, true) => view.good("Root CA removed from system trust"),
        (false, false) => view.dim("Root CA already absent from system trust"),
    };
    section(
        view,
        "System trust",
        &[
            ("Result", result),
            ("Store", text(&value["store"])),
            ("SHA-256", text(&value["fingerprint"])),
            (
                "Managed by Parcela",
                if value["managed"] == true {
                    "Yes"
                } else {
                    "No"
                }
                .into(),
            ),
        ],
    )
}

pub(super) fn install(view: View, value: &Value) -> String {
    // The same preview is attached to an active-runs error for either operation.
    match value["operation"].as_str() {
        Some("uninstall") => uninstall(view, value),
        Some("enroll-tailnet") => enrollment(view, value),
        _ => installation(view, value, false),
    }
}

pub(super) fn uninstall(view: View, value: &Value) -> String {
    installation(view, value, true)
}

fn installation(view: View, value: &Value, removing: bool) -> String {
    let plan = value["plan"] == true;
    let changed = value["changed"] == true;
    let title = match (removing, plan) {
        (true, true) => "Uninstall plan",
        (true, false) => "Uninstall",
        (false, true) => "Install plan",
        (false, false) => "Installation",
    };
    let result = match (removing, plan, changed) {
        (true, _, false) => view.dim("No installation to remove. No changes made."),
        (false, _, false) => view.dim("Already up to date. No changes made."),
        (_, true, true) => view.warn("Changes proposed. No changes made."),
        (true, false, true) => view.good("Installation removed"),
        (false, false, true) => view.good("Installation complete"),
    };
    let summary = vec![("Result", result)];
    if removing && !changed {
        return section(view, title, &summary);
    }
    details(view, value, removing, title, summary)
}

// Preflight emits a plan immediately before a real change. It must not look
// like a dry run or claim success before the installer has finished.
pub(super) fn applying(view: View, value: &Value) -> String {
    let removing = value["operation"] == "uninstall";
    let title = if removing {
        "Applying uninstall plan"
    } else {
        "Applying install plan"
    };
    details(view, value, removing, title, Fields::new())
}

fn details(view: View, value: &Value, removing: bool, title: &str, mut summary: Fields) -> String {
    if value["resuming"] == true {
        let resume = match value["pending_stage"].as_str() {
            Some(stage) => format!("Interrupted at {}", safe(stage)),
            None => "Resumed interrupted operation".into(),
        };
        summary.push(("Recovery", view.warn(&resume)));
    }
    summary.push(("Revision", text(&value["revision"])));
    summary.push(("Loopback HTTPS", list(&value["local"]["addresses"])));
    if let Some(addresses) = value["local"].get("dashboard_addresses") {
        summary.push(("Dashboard only", list(addresses)));
    }
    if let Some(warning) = value["port_change"].as_str() {
        summary.push(("Previous port", text(&value["previous_port"])));
        summary.push(("Port change", view.warn(&safe(warning))));
    }
    if !removing {
        summary.push(("Audiences", list(&value["audiences"])));
    }
    let backend = &value["backend"];
    summary.push((
        "Backend ports",
        format!("{}–{}", text(&backend["first"]), text(&backend["last"])),
    ));
    let lan = &value["lan"];
    if lan.is_object() {
        summary.push((
            "LAN",
            format!(
                "{}  {}/{}",
                text(&lan["interface"]),
                text(&lan["address"]),
                text(&lan["prefix"])
            ),
        ));
    }
    summary.push((
        "Service UIDs",
        format!(
            "edge {}, issuer {}",
            text(&value["edge_uid"]),
            text(&value["issuer_uid"])
        ),
    ));
    summary.push(("State", text(&value["state"])));
    summary.push(("Runtime", text(&value["runtime"])));

    let mut sections = vec![section(view, title, &summary)];
    if !items(&value["accounts"]).is_empty() {
        sections.push(accounts(view, value, removing));
    }
    sections.push(files(view, value, removing));
    if !items(&value["boot_changes"]).is_empty() {
        sections.push(boot_changes(view, value));
    }
    if !items(&value["retirements"]).is_empty() || !items(&value["retained"]).is_empty() {
        sections.push(retention(view, value));
    }
    if value["tailnet"].is_object() {
        sections.push(tailnet(view, &value["tailnet"]));
    }
    if value["review"].is_object() {
        sections.push(review(
            view,
            &value["review"],
            &value["tailnet"]["policy"]["review"],
        ));
    }
    sections.push(root_ca(view, value, removing));
    sections.join("\n\n")
}

fn accounts(view: View, value: &Value, removing: bool) -> String {
    let mut accounts = Fields::new();
    for account in items(&value["accounts"]) {
        let status = if removing {
            view.warn(if value["plan"] == true {
                "remove enrollment"
            } else {
                "enrollment removed"
            })
        } else if account["enabled"] == false {
            view.warn("disabled, state retained")
        } else if account["fresh"] == true {
            view.accent("new enrollment")
        } else {
            view.good("enabled")
        };
        let login = text(&account["login"]);
        let uid = text(&account["uid"]);
        let alias = text(&account["alias"]);
        accounts.push((
            "Login",
            format!("{login} (UID {uid}, alias {alias})  {status}"),
        ));
        if !removing && account["enabled"] == true {
            let startup = if account["headless"] == true {
                "at boot"
            } else {
                "on demand"
            };
            let lan = if account["allow_lan"] == true {
                "allowed"
            } else {
                "off"
            };
            accounts.push(("User service", format!("{startup}, LAN sharing {lan}")));
        }
        if !removing {
            accounts.push((
                "Limits",
                format!(
                    "{} runs, {} names, {} streams",
                    text(&account["max_runs"]),
                    text(&account["max_names"]),
                    text(&account["streams"])
                ),
            ));
        }
        accounts.push(("State", text(&account["state"])));
        accounts.push(("Runtime", text(&account["runtime"])));
    }
    section(view, "Accounts", &accounts)
}

fn files(view: View, value: &Value, removing: bool) -> String {
    let title = match (removing, value["plan"] == true) {
        (true, true) => "To remove",
        (true, false) => "Removed",
        _ => "Services and files",
    };
    let mut files = vec![
        ("Executable", text(&value["executable"])),
        ("SHA-256", text(&value["sha256"])),
        ("Services", list(&value["services"])),
    ];
    for file in items(&value["files"]) {
        files.push(("File", text(file)));
    }
    section(view, title, &files)
}

fn boot_changes(view: View, value: &Value) -> String {
    let plan = value["plan"] == true;
    let mut boot = Fields::new();
    for change in items(&value["boot_changes"]) {
        let action = match (change["action"].as_str(), plan) {
            (Some("remove"), true) => "Remove",
            (Some("remove"), false) => "Removed",
            (Some("restart"), true) => "Restart",
            (Some("restart"), false) => "Restarted",
            _ => "Service",
        };
        boot.push((action, text(&change["service"])));
        boot.push(("Unit", text(&change["unit"])));
        boot.push(("Link", text(&change["link"])));
    }
    section(view, "Boot changes", &boot)
}

fn retention(view: View, value: &Value) -> String {
    let mut retired = Fields::new();
    for entry in items(&value["retirements"]) {
        let (status, target) = match entry["state"].as_str() {
            Some("retired") => ("Retired", "Destination"),
            Some("lost_on_reboot") => ("Lost on reboot", "Unused target"),
            _ => ("Pending move", "Destination"),
        };
        retired.push((status, text(&entry["source"])));
        retired.push((target, text(&entry["destination"])));
    }
    if !items(&value["retained"]).is_empty() {
        retired.push(("Retained", list(&value["retained"])));
    }
    section(view, "Data retention", &retired)
}

fn root_ca(view: View, value: &Value, removing: bool) -> String {
    let plan = value["plan"] == true;
    let trust = &value["trust"];
    let mut ca = vec![("System trust", "Unchanged".into())];
    if value["rotate_intermediate"] == true {
        ca.push((
            "Intermediate",
            if plan { "Rotate" } else { "Rotated" }.into(),
        ));
    }
    ca.push((
        if removing {
            "CA archive"
        } else {
            "Certificate"
        },
        text(&trust["certificate"]),
    ));
    if trust["fingerprint"].is_string() {
        ca.push(("SHA-256", text(&trust["fingerprint"])));
    } else if plan && !removing {
        ca.push(("SHA-256", view.dim("Available after installation")));
    }
    ca.push((
        if plan { "After applying" } else { "Next" },
        text(&trust["action"]),
    ));
    section(view, "Root CA", &ca)
}

fn device(value: &Value) -> Fields {
    let mut rows = Fields::new();
    if value["name"].is_string() {
        rows.push(("Name", text(&value["name"])));
    }
    let device = &value["device"];
    if device.is_object() {
        rows.extend([
            ("Tailnet", text(&device["tailnet"])),
            ("Node", text(&device["node"])),
            ("DNS name", text(&device["fqdn"])),
            ("Addresses", list(&device["ips"])),
        ]);
    }
    rows
}

fn enrollment(view: View, value: &Value) -> String {
    let plan = value["plan"] == true;
    let title = if plan {
        "Tailnet enrollment plan"
    } else {
        "Tailnet enrollment"
    };
    let result = match (value["action"].as_str(), plan) {
        (Some("one-use-enrollment"), true) => "Enroll one device. No changes made.",
        (Some("one-use-enrollment"), false) => "Device enrolled",
        (Some("read-offline-record"), true) => "Recover the offline receipt. No changes made.",
        (Some("read-offline-record"), false) => "Device receipt recovered",
        _ => "Already enrolled. No changes made.",
    };
    let mut rows = vec![("Result", result.into())];
    rows.extend(device(value));
    rows.push((
        "Certificates",
        view.warn(&text(&value["certificate_visibility"])),
    ));
    rows.push(("Next", text(&value["next"])));
    section(view, title, &rows)
}

fn tailnet(view: View, value: &Value) -> String {
    let policy = &value["policy"];
    let mut rows = if policy.is_object() {
        device(policy)
    } else {
        device(value)
    };
    if policy.is_object() {
        rows.push(("Readiness", view.warn("Not verified")));
        rows.push(("Naming", text(&policy["names"])));
        let ct = if policy["acknowledge_public_ct"] == true {
            "Public Certificate Transparency logging acknowledged"
        } else {
            "Public Certificate Transparency logging not acknowledged"
        };
        rows.push(("Certificates", ct.into()));
        if let Some(dashboard) = policy["dashboard"].as_object() {
            if dashboard.is_empty() {
                rows.push(("Dashboard", "No grants".into()));
            }
            for id in dashboard.keys() {
                rows.push(("Dashboard", safe(id)));
            }
        }
        if items(&policy["apps"]).is_empty() {
            rows.push(("Apps", "No grants".into()));
        }
        for id in items(&policy["apps"]) {
            rows.push(("Apps", text(id)));
        }
        if let Some(zones) = policy["zones"].as_object() {
            for (owner, zone) in zones {
                rows.push(("Zone", text(&zone["suffix"])));
                rows.push(("Owner", safe(owner)));
                rows.push(("Certificate", text(&zone["certificate"])));
            }
        }
        if let Some(services) = policy["services"].as_object() {
            for (name, service) in services {
                rows.push(("Service", safe(name)));
                rows.push(("Owner", text(&service["owner"])));
                rows.push(("Addresses", list(&service["ips"])));
                rows.push(("Sole host", text(&service["sole_host"])));
            }
        }
    } else {
        rows.push(("Access", "Disabled".into()));
        if let Some(state) = value["logout"].as_str() {
            rows.push(("Logout", safe(state).replace('_', " ")));
        }
    }
    rows.push(("Next", text(&value["next"])));
    section(view, "Tailnet", &rows)
}

fn review(view: View, value: &Value, policy: &Value) -> String {
    let enabled = |flag: &Value| {
        if flag == true {
            "Enabled".into()
        } else {
            "Disabled".into()
        }
    };
    let mut rows = vec![
        ("Site", text(&value["site"])),
        ("Service UID", text(&value["uid"])),
        ("Inbox", enabled(&value["inbox"])),
        ("Execution", enabled(&value["execution"])),
    ];
    if policy.is_object() {
        rows.push(("Readiness", view.warn("Not verified")));
        rows.push(("Account", text(&policy["account"])));
        rows.push(("Peers SHA-256", text(&policy["peers_sha256"])));
        rows.push(("Settings SHA-256", text(&policy["settings_sha256"])));
        if policy["preview_zone"].is_string() {
            rows.push(("Preview zone", text(&policy["preview_zone"])));
        }
    }
    rows.push(("Next", text(&value["next"])));
    section(view, "Private review", &rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const VIEW: View = View {
        width: 80,
        color: false,
    };

    fn plan() -> Value {
        json!({
            "operation":"install", "plan":true, "changed":true, "revision":2,
            "executable":"/opt/parcela/bin/parcela", "sha256":"abc123",
            "edge_uid":401, "issuer_uid":402, "state":"/var/lib/parcela", "runtime":"/run/parcela",
            "local":{"addresses":["127.0.0.1:1443","[::1]:1443"]}, "audiences":["loopback"],
            "backend":{"first":31000,"last":31999},
            "accounts":[{"login":"alice","alias":"shop","uid":1001,"enabled":true,"fresh":true,
                "headless":true,"allow_lan":false,"max_runs":2,"max_names":12,"streams":40,
                "state":"/accounts/<new-enrollment>/state","runtime":"/run/<new-enrollment>"}],
            "services":["parcela-edge.service"], "files":["/etc/parcela/machine.yaml"],
            "trust":{"certificate":"/ca/root.crt","action":"Sign in again after enrollment."}
        })
    }

    #[test]
    fn install_plan_preserves_risks_and_enrollment_details() {
        let mut value = plan();
        value["local"]["dashboard_addresses"] = json!(["127.0.0.1:443", "[::1]:443"]);
        value["previous_port"] = json!(443);
        value["port_change"] = json!("Browser origins will change.");
        value["rotate_intermediate"] = json!(true);
        value["boot_changes"] = json!([{
            "action":"remove","service":"parcela-agent-1002.service",
            "unit":"/units/old.service","link":"/links/old.service"
        }]);
        let output = install(VIEW, &value);
        for part in [
            "Install plan",
            "No changes made",
            "[::1]:1443",
            "Dashboard only",
            "[::1]:443",
            "Previous port",
            "Browser origins will change.",
            "alice (UID 1001, alias shop)",
            "new enrollment",
            "/accounts/<new-enrollment>/state",
            "at boot",
            "2 runs, 12 names, 40 streams",
            "Remove",
            "parcela-agent-1002.service",
            "/units/old.service",
            "/links/old.service",
            "Rotate",
            "Unchanged",
            "Sign in again after enrollment.",
        ] {
            assert!(output.contains(part), "missing {part} in {output}");
        }
        assert!(!output.contains("Installation complete"));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn applying_is_neither_a_dry_run_nor_an_early_success() {
        let mut value = plan();
        for operation in ["install", "uninstall"] {
            value["operation"] = json!(operation);
            let output = applying(VIEW, &value);
            assert!(output.contains(&format!("Applying {operation} plan")));
            assert!(output.contains("/etc/parcela/machine.yaml"));
            assert!(!output.contains("No changes made"));
            assert!(!output.contains("Installation complete"));
            assert!(!output.contains("Installation removed"));
        }
    }

    #[test]
    fn successful_macos_change_keeps_the_platform_specific_trust_guidance() {
        let mut value = plan();
        value["plan"] = json!(false);
        value["services"] = json!(["org.parcela.edge", "org.parcela.issuer"]);
        value["files"] = json!(["/Library/LaunchDaemons/org.parcela.edge.plist"]);
        value["trust"]["action"] = json!("Verify the root with parcela trust --export.");
        value["trust"]["fingerprint"] = json!("fingerprint");
        let output = install(VIEW, &value);
        assert!(output.contains("Installation complete"));
        assert!(output.contains("/Library/LaunchDaemons/org.parcela.edge.plist"));
        assert!(output.contains("parcela trust --export"));
        assert!(output.contains("fingerprint"));
        assert!(!output.contains("Boot changes"));
    }

    #[test]
    fn private_policy_reports_authorized_owners_without_grant_values_or_keys() {
        let value = json!({"policy":{
            "name":"parcela-test","names":"domains","dashboard":{"alice":"secret grant"},
            "apps":["bob"],"acknowledge_public_ct":true,
            "zones":{"bob":{"suffix":"app.example.net","certificate":"/chain.pem","key":"secret key"}},
            "services":{"web":{"owner":"bob","ips":["100.64.0.1"],"sole_host":"node123"}}
        }, "ready":null, "next":"Check connectivity independently."});
        let output = tailnet(VIEW, &value);
        for part in [
            "alice",
            "bob",
            "app.example.net",
            "100.64.0.1",
            "node123",
            "Not verified",
        ] {
            assert!(output.contains(part), "missing {part} in {output}");
        }
        assert!(!output.contains("secret"));
    }

    #[test]
    fn blocked_uninstall_preview_separates_removal_from_retention() {
        let mut value = plan();
        value["operation"] = json!("uninstall");
        value["resuming"] = json!(true);
        value["pending_stage"] = json!("provisioning");
        value["retirements"] =
            json!([{"source":"/old","destination":"/retired","state":"pending"}]);
        value["retained"] = json!(["source", "application data", "system trust"]);
        value["trust"] = json!({"certificate":"/archive/abc.crt","fingerprint":"abc",
            "action":"Remove the exact CA separately."});
        value["tailnet"] = json!({"enabled":false,"name":"parcela-test","logout":"unconfirmed",
            "next":"Retry uninstall."});
        let output = install(VIEW, &value);
        assert_eq!(output, uninstall(VIEW, &value));
        for part in [
            "Uninstall plan",
            "Interrupted at provisioning",
            "To remove",
            "/etc/parcela/machine.yaml",
            "remove enrollment",
            "/old",
            "/retired",
            "application data",
            "system trust",
            "parcela-test",
            "unconfirmed",
            "Retry uninstall.",
            "/archive/abc.crt",
            "Remove the exact CA separately.",
        ] {
            assert!(output.contains(part), "missing {part} in {output}");
        }
        assert!(!output.contains("Installation removed"));
    }

    #[test]
    fn tailnet_enrollment_shows_identity_and_certificate_disclosure_only() {
        let value = json!({"operation":"enroll-tailnet","action":"read-offline-record",
            "plan":false,"changed":true,"name":"parcela-test","device":{"tailnet":"example.net",
            "node":"node123","fqdn":"parcela-test.example.net","ips":["100.64.0.1"],"key":"secret"},
            "certificate_visibility":"Public certificate logging.", "next":"Verify independently."});
        let output = install(VIEW, &value);
        for part in [
            "Device receipt recovered",
            "node123",
            "parcela-test.example.net",
            "100.64.0.1",
            "Public certificate logging.",
            "Verify independently.",
        ] {
            assert!(output.contains(part), "missing {part} in {output}");
        }
        assert!(!output.contains("secret"));
    }

    #[test]
    fn trust_preserves_raw_exports_and_reports_external_trust_without_claiming_a_change() {
        for raw in [
            "/etc/parcela/root.crt",
            "-----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----\n",
        ] {
            assert_eq!(
                trust(
                    View {
                        color: true,
                        ..VIEW
                    },
                    &json!(raw)
                ),
                raw
            );
        }
        let output = trust(
            VIEW,
            &json!({"store":"System keychain\x1b[1m", "fingerprint":"abc",
            "trusted":true, "managed":false, "changed":false}),
        );
        assert!(output.contains("already trusted"));
        assert!(output.contains("System keychain"));
        assert!(output.contains("SHA-256"));
        assert!(!output.contains('\x1b'));
    }

    #[test]
    fn absent_installation_has_no_speculative_removals() {
        let output = uninstall(
            VIEW,
            &json!({"operation":"uninstall","plan":true,"changed":false}),
        );
        assert!(output.contains("No installation to remove"));
        assert!(!output.contains("unknown"));
        assert!(!output.contains("To remove"));
    }
}
