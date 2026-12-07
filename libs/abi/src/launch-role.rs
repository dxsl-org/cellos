//! Launch role of a signed Cell image (ADR-0038 B1).
//!
//! A role selects one of a closed set of launch edges whose child ceilings are
//! kernel constants; the role itself grants nothing outside that set. Only the
//! signing tool writes [`LAUNCH_ROLE_SECTION`], from a reviewed table
//! (`config/launch-roles.toml`), stripping any copy the crate emitted. The
//! kernel believes a role only for a verified signature and a Cell root launched
//! from a kernel-resolved `/bin` install (`Task::launch_named`); the role is
//! kernel-internal and appears in no syscall record.
//!
//! Adding a variant adds a kernel-held ceiling: that is a Law 1 change.

/// ELF section holding the launch role, inside the signed bytes.
pub const LAUNCH_ROLE_SECTION: &str = "__ViCell_role";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchRole {
    /// Starts reviewed user targets, each with its own reviewed ceiling.
    AppLauncher,
    /// Hosts the multicall shell `/bin/cellbox` on the shell edge.
    ShellHost,
    /// Starts the hypervisor that runs its own guest.
    GuestLauncher,
    /// Starts the document engines and publishes their service ids.
    EngineActivator,
}

impl LaunchRole {
    /// Every role, in declaration order.
    pub const ALL: [Self; 4] = [
        Self::AppLauncher,
        Self::ShellHost,
        Self::GuestLauncher,
        Self::EngineActivator,
    ];

    /// The role whose wire value is exactly `raw`. Anything else (other case,
    /// padding, a trailing NUL, an unknown value) is `None`: no role.
    pub const fn from_bytes(raw: &[u8]) -> Option<Self> {
        let mut i = 0;
        while i < Self::ALL.len() {
            if bytes_eq(Self::ALL[i].as_str().as_bytes(), raw) {
                return Some(Self::ALL[i]);
            }
            i += 1;
        }
        None
    }

    /// The wire value written into [`LAUNCH_ROLE_SECTION`].
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AppLauncher => "app-launcher",
            Self::ShellHost => "shell-host",
            Self::GuestLauncher => "guest-launcher",
            Self::EngineActivator => "engine-activator",
        }
    }
}

const fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg(test)]
#[path = "launch-role-tests.rs"]
mod tests;
