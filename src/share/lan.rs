//! A name belongs to one endpoint, one run and one LAN interface. A publisher
//! holds a private lock only after the network daemon confirms the claim.
use super::*;
use crate::{proxy::relay::shared, state::private::Lock};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

#[cfg(target_os = "linux")]
pub(crate) mod avahi;
#[cfg(target_os = "macos")]
mod bonjour;

pub(crate) fn validate_alias(alias: &str) -> Result<()> {
    ensure!(
        (1..=20).contains(&alias.len())
            && alias.as_bytes()[0].is_ascii_lowercase()
            && alias
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
        "sharing.lan_alias must match [a-z][a-z0-9]{{0,19}}"
    );
    Ok(())
}

fn name(host: &str, alias: Option<&str>) -> Result<String> {
    let label = host
        .strip_suffix(".localhost")
        .context("expected a localhost endpoint")?;
    crate::project::config::dns_label(label)?;
    let Some(alias) = alias else {
        return Ok(local_host(host));
    };
    validate_alias(alias)?;
    let full = format!("{label}-{alias}");
    if full.len() <= 63 {
        return Ok(format!("{full}.local"));
    }
    let digest: String = Sha256::digest(full.as_bytes())
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect();
    let prefix = label[..63 - 14 - alias.len()].trim_end_matches('-');
    Ok(format!("{prefix}-{}-{alias}.local", &digest[..12]))
}

fn interface(ip: Ipv4Addr) -> Result<String> {
    let available = interface_addresses();
    let mut matches = available.into_iter().filter(|(_, addr, _)| *addr == ip);
    let (name, _, flags) = matches
        .next()
        .context("LAN interface address unavailable")?;
    ensure!(
        matches.next().is_none(),
        "LAN address is ambiguous across interfaces"
    );
    let required = (libc::IFF_UP | libc::IFF_MULTICAST) as u32;
    ensure!(
        flags & required == required,
        "LAN interface {name} must be up and support multicast for mDNS"
    );
    Ok(name)
}

fn socket_available(state: &Path, ip: Ipv4Addr, path: &Path) -> bool {
    matches!(std::fs::symlink_metadata(path),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        || crate::proxy::router::lan::owned(state, ip, path)
}

fn relay_ready(state: &Path, ip: Ipv4Addr, alias: &str) -> bool {
    shared::socket(ip, alias).is_ok_and(|path| crate::proxy::router::lan::owned(state, ip, &path))
}

impl Share {
    pub(super) fn plan_lan(
        &mut self,
        state: &Path,
        request: &Request,
        ip: Ipv4Addr,
        endpoints: &[Endpoint],
        https: u16,
    ) -> Result<()> {
        let iface = interface(ip)?;
        ensure!(
            request
                .lan_interface
                .as_ref()
                .is_none_or(|saved| saved == &iface),
            "LAN interface changed. Select it explicitly with --lan-ip"
        );
        self.lan = Some(ip);
        self.lan_alias.clone_from(&request.lan_alias);
        self.lan_relay = request.lan_relay;
        self.lan_interface = Some(iface);
        self.lan_run = Some(uuid::Uuid::new_v4());
        self.lan_port = Some(if self.lan_relay {
            let path = shared::socket(
                ip,
                self.lan_alias
                    .as_deref()
                    .context("LAN relay requires an alias")?,
            )?;
            ensure!(
                socket_available(state, ip, &path),
                "LAN relay socket belongs to another account server"
            );
            443
        } else {
            probe_lan(state, ip, https)?;
            match crate::proxy::relay::lan() {
                Some(redirect) if redirect.reaches(ip, https, &interfaces()) => 443,
                _ => https,
            }
        });
        for endpoint in endpoints {
            let host = name(&endpoint.hostname, self.lan_alias.as_deref())?;
            ensure!(
                !self.lan_names.values().any(|v| v == &host),
                "conflicting LAN name {host}"
            );
            self.lan_names.insert(endpoint.service.clone(), host);
        }
        Ok(())
    }

    pub fn lan_host(&self, endpoint: &Endpoint) -> String {
        self.lan_names
            .get(&endpoint.service)
            .cloned()
            .unwrap_or_else(|| local_host(&endpoint.hostname))
    }

    pub(crate) fn lan_listener(&self, state: &Path, port: u16) -> Option<String> {
        let ip = self.lan?;
        if self.lan_interface.as_ref() != Some(&interface(ip).ok()?) {
            return None;
        }
        if self.lan_relay {
            let path = shared::socket(ip, self.lan_alias.as_deref()?).ok()?;
            socket_available(state, ip, &path).then(|| format!("unix/{}|0660", path.display()))
        } else {
            Some(format!("{ip}:{port}"))
        }
    }

    pub(crate) fn lan_claimed(&self, state: &Path, host: &str) -> bool {
        if self.lan_relay
            && !self
                .lan
                .zip(self.lan_alias.as_deref())
                .is_some_and(|(ip, alias)| relay_ready(state, ip, alias))
        {
            return false;
        }
        self.lan_run.is_some_and(|run| {
            let path = claim(state, run, host);
            crate::state::private::Identity::read(&path)
                .and_then(|id| id.locked(&path))
                .unwrap_or(false)
        })
    }

    pub(crate) fn forget_claims(&self, state: &Path) {
        if let Some(run) = self.lan_run {
            for host in self.lan_names.values() {
                if host
                    .strip_suffix(".local")
                    .is_some_and(|label| crate::project::config::dns_label(label).is_ok())
                {
                    let path = claim(state, run, host);
                    let _ = std::fs::remove_file(path.with_extension("error"));
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }

    pub(crate) fn lan_failure(&self, state: &Path, host: &str, leased: bool) -> &'static str {
        let (Some(ip), Some(run)) = (self.lan, self.lan_run) else {
            return "binding_changed";
        };
        if interface(ip).ok() != self.lan_interface {
            return "interface_missing";
        }
        if self.lan_relay
            && self
                .lan_alias
                .as_ref()
                .is_none_or(|alias| !relay_ready(state, ip, alias))
        {
            return "relay_missing";
        }
        if !leased {
            return "lease_expired";
        }
        if !crate::proxy::router::lan_enrolled(state, ip, run, host) {
            return "listener_unavailable";
        }
        match crate::state::private::read_json::<String>(
            &claim(state, run, host).with_extension("error"),
        )
        .as_deref()
        {
            Ok("mdns_conflict") => "mdns_conflict",
            Ok(_) => "publisher_failed",
            _ => "publication_pending",
        }
    }

    pub(super) fn lan_publisher(&self, state: &Path, endpoint: &Endpoint) -> Result<Program> {
        let Some(run) = self.lan_run else {
            return Ok(Program::Shell("false".into()));
        };
        let task = Publisher {
            ip: self.lan.context("missing LAN IP")?,
            iface: self
                .lan_interface
                .clone()
                .context("missing LAN interface")?,
            relay: self.lan_alias.clone().filter(|_| self.lan_relay),
            run,
            host: self.lan_host(endpoint),
            state: state.into(),
        };
        let bin = std::env::current_exe()?;
        Ok(Program::Shell(format!(
            "exec {} __lan-publisher {}",
            quote(bin.to_str().context("invalid executable path")?),
            quote(&serde_json::to_string(&task)?)
        )))
    }
}

fn claim(state: &Path, run: uuid::Uuid, host: &str) -> PathBuf {
    state.join("proxy").join(format!("mdns-{run}-{host}"))
}

#[derive(Serialize, Deserialize)]
struct Publisher {
    ip: Ipv4Addr,
    iface: String,
    relay: Option<String>,
    run: uuid::Uuid,
    host: String,
    state: PathBuf,
}

impl Publisher {
    fn valid(&self) -> bool {
        interface(self.ip).is_ok_and(|name| name == self.iface)
            && self
                .relay
                .as_ref()
                .is_none_or(|alias| relay_ready(&self.state, self.ip, alias))
            && crate::proxy::router::lan_enrolled(&self.state, self.ip, self.run, &self.host)
    }
}

/// Internal foreground child, supervised and reaped like temporary Serve.
#[doc(hidden)]
pub fn publish(json: &str) -> Result<()> {
    let job: Publisher = serde_json::from_str(json)?;
    crate::project::config::dns_label(
        job.host
            .strip_suffix(".local")
            .context("invalid LAN name")?,
    )?;
    ensure!(private_network(job.ip), "invalid LAN address");
    loop {
        while !job.valid() {
            std::thread::sleep(Duration::from_millis(300));
        }
        if let Err(err) = announce(&job)
            && job.valid()
        {
            let reason = if err.downcast_ref::<Conflict>().is_some() {
                "mdns_conflict"
            } else {
                "publisher_failed"
            };
            crate::state::private::write_json(
                &claim(&job.state, job.run, &job.host).with_extension("error"),
                &reason,
            )?;
            return Err(err);
        }
    }
}

#[derive(Debug)]
pub(crate) struct Conflict;
impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("mDNS name conflict")
    }
}
impl std::error::Error for Conflict {}

fn announce(job: &Publisher) -> Result<()> {
    let path = claim(&job.state, job.run, &job.host);
    let mut lease = None;
    let mut update = |confirmed: bool| -> Result<()> {
        ensure!(job.valid(), "LAN binding withdrawn");
        if confirmed && lease.is_none() {
            lease = Some(Lock::acquire(&path)?);
            let _ = std::fs::remove_file(path.with_extension("error"));
        } else if !confirmed {
            lease = None;
        }
        Ok(())
    };
    let interface = std::ffi::CString::new(job.iface.as_str())?;
    // SAFETY: the NUL-terminated name outlives the lookup.
    let index = unsafe { libc::if_nametoindex(interface.as_ptr()) };
    ensure!(index != 0, "LAN interface disappeared");
    let host = std::ffi::CString::new(job.host.as_str())?;
    #[cfg(target_os = "linux")]
    use avahi::register;
    #[cfg(target_os = "macos")]
    use bonjour::register;
    register(index,&host,job.ip,&mut update)
        .with_context(||format!("mDNS publication failed for {} on {}. Check the publisher log and choose a different sharing.lan_alias for conflicting names",job.host,job.iface))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_scoped_names() {
        for bad in [
            "",
            "Bob",
            "2bob",
            "a-bob",
            "a.b",
            "a_b",
            "abcdefghijklmnopqrstu",
        ] {
            assert!(validate_alias(bad).is_err());
        }
        assert_eq!(name("shop.localhost", None).unwrap(), "shop.local");
        assert_eq!(
            name("api-gallery-shop.localhost", Some("alice")).unwrap(),
            "api-gallery-shop-alice.local"
        );
        let long = "x".repeat(62);
        let a = name(&format!("{long}a.localhost"), Some("bob")).unwrap();
        let b = name(&format!("{long}b.localhost"), Some("bob")).unwrap();
        assert_ne!(a, b);
        assert!(a.ends_with("-bob.local") && a.len() == 69);
    }
}
