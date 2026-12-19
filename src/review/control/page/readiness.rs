//! A snapshot for this signed-in browser. Rendering never probes the inbox,
//! reads another run's audit record, reserves a slot or authorizes a launch.
use super::{Inbox, Phase};

pub(super) struct Readiness {
    approval: &'static str,
    source: &'static str,
    vm: &'static str,
    slot: &'static str,
}

impl Readiness {
    const CONFIGURED: Self = Self {
        approval: "Not checked",
        source: "Scope pinned · Files pending verification",
        vm: "Configured · Image pending verification",
        slot: "Awaiting approval check",
    };

    pub fn idle(enabled: bool) -> Self {
        if enabled {
            Self::CONFIGURED
        } else {
            Self {
                approval: "Not checked in listing mode",
                source: "Unavailable for previews",
                vm: "Unavailable",
                slot: "Unavailable",
            }
        }
    }

    pub fn unapproved() -> Self {
        Self {
            approval: "Could not verify this revision",
            slot: "Not checked",
            ..Self::CONFIGURED
        }
    }

    pub fn offer(busy: bool) -> Self {
        Self {
            approval: "Verified for this revision",
            slot: if busy {
                "Busy at last check"
            } else {
                "Available at last check · No reservation"
            },
            ..Self::CONFIGURED
        }
    }

    pub fn active(phase: Phase) -> Self {
        match phase {
            Phase::Checking => Self {
                approval: "Checking again",
                slot: "Checking availability",
                ..Self::CONFIGURED
            },
            Phase::Preparing => Self {
                approval: "Verified at confirmation",
                slot: "Reservation in progress",
                ..Self::CONFIGURED
            },
            Phase::Booting | Phase::Running => Self {
                approval: "Verified before boot",
                source: "Files verified for this revision",
                vm: if phase == Phase::Running {
                    "Running"
                } else {
                    "Starting"
                },
                slot: "Reserved for this preview",
            },
            Phase::Closing => Self {
                approval: "Ending access",
                source: "Stopping preview",
                vm: "Stopping preview",
                slot: "Awaiting cleanup",
            },
            // Stop can finish between finding an active run and rendering.
            _ => Self::CONFIGURED,
        }
    }

    pub fn render(self, inbox: Inbox) -> String {
        let inbox = match inbox {
            Inbox::Unchecked => "Refresh to check",
            Inbox::Refreshed => "Last refresh succeeded · Read only",
            Inbox::Failed => "Last refresh failed",
        };
        let Self {
            approval,
            source,
            vm,
            slot,
        } = self;
        format!(
            r#"<section aria-labelledby="readiness" class="readiness">
<h2 id="readiness">Review readiness</h2>
<dl><dt>GitHub sign-in</dt><dd>Signed in</dd>
<dt>Inbox access</dt><dd>{inbox}</dd>
<dt>Independent approval</dt><dd>{approval}</dd>
<dt>Trusted source</dt><dd>{source}</dd>
<dt>Disposable VM</dt><dd>{vm}</dd>
<dt>Guest slot</dt><dd>{slot}</dd>
<dt>GitHub check reporting</dt><dd>Off · Optional</dd></dl></section>"#
        )
    }
}
