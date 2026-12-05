//! Launch edges of the graphical stack (`gui-apps` feature).
//!
//! The callers here are GUI programs: the desktop, the GUI Terminal, the
//! Tier 3 Chrome launcher and the Ocel activator. Each keeps exactly the edge
//! it had before the split; [`super::authorize`] dispatches to them only when
//! the feature is on, so a core kernel gives these caller names no edge.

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
    // reaches the demand engines (`activator_profile`).
    "/bin/activator",
];

/// The Ocel demand engines: the activator's alone, never init's (neither a
/// fixed edge nor autoload).
pub(super) const DEMAND_ENGINES: &[&str] = &["/bin/ocel-js", "/bin/ocel-quickjs", "/bin/ocel-pdf"];

/// Ocel demand activation (Phase 13): the `activator` Cell starts exactly the
/// fixed Tier 2 engine targets on a document lease, never through the boot
/// plan. Each engine keeps its own (empty) boot ceiling; domain admission
/// independently decides whether the artifact may run in a private root.
pub(super) fn activator_profile(route: LaunchRoute, target: &str) -> Option<LaunchProfile> {
    if !matches!(route, LaunchRoute::Path | LaunchRoute::Elf) || !DEMAND_ENGINES.contains(&target) {
        return None;
    }
    Some(LaunchProfile::new(
        boot_ceiling::boot_ceiling(target),
        "activator-engine-edge",
        true,
    ))
}

/// The desktop launches reviewed applications with their reviewed ceiling.
pub(super) fn desktop_profile(route: LaunchRoute, target: &str) -> Option<LaunchProfile> {
    let ceiling = match route {
        LaunchRoute::Path | LaunchRoute::Elf => reviewed_user_target_ceiling(target)?,
        LaunchRoute::Mem | LaunchRoute::Pinned => return None,
    };
    Some(LaunchProfile::new(ceiling, "desktop-launch-edge", false))
}

/// Tier 3 Chrome launcher (`chrome`, ADR-0017 §5d) may start exactly one
/// program: the hypervisor that runs its own Linux guest, on the
/// kernel-resolved path route, with the hypervisor's own reviewed ceiling and
/// nothing more.
pub(super) fn chrome_profile(route: LaunchRoute, target: &str) -> Option<LaunchProfile> {
    if route != LaunchRoute::Path || target != HYPERVISOR {
        return None;
    }
    Some(LaunchProfile::new(
        hypervisor_edge()?,
        "chrome-hypervisor-edge",
        false,
    ))
}

/// GUI Terminal (`terminal`) may run exactly one program: the multicall shell
/// `/bin/cellbox`, on the kernel-resolved path route. The child ceiling is
/// [`SHELL_EDGE`]: the pre-annex X/M/W rights plus the Q Config-write right
/// (Phase 01 CP1, D-Q5), and no other capability. The shell it hosts is the
/// real `cellbox sh` over a session context.
pub(super) fn terminal_profile(route: LaunchRoute, target: &str) -> Option<LaunchProfile> {
    if route != LaunchRoute::Path || target != "/bin/cellbox" {
        return None;
    }
    Some(LaunchProfile::new(SHELL_EDGE, "terminal-shell-edge", false))
}
