//! Sharing preview must work before first startup, including on a machine with no
//! Caddy, Tailscale or LAN interface. Nothing from the project is executed.
use serde_json::{Value, json};
use std::{fs, process::Command};
use tempfile::TempDir;

const WEB: &str =
    "version: 1\nproject: shop\nservices: {web: {command: 'touch ran', http: {healthcheck: /}}}\n";

struct Preview(TempDir);
impl Preview {
    fn new(project: &str, settings: &str) -> Self {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join("parcela.yaml"), project).unwrap();
        fs::write(temp.path().join("config.yaml"), settings).unwrap();
        Self(temp)
    }

    fn run(&self, flags: &[&str], env: &[(&str, &str)]) -> Result<Value, String> {
        let dir = self.0.path();
        let output = Command::new(env!("CARGO_BIN_EXE_parcela"))
            .current_dir(dir)
            .env_clear()
            .env("HOME", dir)
            .env("PATH", dir)
            .env("PARCELA_STATE_DIR", dir.join("state"))
            .env("PARCELA_CONFIG", dir.join("config.yaml"))
            .env("PARCELA_NO_TRUST", "1")
            .env("PARCELA_HTTPS_PORT", "32443")
            .env("PARCELA_TELEMETRY_DEBUG", "1")
            .envs(env.iter().copied())
            .args(["--json", "sharing"])
            .args(flags)
            .output()
            .unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(!text.contains("SECRET") && !error.contains("SECRET"));
        assert!(!dir.join("state").exists() && !dir.join("ran").exists());
        assert!(!error.contains("install_id"));
        if !output.status.success() {
            assert!(text.is_empty());
            return Err(error);
        }
        Ok(serde_json::from_str(&text).unwrap())
    }
}

#[test]
fn explains_the_winner_for_each_setting_without_starting_services() {
    let cli = Preview::new(
        WEB,
        "env:\n  command: 'touch ran && echo SECRET'\nsharing:\n  domains: [home.example.org]\n  domain_port: 32480\n  lan: true\n  lan_ip: 10.0.0.3\n",
    );
    let host = cli.run(&[], &[]).unwrap();
    assert_eq!(host["domains"], json!(["home.example.org"]));
    assert_eq!(host["domain_port"], 32480);
    assert_eq!(host["lan_ip"], "10.0.0.3");
    assert_eq!(
        host["sources"],
        json!({
            "domains":"sharing.domains", "domain_port":"sharing.domain_port",
            "lan":"sharing.lan", "lan_ip":"sharing.lan_ip", "tailscale":"default"
        })
    );

    let env = [
        (
            "PARCELA_DOMAIN",
            "Beta.Example.org.,a.example.org,beta.example.org",
        ),
        ("PARCELA_DOMAIN_PORT", "32481"),
        ("PARCELA_LAN", "0"),
        ("PARCELA_TAILSCALE", "1"),
    ];
    let inherited = cli.run(&[], &env).unwrap();
    assert_eq!(
        inherited["domains"],
        json!(["a.example.org", "beta.example.org"])
    );
    assert_eq!(inherited["domain_port"], 32481);
    assert_eq!(inherited["tailscale"], true);
    assert_eq!(inherited["lan"], false);
    assert_eq!(inherited["sources"]["domains"], "PARCELA_DOMAIN");
    assert_eq!(inherited["sources"]["domain_port"], "PARCELA_DOMAIN_PORT");
    assert_eq!(inherited["sources"]["lan"], "PARCELA_LAN");
    assert_eq!(inherited["sources"]["tailscale"], "PARCELA_TAILSCALE");

    let flags = [
        "--domain",
        "cli.example.org",
        "--domain-port",
        "32482",
        "--lan-ip",
        "10.0.0.4",
        "--tailscale",
    ];
    let explicit = cli.run(&flags, &env).unwrap();
    assert_eq!(explicit["domains"], json!(["cli.example.org"]));
    assert_eq!(explicit["domain_port"], 32482);
    assert_eq!(explicit["lan_ip"], "10.0.0.4");
    assert_eq!(
        explicit["sources"],
        json!({
            "domains":"--domain", "domain_port":"--domain-port", "lan":"--lan-ip", "lan_ip":"--lan-ip", "tailscale":"--tailscale"
        })
    );
}

#[test]
fn no_share_wins_over_settings_and_malformed_environment_values() {
    let cli = Preview::new(WEB, "sharing: {domains: [home.example.org], lan: true}");
    let report = cli
        .run(
            &["--no-share"],
            &[
                ("PARCELA_DOMAIN", "SECRET"),
                ("PARCELA_DOMAIN_PORT", "SECRET"),
            ],
        )
        .unwrap();
    assert_eq!(report["no_share"], true);
    assert_eq!(report["lan"], false);
    assert_eq!(report["tailscale"], false);
    assert_eq!(report["domains"], json!([]));
    assert_eq!(report["domain_port"], Value::Null);
    assert_eq!(report["sources"]["domains"], "--no-share");
}

#[test]
fn no_share_rejects_conflicting_flags_but_never_requires_service_enrollment() {
    let cli = Preview::new(
        WEB,
        "sharing: {service: /not-installed/account.json, domains: [alice.example.org]}",
    );
    assert!(cli.run(&[], &[]).is_err());
    for flag in [
        "--lan",
        "--tailscale",
        "--domain=alice.example.org",
        "--domain-port=1480",
        "--lan-ip=192.168.0.1",
    ] {
        assert!(
            cli.run(&["--no-share", flag], &[])
                .unwrap_err()
                .contains("--no-share")
        );
    }
    let local = cli
        .run(
            &["--no-share"],
            &[("PARCELA_LAN", "1"), ("PARCELA_TAILSCALE", "1")],
        )
        .unwrap();
    assert_eq!(local["domains"], json!([]));
    assert!(local["service"].is_null());
    assert_eq!(local["tailscale"], false);
    assert_eq!(local["lan"], false);
}

#[test]
fn ignores_project_sharing_and_disabled_lan_address() {
    let cli = Preview::new(
        &format!("{WEB}sharing: {{domain: 'SECRET'}}\n"),
        "sharing: {lan_ip: 10.0.0.3}",
    );
    let report = cli.run(&[], &[]).unwrap();
    assert_eq!(report["domains"], json!([]));
    assert_eq!(report["lan"], false);
    assert!(report["lan_ip"].is_null());
    let report = cli
        .run(&["--lan", "--domain", "test.example.org"], &[])
        .unwrap();
    assert_eq!(report["domain_port"], 1480);
    assert_eq!(report["lan_ip"], "10.0.0.3");
    assert_eq!(report["sources"]["lan"], "--lan");
}

#[test]
fn workers_skip_host_defaults_and_reject_explicit_sharing() {
    let cli = Preview::new(
        "version: 1\nproject: job\nservices: {worker: {command: work}}",
        "sharing: {lan: true, domains: [home.example.org]}",
    );
    let report = cli.run(&[], &[]).unwrap();
    assert_eq!(report["http"], false);
    assert_eq!(report["domains"], json!([]));
    assert_eq!(report["lan"], false);
    assert!(
        cli.run(&["--lan"], &[])
            .unwrap_err()
            .contains("need an HTTP service")
    );
}

#[test]
fn rejects_invalid_settings_without_quoting_credentials() {
    let cli = Preview::new(WEB, "");
    assert!(
        cli.run(&["--domain-port", "32480"], &[])
            .unwrap_err()
            .contains("requires --domain")
    );
    assert!(
        cli.run(
            &["--domain", "dev.example.com", "--domain-port", "32443"],
            &[]
        )
        .unwrap_err()
        .contains("HTTPS port")
    );
    assert!(
        cli.run(&["--lan-ip", "8.8.8.8"], &[])
            .unwrap_err()
            .contains("private")
    );
    assert!(
        cli.run(
            &[],
            &[("PARCELA_DOMAIN", "https://user:SECRET@dev.example.com")]
        )
        .unwrap_err()
        .contains("DNS name")
    );
    assert!(
        cli.run(&[], &[("PARCELA_DOMAIN_PORT", "SECRET")])
            .unwrap_err()
            .contains("1024")
    );
    assert!(
        Preview::new(WEB, "sharing: {domains: ['user:SECRET@example.com']}")
            .run(&[], &[])
            .unwrap_err()
            .contains("host settings")
    );
    assert!(
        Preview::new("version: SECRET", "")
            .run(&[], &[])
            .unwrap_err()
            .contains("parcela.yaml")
    );
}

#[test]
fn a_retired_prefix_never_silently_publishes_an_unprefixed_domain() {
    let cli = Preview::new(
        WEB,
        "sharing: {domains: [dev.example.org], domain_prefix: alice}",
    );
    assert!(cli.run(&[], &[]).is_err());
}

#[test]
fn preview_inherits_only_policy_and_transport_options_without_opt_in() {
    let cli = Preview::new(
        WEB,
        "sharing: {domains: [tower.example.org], domain_port: 32480, pair_domains: true, lan: true, lan_ip: 10.0.0.3, tailscale: true}",
    );
    let local = cli.run(&["--name", "review"], &[]).unwrap();
    assert_eq!(local["role"], "preview");
    assert_eq!(local["domains"], json!([]));
    assert_eq!(local["lan"], false);
    assert_eq!(local["tailscale"], false);
    assert_eq!(local["sources"]["domains"], "default");
    assert_eq!(local["sources"]["lan"], "default");
    assert!(local["domain_port"].is_null());
    assert!(local["lan_ip"].is_null());

    assert!(
        cli.run(&["--name", "review", "--domain-port", "32482"], &[])
            .is_err()
    );
    let named = cli
        .run(
            &["--name", "review"],
            &[("PARCELA_DOMAIN", "review.example.org")],
        )
        .unwrap();
    assert_eq!(named["domains"], json!(["review.example.org"]));
    assert_eq!(named["pair_domains"], true);
    assert_eq!(named["domain_port"], 32480);
    assert_eq!(named["sources"]["domain_port"], "sharing.domain_port");
    assert_eq!(named["lan"], false);
    assert_eq!(named["tailscale"], false);

    let opted = Preview::new(
        WEB,
        "sharing: {previews: true, domains: [tower.example.org], lan: true}",
    );
    let inherited = opted.run(&["--name", "review"], &[]).unwrap();
    assert_eq!(inherited["domains"], json!(["tower.example.org"]));
    assert_eq!(inherited["sources"]["domains"], "sharing.domains");
    assert_eq!(inherited["lan"], true);
    assert_eq!(
        opted.run(&["--name", "review", "--no-share"], &[]).unwrap()["domains"],
        json!([])
    );
}

#[test]
fn selecting_one_transport_never_enables_another_saved_transport() {
    let cli = Preview::new(
        WEB,
        "sharing: {domains: [tower.example.org], domain_port: 32480, lan: true, lan_ip: 10.0.0.3, tailscale: true, previews: true}",
    );
    for naming in [&["--primary"][..], &["--name", "trial"][..]] {
        let mut flags = naming.to_vec();
        flags.push("--lan");
        let lan = cli.run(&flags, &[]).unwrap();
        assert_eq!(lan["domains"], json!([]));
        assert_eq!(lan["tailscale"], false);
        assert_eq!(lan["lan_ip"], "10.0.0.3");
        assert_eq!(lan["sources"]["lan_ip"], "sharing.lan_ip");
        let mut port = naming.to_vec();
        port.extend(["--domain-port", "32482"]);
        for domain in [
            cli.run(&port, &[]).unwrap(),
            cli.run(naming, &[("PARCELA_DOMAIN_PORT", "32482")])
                .unwrap(),
        ] {
            assert_eq!(domain["domains"], json!(["tower.example.org"]));
            assert_eq!(domain["sources"]["domains"], "sharing.domains");
            assert_eq!(domain["domain_port"], 32482);
            assert_eq!(domain["lan"], false);
            assert_eq!(domain["tailscale"], false);
            assert_eq!(domain["sources"]["lan"], "default");
            assert_eq!(domain["sources"]["tailscale"], "default");
        }
        let tailnet = cli.run(naming, &[("PARCELA_TAILSCALE", "1")]).unwrap();
        assert_eq!(tailnet["tailscale"], true);
        assert_eq!(tailnet["domains"], json!([]));
        assert_eq!(tailnet["lan"], false);
    }
}

#[test]
fn dedicated_socket_alone_stays_local_and_preview_is_offline() {
    let cli = Preview::new(
        WEB,
        "sharing: {tailscale_socket: /private/not-running.sock}",
    );
    let local = cli.run(&[], &[]).unwrap();
    assert_eq!(local["tailscale"], false);
    assert!(local["tailscale_socket"].is_null());
    let selected = cli.run(&["--tailscale"], &[]).unwrap();
    assert_eq!(selected["tailscale_socket"], "/private/not-running.sock");
    let disabled = cli
        .run(&["--no-share"], &[("PARCELA_TAILSCALE", "1")])
        .unwrap();
    assert!(!disabled["tailscale"].as_bool().unwrap());
    assert!(disabled["tailscale_socket"].is_null());
    assert!(
        Preview::new(WEB, "sharing: {tailscale_socket: relative}")
            .run(&["--tailscale"], &[])
            .is_err()
    );
}

#[test]
fn preview_predicts_each_domain_service_without_registering() {
    let cli = Preview::new(
        "version: 1\nproject: shop\nservices:\n  web: {command: serve, http: {healthcheck: /}}\n  backend: {command: serve, http: {subdomain: api, healthcheck: /}}\n",
        "sharing: {domains: [one.dev.test]}",
    );
    let run = cli
        .run(
            &[
                "--name",
                "review",
                "--domain",
                "Two.dev.test.",
                "--domain",
                "one.dev.test",
            ],
            &[],
        )
        .unwrap();
    assert_eq!(
        run["domain_urls"],
        json!({
            "web":["https://review-shop.one.dev.test","https://review-shop.two.dev.test"],
            "backend":["https://api-review-shop.one.dev.test","https://api-review-shop.two.dev.test"],
        })
    );
    assert_eq!(
        cli.run(&["--name", "review"], &[]).unwrap()["domain_urls"],
        json!({})
    );
    let long = "a".repeat(61);
    let zone = [long.as_str(); 4].join(".");
    assert!(
        cli.run(&["--domain", &zone], &[])
            .unwrap_err()
            .contains("exceeds DNS limits")
    );
}
