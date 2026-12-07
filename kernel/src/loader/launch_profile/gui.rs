//! Launch edges selected by a signed launch role (ADR-0038 B1, `gui-apps`).
//!
//! Which program holds a role is signed data (`__ViCell_role`, written by the
//! signing tool from `config/launch-roles.toml`); what each role may start, and
//! with which child ceiling, is fixed here. [`super::authorize`] consults these
//! edges only when the feature is on, so a core kernel honours no role.
//!
//! The target paths below (init's boot cells, the demand engines) are catalog
//! rows of the graphical stack; they leave the kernel with those rows, in a
//! separate policy amendment (ADR-0038 Decision 2).

use abi::launch_role::LaunchRole;

use super::super::boot_ceiling;
use super::profiles::{hypervisor_edge, HYPERVISOR, SHELL_EDGE};
use super::targets::reviewed_user_target_ceiling;
use super::{LaunchProfile, LaunchRoute};

/// GUI boot cells init starts on a fixed edge with their own boot ceiling.
pub(super) const INIT_BOOT_CELLS: &[&str] = &[
    "/bin/compositor",
    "/bin/fb-console",
    "/bin/desktop",
    "/bin/chrome",
    "/bin/files",
    "/bin/terminal",
    // Phase 13: the Ocel activator keeps its own boot ceiling and alone
    // reaches the demand engines (`engine_activator_profile`).
    "/bin/activator",
];

/// The Ocel demand engines: the engine activator's alone, never init's
/// (neither a fixed edge nor autoload).
pub(super) const DEMAND_ENGINES: &[&str] = &["/bin/ocel-js", "/bin/ocel-quickjs", "/bin/ocel-pdf"];

/// The edge `role` selects for `(route, target)`. `has_spawn` is the caller
/// Cell's lifecycle authority, which the engine activator needs to hold.
pub(super) fn role_profile(
    role: LaunchRole,
    has_spawn: bool,
    route: LaunchRoute,
    target: &str,
) -> Option<LaunchProfile> {
    match role {
        LaunchRole::AppLauncher => app_launcher_profile(route, target),
        LaunchRole::ShellHost => shell_host_profile(route, target),
        LaunchRole::GuestLauncher => guest_launcher_profile(route, target),
        LaunchRole::EngineActivator if has_spawn => engine_activator_profile(route, target),
        LaunchRole::EngineActivator => None,
    }
}

/// Ocel demand activation (Phase 13): the engine activator starts exactly the
/// fixed Tier 2 engine targets on a document lease, never through the boot
/// plan. Each engine keeps its own (empty) boot ceiling; domain admission
/// independently decides whether the artifact may run in a private root.
fn engine_activator_profile(route: LaunchRoute, target: &str) -> Option<LaunchProfile> {
    if !matches!(route, LaunchRoute::Path | LaunchRoute::Elf) || !DEMAND_ENGINES.contains(&target) {
        return None;
    }
    Some(LaunchProfile::new(
        boot_ceiling::boot_ceiling(target),
        "engine-activator-edge",
        true,
    ))
}

/// An app launcher starts reviewed applications with their reviewed ceiling.
fn app_launcher_profile(route: LaunchRoute, target: &str) -> Option<LaunchProfile> {
    let ceiling = match route {
        LaunchRoute::Path | LaunchRoute::Elf => reviewed_user_target_ceiling(target)?,
        LaunchRoute::Mem | LaunchRoute::Pinned => return None,
    };
    Some(LaunchProfile::new(ceiling, "app-launcher-edge", false))
}

/// A guest launcher (the Tier 3 Chrome launcher, ADR-0017 §5d) may start
/// exactly one program: the hypervisor that runs its own Linux guest, on the
/// kernel-resolved path route, with the hypervisor's own reviewed ceiling and
/// nothing more.
fn guest_launcher_profile(route: LaunchRoute, target: &str) -> Option<LaunchProfile> {
    if route != LaunchRoute::Path || target != HYPERVISOR {
        return None;
    }
    Some(LaunchProfile::new(
        hypervisor_edge()?,
        "guest-launcher-edge",
        false,
    ))
}

/// A shell host (the GUI Terminal) may run exactly one program: the multicall
/// shell `/bin/cellbox`, on the kernel-resolved path route. The child ceiling
/// is [`SHELL_EDGE`]: the pre-annex X/M/W rights plus the Q Config-write right
/// (Phase 01 CP1, D-Q5), and no other capability. The shell it hosts is the
/// real `cellbox sh` over a session context.
fn shell_host_profile(route: LaunchRoute, target: &str) -> Option<LaunchProfile> {
    if route != LaunchRoute::Path || target != "/bin/cellbox" {
        return None;
    }
    Some(LaunchProfile::new(SHELL_EDGE, "shell-host-edge", false))
}
