//! A LaunchDaemon has no terminal. Carry only a fixed startup diagnostic
//! through its exit status. Never use that status as proof of readiness.
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Startup(&'static str);

impl Startup {
    pub const POLICY: Self = Self("read the machine policy");
    pub const IDENTITY: Self = Self("verify service UID and GID");
    pub const IMAGE: Self = Self("verify the installed executable");
    pub const LOCK: Self = Self("lock the service runtime directory");
    pub const SOCKETS: Self = Self("activate the loopback HTTPS sockets");
    pub const SIGNER: Self = Self("open the issuer key");
    pub const STORE: Self = Self("open the edge store");
    pub const CONTROL: Self = Self("bind the service control socket");
}

impl fmt::Display for Startup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "failed to {}", self.0)
    }
}

#[cfg(any(target_os = "macos", test))]
impl Startup {
    pub const GROUPS: Self = Self("verify supplementary service groups");
    pub const DIRECTORY: Self = Self("verify local service account records");
    pub const CLAIM: Self = Self("confirm the launchd socket handover");

    // Append only. The installer can also observe a previous release.
    const BASE: i32 = 80;
    const STEPS: &[Self] = &[
        Self::POLICY,
        Self::IDENTITY,
        Self::IMAGE,
        Self::GROUPS,
        Self::DIRECTORY,
        Self::LOCK,
        Self::SOCKETS,
        Self::CLAIM,
        Self::SIGNER,
        Self::STORE,
        Self::CONTROL,
    ];

    pub fn exit_code(error: &anyhow::Error) -> i32 {
        error
            .downcast_ref::<Self>()
            .and_then(|step| Self::STEPS.iter().position(|item| item == step))
            .map_or(1, |index| Self::BASE + index as i32)
    }

    pub fn from_exit(code: i32) -> Option<Self> {
        Self::STEPS
            .get(code.checked_sub(Self::BASE)? as usize)
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_exit_reports_only_the_failing_step() {
        for step in Startup::STEPS {
            let error = anyhow::anyhow!("private detail")
                .context(*step)
                .context("outer");
            let code = Startup::exit_code(&error);
            assert!(code < 126);
            assert_eq!(Startup::from_exit(code), Some(*step));
        }
        assert_eq!(Startup::exit_code(&anyhow::anyhow!("other")), 1);
        for code in [i32::MIN, -1, 0, 1, 127] {
            assert_eq!(Startup::from_exit(code), None);
        }
    }
}
