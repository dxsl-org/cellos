//! Launch edges selected by a signed launch role (ADR-0038 B1, `gui-apps`).
//!
//! Which program holds a role is signed data (`__ViCell_role`, written by the
//! signing tool from `config/launch-roles.toml`); what each role may start, and
//! with which child ceiling, is fixed here. [`super::authorize`] consults these
//! edges only when the feature is on, so a core kernel honours no role. The
//! graphical-stack targets carry no path here: their ceilings come from the
//! child's signed row class (ADR-0039).

use abi::launch_role::LaunchRole;

use super::profiles::{hypervisor_edge, reviewed_target, HYPERVISOR, SHELL_EDGE};
use super::{ClassEdge, LaunchProfile, LaunchRoute};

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

/// Ocel demand activation (Phase 13): the engine activator starts only images
/// whose signed class is an engine, on a document lease, never through the
/// boot plan. Each engine keeps its own boot row; domain admission
/// independently decides whether the artifact may run in a private root.
fn engine_activator_profile(route: LaunchRoute, target: &str) -> Option<LaunchProfile> {
    if !matches!(route, LaunchRoute::Path | LaunchRoute::Elf) {
        return None;
    }
    LaunchProfile::deferred(target, ClassEdge::Engine, "engine-activator-edge", true)
}

/// An app launcher starts reviewed applications with their reviewed ceiling.
fn app_launcher_profile(route: LaunchRoute, target: &str) -> Option<LaunchProfile> {
    match route {
        LaunchRoute::Path | LaunchRoute::Elf => reviewed_target(target, "app-launcher-edge", false),
        LaunchRoute::Mem | LaunchRoute::Pinned => None,
    }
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
