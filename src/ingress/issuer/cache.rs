//! Publication and retirement affect exactly one reservation. Reads need no
//! signing, file access, network calls or background task to enforce expiry.
use super::{Certificate, Client, Operator, verify::Assignment};
use crate::project::config::dns_label;
use anyhow::{Result, ensure};
use rustls::{
    RootCertStore,
    crypto::CryptoProvider,
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    fmt,
    sync::{
        Arc, RwLock,
        atomic::{AtomicI64, Ordering},
    },
};
use time::OffsetDateTime;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum Status {
    Unavailable,
    Ready { expires_at: i64 },
    RenewalPending { expires_at: i64 },
    CertificateInvalid,
    Retired,
}

#[derive(Default)]
struct Entry {
    chain: Option<Certificate>,
    failed: bool,
    retired: bool,
    loaded: i64,
    high_water: AtomicI64,
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

// Count suspend time too. A wall-clock correction must not extend a loaded
// certificate's remaining lifetime, even across a sleep/wake cycle.
fn elapsed() -> Option<i64> {
    #[cfg(target_os = "linux")]
    let clock = libc::CLOCK_BOOTTIME;
    #[cfg(not(target_os = "linux"))]
    let clock = libc::CLOCK_MONOTONIC;
    let mut ts = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: clock_gettime writes a timespec on success.
    if unsafe { libc::clock_gettime(clock, ts.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: the success case initialized the value above.
    Some(unsafe { ts.assume_init() }.tv_sec)
}

impl Entry {
    fn checked(&self, wall: i64, boot: i64) -> Option<(&Certificate, i64)> {
        let chain = self.chain.as_ref()?;
        let lifetime = chain.valid;
        let floor = chain
            .checked_at
            .saturating_add(boot.checked_sub(self.loaded)?);
        let observed = wall.max(floor);
        let latest = observed.max(self.high_water.fetch_max(observed, Ordering::Relaxed));
        (lifetime.contains(wall) && lifetime.contains(latest) && !self.retired)
            .then_some((chain, latest))
    }

    fn usable(&self) -> Option<(&Certificate, i64)> {
        self.checked(now(), elapsed()?)
    }
}

/// A stable reference for one policy assignment. Remove it before changing
/// ownership, certificate sources or policy, even if the DNS name is unchanged.
#[derive(Clone)]
pub struct Slot {
    name: Arc<str>,
    entry: Arc<RwLock<Entry>>,
}

impl Slot {
    /// Local authorization denial immediately closes this binding. A temporary
    /// signing failure keeps only the unexpired chain from this installation.
    pub async fn renew(&self, client: &Client, provider: &CryptoProvider) -> Result<()> {
        match client.authorized(&self.name, provider).await {
            Ok(Some(cert)) => self.install(cert),
            Ok(None) => {
                self.retire();
                anyhow::bail!("certificate name is not reserved")
            }
            Err(err) => {
                self.failed(|cert| {
                    *cert.assignment == Assignment::Local(client.anchor.fingerprint())
                });
                Err(err)
            }
        }
    }

    /// Read and verify the complete operator chain off the request path.
    /// A failed reload can retain a valid chain only under its original
    /// assignment and an independently trusted root that is still present.
    pub fn load_operator(
        &self,
        source: &Operator<'_>,
        roots: &RootCertStore,
        provider: &CryptoProvider,
    ) -> Result<()> {
        match source.load(&self.name, roots, provider) {
            Ok(cert) => self.install(cert),
            Err(err) => {
                self.failed(|cert| {
                    *cert.assignment == source.assignment() && roots.roots.contains(&cert.root)
                });
                Err(err)
            }
        }
    }

    fn retire(&self) {
        if let Ok(mut entry) = self.entry.write() {
            entry.retired = true;
            entry.chain = None;
        }
    }

    fn failed(&self, still_authorized: impl FnOnce(&Certificate) -> bool) {
        if let Ok(mut entry) = self.entry.write() {
            entry.failed = true;
            if entry
                .chain
                .as_ref()
                .is_some_and(|current| !still_authorized(current))
            {
                entry.chain = None;
                entry.retired = true;
            }
        }
    }

    /// Swap key and complete chain as one unit, including when just the
    /// issuer has changed. A late response cannot revive a removed slot.
    pub fn install(&self, certificate: Certificate) -> Result<()> {
        ensure!(
            certificate.hostname() == &*self.name,
            "certificate binding mismatch"
        );
        let loaded = elapsed().ok_or_else(|| anyhow::anyhow!("clock unavailable"))?;
        ensure!(
            certificate.valid.contains(now()),
            "certificate outside its validity period"
        );
        let mut entry = self
            .entry
            .write()
            .map_err(|_| anyhow::anyhow!("certificate cache unavailable"))?;
        ensure!(!entry.retired, "retired certificate binding");
        if entry
            .chain
            .as_ref()
            .is_some_and(|current| current.assignment != certificate.assignment)
        {
            entry.chain = None;
            entry.retired = true;
            anyhow::bail!("changed certificate assignment requires a fresh reservation");
        }
        *entry = Entry {
            chain: Some(certificate),
            loaded,
            ..Entry::default()
        };
        Ok(())
    }

    /// Retry before the final third of the chain's validity. The renewal
    /// worker should back off failed attempts to avoid flooding the issuer.
    pub fn renewal_due(&self) -> bool {
        let Ok(entry) = self.entry.read() else {
            return false;
        };
        if entry.retired {
            return false;
        }
        entry.failed
            || entry.usable().is_none_or(|(cert, time)| {
                let v = cert.valid;
                time >= v.start + (v.end - v.start) * 3 / 5
            })
    }

    /// Report a temporary failure only for an unchanged, authorized binding.
    pub fn renewal_failed(&self) {
        self.failed(|_| true)
    }

    pub fn status(&self) -> Status {
        let Ok(entry) = self.entry.read() else {
            return Status::Unavailable;
        };
        if entry.retired {
            return Status::Retired;
        }
        if entry.chain.is_none() {
            return Status::Unavailable;
        }
        let Some((cert, _)) = entry.usable() else {
            return Status::CertificateInvalid;
        };
        let expires_at = cert.expires_at();
        if entry.failed {
            Status::RenewalPending { expires_at }
        } else {
            Status::Ready { expires_at }
        }
    }

    pub fn current(&self) -> Option<Arc<CertifiedKey>> {
        Some(self.entry.read().ok()?.usable()?.0.key())
    }
}

#[derive(Default)]
pub struct Certificates(RwLock<HashMap<String, Slot>>);

impl Certificates {
    pub fn reserve(&self, name: &str) -> Result<Slot> {
        ensure!(
            name.len() <= 253
                && name.contains('.')
                && name.split('.').all(|part| dns_label(part).is_ok()),
            "invalid certificate reservation"
        );
        let mut entries = self
            .0
            .write()
            .map_err(|_| anyhow::anyhow!("certificate cache unavailable"))?;
        ensure!(
            !entries.contains_key(name),
            "duplicate certificate reservation"
        );
        let slot = Slot {
            name: Arc::from(name),
            entry: Arc::default(),
        };
        entries.insert(name.to_owned(), slot.clone());
        Ok(slot)
    }

    pub fn remove(&self, name: &str) -> bool {
        let Ok(mut entries) = self.0.write() else {
            return false;
        };
        let Some(slot) = entries.remove(name) else {
            return false;
        };
        slot.retire();
        true
    }

    pub fn get(&self, name: &str) -> Option<Arc<CertifiedKey>> {
        self.0
            .read()
            .ok()?
            .get(&name.to_ascii_lowercase())?
            .current()
    }
}

impl fmt::Debug for Certificates {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Certificates").finish_non_exhaustive()
    }
}

impl ResolvesServerCert for Certificates {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.get(hello.server_name()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_rollback_and_suspend_cannot_restore_or_extend_a_loaded_chain() {
        let material = super::super::tests::issued();
        let wall = material.checked_at;
        let expiry = material.expires_at();
        let seconds = expiry - wall;
        let entry = Entry {
            chain: Some(material),
            loaded: 10,
            ..Entry::default()
        };
        assert!(entry.checked(wall, 10).is_some());
        assert!(entry.checked(wall - 3600, 12).is_none());
        assert!(entry.checked(wall, 10 + seconds - 1).is_some());
        assert!(entry.checked(wall, 10 + seconds).is_none());
        assert!(entry.checked(wall, 10).is_none());
        let material = super::super::tests::issued();
        let entry = Entry {
            chain: Some(material),
            loaded: 10,
            ..Entry::default()
        };
        assert!(entry.checked(expiry + 120, 10).is_none());
        assert!(entry.checked(wall, 11).is_none());
    }
}
