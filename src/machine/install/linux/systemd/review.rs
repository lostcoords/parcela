//! The optional inbox runs under an existing, exclusive non-login UID.
//! Nothing here grants VM access or manages the operator's credentials.
use super::{APPROVALS, EDGE_JOB, EDGE_STATE, MAINTENANCE, SIGNER, STATE, files};
use crate::machine::policy::{Machine, Review};

pub const JOB: &str = "parcela-review.service";
pub const RUNTIME: &str = "/run/parcela/review";

/// A live assignment always needs the one well-known socket directory.
/// Disable and reinstall in the same boot must never reuse an archive.
pub fn retirement(old: &Machine, next: Option<&Machine>) -> Option<String> {
    let review = old.review()?;
    next.and_then(Machine::review)
        .is_none()
        .then(|| format!("review-{}", review.grant))
}

pub(super) fn service(machine: &Machine, review: &Review) -> String {
    // The private inbox uses HTTPS and DNS. It only accepts local IPC
    // from the edge. No listener, device access or writable state tree.
    let mut restrictions = format!(
        "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
KillMode=control-group
LimitCORE=0
StandardInput=null
StandardOutput=null
StandardError=journal
ProtectProc=invisible
RestrictNamespaces=yes
RestrictSUIDSGID=yes
UnsetEnvironment=SSH_AUTH_SOCK GITHUB_TOKEN GH_TOKEN TS_AUTHKEY TSNET_AUTHKEY TS_CLIENT_SECRET SSL_CERT_FILE SSL_CERT_DIR HTTP_PROXY HTTPS_PROXY ALL_PROXY http_proxy https_proxy all_proxy
InaccessiblePaths=-{MAINTENANCE} -{SIGNER} -{EDGE_STATE} -{APPROVALS} -{STATE}/accounts -{} -{root}/edge -{root}/issuer -{root}/retired",
        files::RETIRED,
        root = super::RUNTIME,
    );
    for account in machine.accounts.iter().filter(|a| a.enabled) {
        restrictions.push_str(&format!(
            "\nInaccessiblePaths=-{}",
            account.runtime().display()
        ));
    }
    super::service(
        "review inbox",
        &review.uid.to_string(),
        "__review",
        &format!("After={EDGE_JOB}\n"),
        RUNTIME,
        &restrictions,
    )
}
