//! Exact launch-edge profiles for kernel-authorized spawns.
//!
//! Authorization is by the exact `(caller identity, route, target path)` edge,
//! where the caller identity is the kernel-measured program name (see
//! [`CallerLaunchState::name`]), never a spawner-chosen task name, or by the
//! caller's signed launch role (ADR-0038, [`CallerLaunchState::role`]).
//! This is deliberately narrower than ambient `SpawnCap`: callers keep their
//! own lifecycle authority model, while child ceilings come from reviewed rows,
//! or, for a graphical-stack target, from the child's signed row class
//! (ADR-0039, [`ClassCeiling`]).

mod class_ceiling;
#[cfg(feature = "gui-apps")]
mod gui;
mod profiles;
mod targets;

#[cfg(test)]
mod tests;

pub use class_ceiling::{ClassCeiling, ClassEdge};

use crate::task::cap::{CapSet, Spawner};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LaunchRoute {
    Path,
    Elf,
    Mem,
    Pinned,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CallerLaunchState<'a> {
    /// Kernel-measured launch identity: `"init"` for the trusted init Cell, else
    /// the signed `__ViCell_image` program name of the caller's Cell, else empty.
    pub name: &'a str,
    /// Launch role from the signed `__ViCell_role` section of the same Cell
    /// root, under the same conditions as `name`; `None` otherwise and for init.
    pub role: Option<abi::launch_role::LaunchRole>,
    pub has_spawn: bool,
    pub has_supervisor: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LaunchProfile {
    /// Maximum authority a child on this exact reviewed edge may receive.
    /// This is deliberately independent of the caller capability snapshot used
    /// to authorize publication. `EMPTY` on a deferred edge, whose ceiling is
    /// `class_ceiling`.
    pub child_ceiling: CapSet,
    /// Set when the target has no kernel row: the ceiling is resolved from the
    /// child's signed row class at admission (ADR-0039).
    pub class_ceiling: Option<ClassCeiling>,
    pub denial_label: &'static str,
    pub requires_lifecycle_authority: bool,
}

impl LaunchProfile {
    pub(super) const fn new(
        child_ceiling: CapSet,
        denial_label: &'static str,
        requires_lifecycle_authority: bool,
    ) -> Self {
        Self {
            child_ceiling,
            class_ceiling: None,
            denial_label,
            requires_lifecycle_authority,
        }
    }

    /// An edge to `target` whose ceiling the child's row class decides, when
    /// `target` takes its row from a class (`catalog::is_class_path`).
    pub(super) fn deferred(
        target: &str,
        edge: ClassEdge,
        denial_label: &'static str,
        requires_lifecycle_authority: bool,
    ) -> Option<Self> {
        crate::catalog::is_class_path(target).then_some(Self {
            child_ceiling: CapSet::EMPTY,
            class_ceiling: Some(ClassCeiling::new(edge)),
            denial_label,
            requires_lifecycle_authority,
        })
    }

    /// How the loader bounds the child: the fixed ceiling, or the class
    /// ceiling it resolves after measuring the image.
    pub fn spawner(&self) -> Spawner {
        match self.class_ceiling {
            Some(ceiling) => Spawner::Class {
                ceiling,
                bound: None,
            },
            None => Spawner::Ceiling(self.child_ceiling),
        }
    }

    /// Whether `granted` fits this edge for a child whose believed row class
    /// is `class` (the Cell-session commit re-check).
    pub fn admits(&self, granted: CapSet, class: Option<abi::row_class::RowClass>) -> bool {
        let ceiling = match self.class_ceiling {
            Some(ceiling) => match ceiling.resolve(class) {
                Some(ceiling) => ceiling,
                None => return false,
            },
            None => self.child_ceiling,
        };
        granted.intersect(ceiling) == granted
    }
}

/// The edge `caller` holds for `(route, target)`. A caller holding a launch
/// role is judged by that role alone, never also by its program name, so a
/// role-table row can neither widen nor replace a named edge.
pub fn authorize(
    caller: CallerLaunchState<'_>,
    route: LaunchRoute,
    target: &str,
) -> Option<LaunchProfile> {
    let mut profile = match caller.role {
        Some(role) => role_edge(role, caller.has_spawn, route, target),
        None => named_edge(caller, route, target),
    }?;

    // SpawnFromElf carries caller-owned bytes and only an advisory path. Until
    // VFS can attest grant provenance, arbitrary bytes must not borrow a launch
    // profile that carries authority. Service-IPC tools use an empty ceiling;
    // capability-bearing ELF routes remain lifecycle-only. The S2-T/S2-W rights
    // do not count here: they were ambient to every ELF before that annex, so a
    // row holding only them stays reachable on this route (D-TW1). A deferred
    // ceiling carries the same rule to admission.
    if matches!(route, LaunchRoute::Elf) && !profile.requires_lifecycle_authority {
        if let Some(ceiling) = profile.class_ceiling.as_mut() {
            ceiling.capability_free_only = true;
        } else if profile.child_ceiling.without_observe_mutate() != CapSet::EMPTY {
            return None;
        }
    }

    Some(profile)
}

/// The edge a signed launch role selects (ADR-0038). Only a kernel with the
/// graphical stack honours roles.
fn role_edge(
    role: abi::launch_role::LaunchRole,
    has_spawn: bool,
    route: LaunchRoute,
    target: &str,
) -> Option<LaunchProfile> {
    #[cfg(feature = "gui-apps")]
    {
        gui::role_profile(role, has_spawn, route, target)
    }
    #[cfg(not(feature = "gui-apps"))]
    {
        let _ = (role, has_spawn, route, target);
        None
    }
}

/// The edge the caller's measured program name selects.
fn named_edge(
    caller: CallerLaunchState<'_>,
    route: LaunchRoute,
    target: &str,
) -> Option<LaunchProfile> {
    match caller.name {
        "init" if caller.has_spawn => profiles::init_profile(route, target),
        "fixture-launcher" if caller.has_spawn => profiles::fixture_launcher_profile(route, target),
        #[cfg(feature = "phase02-terminal-profile")]
        "phase02-session-parent" | "phase02-session-child" => {
            profiles::phase02_session_profile(caller.name, route, target)
        }
        "cellbox" => {
            #[cfg(feature = "phase02-terminal-profile")]
            if target == "/bin/phase02-session-parent" {
                return profiles::phase02_session_profile(caller.name, route, target);
            }
            #[cfg(feature = "phase03-filter-profile")]
            if target == "/bin/p03-filter" {
                return profiles::phase03_filter_profile(route, target);
            }
            profiles::cellbox_profile(route, target)
        }
        // Private Phase04 fixture: the shell-host edge for the test driver that
        // links the Terminal's SDK host. Never compiled into an ordinary image.
        #[cfg(feature = "phase04-driver-profile")]
        "phase04-terminal-driver" => profiles::phase04_driver_profile(route, target),
        // Dev image only: the SSH server hosts the interactive shell.
        #[cfg(feature = "dev-sshd-shell")]
        "sshd" => profiles::sshd_shell_profile(route, target),
        "pipe-test" => profiles::pipe_test_profile(route, target),
        "c-spawn" => profiles::c_spawn_profile(route, target),
        // Hypha binaries are signed as `hypha-core` / `hypha-tool-spawn` (the signer
        // strips only `service-`/`app-`/`driver-` from the artifact name).
        "hypha-core" if caller.has_spawn => profiles::hypha_profile(route, target),
        "hypha-tool-spawn" if caller.has_spawn => profiles::tool_spawn_profile(route, target),
        "dwc2-usb" if caller.has_spawn => profiles::dwc2_function_worker_profile(route, target),
        "backend-supervisor" if caller.has_spawn => {
            profiles::backend_supervisor_profile(route, target)
        }
        "recovery-authority" if caller.has_spawn => {
            profiles::recovery_authority_profile(route, target)
        }
        "c2c-render" if caller.has_spawn => profiles::render_worker_profile(route, target),
        "supervisor" if caller.has_spawn && caller.has_supervisor => {
            profiles::supervisor_profile(route, target)
        }
        "bench" | "capacity-probe" if caller.has_spawn => {
            profiles::pinned_profile(caller.name, route, target)
        }
        "periph-demo" => profiles::pinned_profile(caller.name, route, target),
        _ => None,
    }
}
