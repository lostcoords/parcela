//! The optional inbox runs under an exclusive, existing non-login UID.
//! Only the installed VM test build can opt into a single hardware device.
use super::{APPROVALS, EDGE_JOB, EDGE_STATE, MAINTENANCE, SIGNER, STATE, files};
use crate::machine::policy::{Machine, Review};

use crate::machine::review::limits::{CPU_PERCENT, MEMORY_MIB, TASKS};
pub const JOB: &str = crate::machine::review::limits::JOB;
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
    // Never give an inbox-only installation a writable database, access
    // to KVM or the user namespaces required by the guest sandbox.
    let executable = review.execution_enabled() && Review::VM_BUILD;
    // Bubblewrap configures loopback over NETLINK_ROUTE inside the
    // private network namespace. Only the VM role needs that family.
    // systemd's SUID/SGID filter also rejects openat2, which Bubblewrap
    // uses even for read-only mounts. Disallow execution from writable
    // directories for the VM role. Neither role can gain privileges.
    let (netlink, namespaces, restrict_modes) = if executable {
        (" AF_NETLINK", "user mnt pid ipc net uts cgroup", "no")
    } else {
        ("", "yes", "yes")
    };
    // Stop admission and drain active streams before terminating the
    // emulator. systemd kills the remaining cgroup on timeout or main exit.
    let stop = if executable {
        "KillMode=mixed\nTimeoutStopSec=20s"
    } else {
        "KillMode=control-group"
    };
    let mut restrictions = format!(
        "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6{netlink}
{stop}
LimitCORE=0
StandardInput=null
StandardOutput=null
StandardError=journal
ProtectProc=invisible
RestrictNamespaces={namespaces}
RestrictSUIDSGID={restrict_modes}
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
    if executable {
        // Bubblewrap must limit further user namespaces from inside its
        // own user namespace. Directory lookup selects that namespace's
        // limits. The service UID has no write rights to host sysctls.
        // PrivateDevices remains enabled. If prerequisites are absent the
        // service can still read the inbox. It must probe before offering a VM.
        restrictions.push_str(&format!(
            "
BindPaths=-/dev/kvm
DeviceAllow=/dev/kvm rw
ReadWritePaths=-/var/lib/parcela/review/budget
ReadWritePaths=/proc/sys/user
NoExecPaths=-/var/lib/parcela/review/budget /run/parcela/review /tmp /var/tmp
TasksMax={TASKS}
CPUQuota={CPU_PERCENT}%
MemoryMax={MEMORY_MIB}M
MemorySwapMax=0",
        ));
    }
    super::service(
        if executable {
            "private review (isolated test)"
        } else {
            "review inbox"
        },
        &review.uid.to_string(),
        "__review",
        &format!("After={EDGE_JOB}\n"),
        RUNTIME,
        &restrictions,
    )
}
