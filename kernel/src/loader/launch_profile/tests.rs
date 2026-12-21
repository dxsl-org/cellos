use crate::loader::boot_ceiling;

use super::{authorize, CallerLaunchState, LaunchProfile, LaunchRoute};
use crate::task::cap::CapSet;
use abi::launch_role::LaunchRole;
use abi::row_class::RowClass;

/// The kernel-row edge `caller` holds, leaving out deferred edges: those grant
/// nothing until the child's signed row class resolves them (ADR-0039), which
/// [`resolved`] and the class tests cover.
fn fixed_edge(
    caller: CallerLaunchState<'_>,
    route: LaunchRoute,
    target: &str,
) -> Option<LaunchProfile> {
    authorize(caller, route, target).filter(|profile| profile.class_ceiling.is_none())
}

/// The `(child ceiling, lifecycle authority)` the edge grants a child whose
/// believed row class is `class`: a fixed edge's own ceiling, or a deferred
/// edge's resolution. `None` when no spawn would be admitted.
fn resolved(
    caller: CallerLaunchState<'_>,
    route: LaunchRoute,
    target: &str,
    class: Option<RowClass>,
) -> Option<(CapSet, bool)> {
    let profile = authorize(caller, route, target)?;
    let ceiling = match profile.class_ceiling {
        Some(deferred) => deferred.resolve(class)?,
        None => profile.child_ceiling,
    };
    Some((ceiling, profile.requires_lifecycle_authority))
}

/// Every believed class, and no class.
fn classes() -> impl Iterator<Item = Option<RowClass>> {
    RowClass::ALL.into_iter().map(Some).chain([None])
}

/// Annex S2-T/S2-W D-TW1: every reviewed non-sandbox edge keeps X/M/W, so a
/// "capability-free" edge is exactly this; only the sandbox arm is EMPTY.
const LEGACY: CapSet = CapSet::LEGACY_OBSERVE_MUTATE;

fn caller(name: &'static str, has_spawn: bool, has_supervisor: bool) -> CallerLaunchState<'static> {
    CallerLaunchState {
        name,
        role: None,
        has_spawn,
        has_supervisor,
    }
}

/// A Cell whose signed image declares `role` and no program name.
fn holder(role: LaunchRole, has_spawn: bool, has_supervisor: bool) -> CallerLaunchState<'static> {
    CallerLaunchState {
        name: "",
        role: Some(role),
        has_spawn,
        has_supervisor,
    }
}

/// One holder of every launch role, for sweeps that must cover role edges.
fn role_holders(has_spawn: bool, has_supervisor: bool) -> [CallerLaunchState<'static>; 4] {
    LaunchRole::ALL.map(|role| holder(role, has_spawn, has_supervisor))
}

fn shell_edge(route: LaunchRoute, target: &str) -> LaunchProfile {
    fixed_edge(caller("cellbox", false, false), route, target)
        .expect("cellbox launch edge must exist")
}

/// Phase 13 + ADR-0039: only the engine activator starts an engine-class image,
/// on its boot row and with lifecycle authority; init, other callers and every
/// other class get nothing.
#[cfg(feature = "gui-apps")]
#[test]
fn engine_edges_belong_to_the_engine_activator_alone() {
    let activator = holder(LaunchRole::EngineActivator, true, false);
    for engine in ["/bin/ocel-js", "/bin/ocel-quickjs", "/bin/ocel-pdf"] {
        for class in classes() {
            let is_engine = matches!(
                class,
                Some(RowClass::DemandEngine | RowClass::BrowserEngine)
            );
            for route in [LaunchRoute::Path, LaunchRoute::Elf] {
                assert_eq!(
                    resolved(activator, route, engine, class),
                    is_engine.then_some((LEGACY, true)),
                    "{engine} {class:?}"
                );
                let no_spawn = holder(LaunchRole::EngineActivator, false, false);
                assert_eq!(resolved(no_spawn, route, engine, class), None);
                if is_engine {
                    assert_eq!(
                        resolved(caller("init", true, false), route, engine, class),
                        None
                    );
                }
                assert_eq!(
                    resolved(caller("ocel", false, false), route, engine, class),
                    None
                );
                // The program name alone no longer selects the edge (ADR-0038).
                assert_eq!(
                    resolved(caller("activator", true, false), route, engine, class),
                    None
                );
            }
            for route in [LaunchRoute::Mem, LaunchRoute::Pinned] {
                assert_eq!(resolved(activator, route, engine, class), None);
            }
            // A kernel row is never an engine, whatever class its image claims.
            for other in ["/bin/vfs", "/bin/cellbox"] {
                assert_eq!(
                    resolved(activator, LaunchRoute::Path, other, class),
                    None,
                    "{other}"
                );
            }
        }
    }
    assert!(fixed_edge(
        caller("ocel-pdf", true, false),
        LaunchRoute::Path,
        "/bin/vfs"
    )
    .is_none());
}

/// Phase 13: init's fixed rows after the VFS, each on its own boot ceiling.
#[test]
fn init_launches_the_cells_that_left_it_on_their_boot_rows() {
    let spawn = CapSet {
        spawn: true,
        ..LEGACY
    };
    let rows = [
        ("/bin/machine-pin", LEGACY),
        ("/bin/activator", spawn),
        ("/bin/fixture-launcher", spawn),
    ];
    // A core kernel (`gui-apps` off) has no activator row.
    for (target, ceiling) in rows
        .into_iter()
        .filter(|(target, _)| crate::catalog::expect_row(target))
    {
        for route in [LaunchRoute::Path, LaunchRoute::Elf] {
            let profile =
                fixed_edge(caller("init", true, false), route, target).expect("init edge exists");
            assert_eq!(profile.child_ceiling, ceiling, "{target}");
            assert!(profile.requires_lifecycle_authority);
        }
        // No other launcher reaches them: no reviewed user-target row.
        for name in ["cellbox", "fixture-launcher"] {
            assert!(
                fixed_edge(caller(name, true, false), LaunchRoute::Path, target).is_none(),
                "{name} -> {target}"
            );
        }
        for who in role_holders(true, false) {
            assert!(
                fixed_edge(who, LaunchRoute::Path, target).is_none(),
                "{:?} -> {target}",
                who.role
            );
        }
    }
}

/// Phase 13: the fixture launcher holds the fixture edges init held, with the
/// same ceilings; the Tier-2, export and grant-pair edges only under test-hooks.
#[test]
fn fixture_launcher_holds_the_former_init_fixture_edges() {
    let launcher = |target| {
        fixed_edge(
            caller("fixture-launcher", true, false),
            LaunchRoute::Path,
            target,
        )
    };
    for target in [
        "/bin/silo-test",
        "/bin/ai-test",
        "/bin/vfs-test",
        "/bin/srv-test",
        "/bin/std-smoke",
    ] {
        let profile = launcher(target).expect("boot test edge");
        assert_eq!(profile.child_ceiling, boot_ceiling::boot_ceiling(target));
        assert!(fixed_edge(
            caller("fixture-launcher", false, false),
            LaunchRoute::Path,
            target
        )
        .is_none());
    }
    for target in [
        "/bin/tier2-smoke",
        "/bin/tier2-exploit",
        "/bin/cpp-smoke",
        "/bin/tier2-rpc-provider",
        "/bin/tier2-rpc-driver",
        "/bin/edu-holder",
        "/bin/export-client",
        "/bin/silo",
        "/bin/net-broker",
    ] {
        #[cfg(feature = "test-hooks")]
        assert_eq!(
            launcher(target).map(|profile| profile.child_ceiling),
            Some(boot_ceiling::boot_ceiling(target)),
            "{target}"
        );
        #[cfg(not(feature = "test-hooks"))]
        assert!(launcher(target).is_none(), "{target}");
    }
    for target in ["/bin/vfs", "/bin/cellbox", "/bin/ocel-pdf", "/bin/curl"] {
        assert!(launcher(target).is_none(), "{target}");
    }
}

#[test]
fn shell_has_no_mem_launch_edge() {
    assert!(
        fixed_edge(
            caller("cellbox", false, false),
            LaunchRoute::Mem,
            "/mem/demo"
        )
        .is_none(),
        "shell mem launches must fail closed"
    );
}

/// The hypervisor holds `hypervisor + net_l2`, so only init, the shell's `hv`
/// and the Chrome launcher may start it: it has no generic user-target row that
/// the desktop route, Hypha's tool-spawn or init autoload would hand out.
#[test]
fn only_init_the_shell_and_chrome_reach_the_hypervisor() {
    assert_eq!(
        super::targets::reviewed_user_target_ceiling("/bin/hypervisor"),
        None
    );
    for name in ["hypha-tool-spawn", "files", "ocel", "desktop", "terminal"] {
        for route in [LaunchRoute::Path, LaunchRoute::Elf] {
            assert!(
                fixed_edge(caller(name, true, false), route, "/bin/hypervisor").is_none(),
                "{name} {route:?}"
            );
        }
    }
    for who in role_holders(true, false)
        .into_iter()
        .filter(|who| who.role != Some(LaunchRole::GuestLauncher))
    {
        for route in [LaunchRoute::Path, LaunchRoute::Elf] {
            assert!(
                fixed_edge(who, route, "/bin/hypervisor").is_none(),
                "{:?} {route:?}",
                who.role
            );
        }
    }
    assert!(fixed_edge(
        caller("cellbox", false, false),
        LaunchRoute::Elf,
        "/bin/hypervisor"
    )
    .is_none());
    let init = fixed_edge(
        caller("init", true, false),
        LaunchRoute::Path,
        "/bin/hypervisor",
    )
    .expect("init keeps its boot edge");
    assert_eq!(
        init.child_ceiling,
        boot_ceiling::boot_ceiling("/bin/hypervisor")
    );
}

/// Tier 3 is started on demand, so the shell carries the launch edge for the
/// hypervisor cell — with exactly the authority the init edge gives it, and
/// nothing else. A wider ceiling here would hand a user-typed command more than
/// the cell itself is allowed to hold.
#[test]
fn shell_can_launch_the_hypervisor_cell_with_only_its_own_authority() {
    let edge = shell_edge(LaunchRoute::Path, "/bin/hypervisor");
    assert_eq!(
        edge.child_ceiling,
        CapSet {
            hypervisor: true,
            net_l2: true,
            ..LEGACY
        },
        "the shell's hypervisor edge must grant hypervisor + raw frames and nothing else"
    );
    assert_eq!(
        edge.child_ceiling,
        boot_ceiling::boot_ceiling("/bin/hypervisor")
    );
}

/// Inbound sshd on demand: the shell reaches `/bin/sshd` only on the kernel-resolved
/// path route with sshd's own listen-only boot ceiling (`NET_LISTENER + LEGACY`);
/// caller-owned ELF routes and non-shell/non-init callers are refused.
#[test]
fn shell_can_launch_sshd_only_on_path_route_with_listen_only_ceiling() {
    let edge = shell_edge(LaunchRoute::Path, "/bin/sshd");
    assert_eq!(
        edge.child_ceiling,
        CapSet {
            net_listen: true,
            ..LEGACY
        }
    );
    assert_eq!(edge.child_ceiling, boot_ceiling::boot_ceiling("/bin/sshd"));
    assert!(!edge.requires_lifecycle_authority);
    for route in [LaunchRoute::Elf, LaunchRoute::Mem, LaunchRoute::Pinned] {
        assert!(
            fixed_edge(caller("cellbox", false, false), route, "/bin/sshd").is_none(),
            "{route:?}"
        );
    }
    for other in ["desktop", "terminal", "chrome", "hypha-core", "sshd"] {
        for route in [LaunchRoute::Path, LaunchRoute::Elf] {
            assert!(
                fixed_edge(caller(other, true, true), route, "/bin/sshd").is_none(),
                "{other} {route:?}"
            );
        }
    }
}

/// A guest launcher starts its guest's hypervisor with exactly the shell's
/// hypervisor edge, and nothing else: no other target, no other route.
#[cfg(feature = "gui-apps")]
#[test]
fn guest_launcher_can_launch_only_its_hypervisor_with_its_own_authority() {
    let chrome = holder(LaunchRole::GuestLauncher, true, false);
    let edge = fixed_edge(chrome, LaunchRoute::Path, "/bin/hypervisor")
        .expect("chrome must reach the hypervisor");
    assert_eq!(
        edge.child_ceiling,
        shell_edge(LaunchRoute::Path, "/bin/hypervisor").child_ceiling
    );
    assert!(fixed_edge(chrome, LaunchRoute::Elf, "/bin/hypervisor").is_none());
    for other in ["/bin/cellbox", "/bin/terminal", "/bin/net"] {
        assert!(
            fixed_edge(chrome, LaunchRoute::Path, other).is_none(),
            "{other}"
        );
    }
}

fn net_rights(c: CapSet) -> (bool, bool, bool, bool) {
    (c.net_resolve, c.net_connect, c.net_listen, c.net_l2)
}

/// Annex S2-N §5: each reviewed network worker edge carries exactly its grant,
/// the kernel-resolved path route keeps it, and the caller-owned ELF route
/// refuses it so arbitrary bytes cannot borrow a network right by path label.
#[test]
fn network_worker_edges_carry_only_their_grant() {
    let client = (true, true, false, false);
    let workers = [
        ("/bin/curl", client),
        ("/bin/wget", client),
        ("/bin/mqtt", client),
        ("/bin/ocel", client),
        ("/bin/llm-gateway", client),
        ("/bin/https-demo", client),
        ("/bin/robot-demo", client),
        ("/bin/posix-shim-test", client),
        ("/bin/http-smoke", client),
        ("/bin/lua-net", client),
        ("/bin/nc", (true, true, true, false)),
        ("/bin/net-broker", (true, true, true, false)),
        ("/bin/httpd", (false, false, true, false)),
    ];
    // A core kernel (`gui-apps` off) has no `/bin/ocel` row.
    for (target, want) in workers
        .into_iter()
        .filter(|(target, _)| crate::catalog::expect_row(target))
    {
        let edge = shell_edge(LaunchRoute::Path, target);
        assert_eq!(net_rights(edge.child_ceiling), want, "{target}");
        let path_request = CapSet::EMPTY.with_path_caps(target);
        assert_eq!(
            net_rights(path_request.intersect(edge.child_ceiling)),
            want,
            "{target}: request ∩ ceiling must keep the grant"
        );
        assert!(
            fixed_edge(caller("cellbox", false, false), LaunchRoute::Elf, target).is_none(),
            "{target}: caller-owned ELF must not borrow a network right"
        );
    }
    // The httpd edge holds nothing else.
    assert_eq!(
        shell_edge(LaunchRoute::Path, "/bin/httpd").child_ceiling,
        CapSet {
            net_listen: true,
            ..LEGACY
        }
    );
    // D-N2/D-N3: scripting runtimes and the user sandbox get no network right;
    // the sandbox (D-TW1) gets nothing at all.
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        assert_eq!(
            shell_edge(route, "/bin/lua").child_ceiling,
            LEGACY,
            "/bin/lua must hold only the legacy rights on {route:?}"
        );
        // The Python runtime keeps only VFS mutation: no task or memory observation.
        assert_eq!(
            shell_edge(route, "/bin/python").child_ceiling,
            CapSet {
                vfs_mutate: true,
                ..CapSet::EMPTY
            },
            "/bin/python must hold only vfs_mutate on {route:?}"
        );
    }
    for target in ["/apps/demo", "/data/bin/tool", "/home/user/app"] {
        for route in [LaunchRoute::Path, LaunchRoute::Elf] {
            assert_eq!(
                shell_edge(route, target).child_ceiling,
                CapSet::EMPTY,
                "{target} must stay capability-free on {route:?}"
            );
        }
    }
    // Init autoload reuses the same reviewed rows.
    let autoload = fixed_edge(caller("init", true, false), LaunchRoute::Path, "/bin/curl")
        .expect("reviewed network client may be autoloaded");
    assert_eq!(net_rights(autoload.child_ceiling), client);
    // Boot-started network services keep their grant on the init edge.
    let sshd = fixed_edge(caller("init", true, false), LaunchRoute::Path, "/bin/sshd")
        .expect("init sshd edge exists");
    assert_eq!(
        sshd.child_ceiling,
        CapSet {
            net_listen: true,
            ..LEGACY
        }
    );
}

/// User decision 2026-11-10 (annex S2-N §5 amendment): `/bin/lua-net` is the
/// same Lua binary installed a second time, and its reviewed ceiling is exactly
/// `NET_CLIENT` (resolve + connect, no listen, no L2) on the kernel-resolved path
/// route. The caller-owned ELF route is refused like every network client, so
/// bytes labelled `/bin/lua-net` borrow nothing; `/bin/lua` keeps no network
/// right on either route (D-N3 stays the default).
#[test]
fn lua_net_edge_is_exactly_net_client() {
    let net_client = CapSet {
        net_resolve: true,
        net_connect: true,
        ..LEGACY
    };
    let path = shell_edge(LaunchRoute::Path, "/bin/lua-net");
    assert_eq!(path.child_ceiling, net_client);
    let request = CapSet::EMPTY.with_path_caps("/bin/lua-net");
    assert_eq!(request.intersect(path.child_ceiling), net_client);
    assert_eq!(
        fixed_edge(
            caller("cellbox", false, false),
            LaunchRoute::Elf,
            "/bin/lua-net"
        ),
        None,
        "caller-owned ELF must not borrow the /bin/lua-net network right"
    );
    // The same bytes under the default name keep only the legacy rights.
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        let lua = shell_edge(route, "/bin/lua");
        assert_eq!(lua.child_ceiling, LEGACY, "{route:?}");
        assert_eq!(
            net_rights(
                CapSet::EMPTY
                    .with_path_caps("/bin/lua")
                    .intersect(lua.child_ceiling)
            ),
            (false, false, false, false),
            "{route:?}"
        );
    }
    // Every other caller that reaches the reviewed table sees the same row.
    let mut reviewed_callers = alloc::vec![caller("hypha-tool-spawn", true, false)];
    if cfg!(feature = "gui-apps") {
        reviewed_callers.push(holder(LaunchRole::AppLauncher, true, false));
    }
    for who in reviewed_callers {
        let edge = fixed_edge(who, LaunchRoute::Path, "/bin/lua-net").expect("reviewed table row");
        assert_eq!(
            edge.child_ceiling, net_client,
            "{} {:?}",
            who.name, who.role
        );
    }
    // Look-alike paths get no network row.
    for target in ["/bin/lua-net2", "/bin/lua-net/", "/bin/luanet"] {
        assert!(
            fixed_edge(caller("cellbox", false, false), LaunchRoute::Path, target).is_none(),
            "{target}"
        );
    }
    for target in ["/apps/lua-net", "/data/bin/lua-net", "/home/user/lua-net"] {
        assert_eq!(
            shell_edge(LaunchRoute::Path, target).child_ceiling,
            CapSet::EMPTY
        );
    }
    // A kernel-started copy has no boot row, exactly like `/bin/lua`.
    assert_eq!(boot_ceiling::lookup("/bin/lua-net"), None);
    assert_eq!(boot_ceiling::lookup("/bin/lua"), None);
}

/// Phase 09 D79-9 + KSSH K3: the second install path of the cellbox ELF is the
/// only shell edge with outbound client rights and the KMS SSH sign right. The
/// shell's own path holds none, the ELF route and every other caller are refused,
/// and nothing beyond the client pair and the sign right is granted.
#[test]
fn cellbox_ssh_edge_is_shell_only_path_only_client() {
    let edge = shell_edge(LaunchRoute::Path, "/bin/cellbox-ssh");
    assert_eq!(
        edge.child_ceiling,
        CapSet {
            net_resolve: true,
            net_connect: true,
            kms_ssh_sign: true,
            ..LEGACY
        }
    );
    assert_eq!(edge.child_ceiling, super::profiles::SSH_CLIENT_EDGE);
    let request = CapSet::EMPTY.with_path_caps("/bin/cellbox-ssh");
    assert_eq!(
        net_rights(request.intersect(edge.child_ceiling)),
        (true, true, false, false)
    );
    assert_eq!(
        net_rights(CapSet::EMPTY.with_path_caps("/bin/cellbox")),
        (false, false, false, false)
    );
    assert!(fixed_edge(
        caller("cellbox", false, false),
        LaunchRoute::Elf,
        "/bin/cellbox-ssh"
    )
    .is_none());
    for name in ["init", "cellbox-ssh"] {
        for route in [LaunchRoute::Path, LaunchRoute::Elf] {
            assert!(
                fixed_edge(caller(name, true, false), route, "/bin/cellbox-ssh").is_none(),
                "{name} must not launch /bin/cellbox-ssh on {route:?}"
            );
        }
    }
    for who in role_holders(true, false) {
        for route in [LaunchRoute::Path, LaunchRoute::Elf] {
            assert!(
                fixed_edge(who, route, "/bin/cellbox-ssh").is_none(),
                "{:?} must not launch /bin/cellbox-ssh on {route:?}",
                who.role
            );
        }
    }
}

/// KSSH K7: the admin cell's edge. Only the shell, only on the kernel-resolved path
/// route and only for `/bin/kms-ssh-admin`; the ceiling is the pre-annex X/M/W rights
/// plus the admin right (no network, no sign right, no Q), and no other caller or
/// route reaches the path.
#[test]
fn kms_ssh_admin_edge_is_shell_only_path_only_admin() {
    use super::profiles::KMS_SSH_ADMIN_EDGE;
    use abi::caller_identity::CALLER_FLAG_KMS_SSH_ADMIN;

    let edge = shell_edge(LaunchRoute::Path, "/bin/kms-ssh-admin");
    assert_eq!(
        edge.child_ceiling,
        CapSet {
            kms_ssh_admin: true,
            ..LEGACY
        }
    );
    assert_eq!(edge.child_ceiling, KMS_SSH_ADMIN_EDGE);
    assert_eq!(edge.denial_label, "cellbox-launch-edge");
    assert!(!edge.requires_lifecycle_authority);
    assert_eq!(net_rights(edge.child_ceiling), (false, false, false, false));
    assert!(!edge.child_ceiling.kms_ssh_sign && !edge.child_ceiling.config_write);
    assert!(!CapSet::path_mints_ptrust("/bin/kms-ssh-admin"));
    // The grant: request ∩ ceiling is the admin right and X/M/W, and flags are admin only.
    let request = CapSet::EMPTY.with_path_caps("/bin/kms-ssh-admin");
    let granted = request.intersect(edge.child_ceiling);
    assert_eq!(granted, KMS_SSH_ADMIN_EDGE);
    assert_eq!(granted.kms_caller_flags(), CALLER_FLAG_KMS_SSH_ADMIN);
    // The two KMS rights are never on one ceiling: the ssh edge has no admin, this edge no sign.
    let ssh = shell_edge(LaunchRoute::Path, "/bin/cellbox-ssh").child_ceiling;
    assert!(!ssh.kms_ssh_admin);
    assert!(!(edge.child_ceiling.kms_ssh_sign && edge.child_ceiling.kms_ssh_admin));
    assert_eq!(
        CapSet::EMPTY
            .with_path_caps("/bin/cellbox-ssh")
            .intersect(edge.child_ceiling)
            .kms_caller_flags(),
        0,
        "the ssh request meets nothing on the admin ceiling"
    );
    // The caller-owned ELF route and the memory/pinned routes are refused; so is every
    // caller other than the shell, on any route.
    for route in [LaunchRoute::Elf, LaunchRoute::Mem, LaunchRoute::Pinned] {
        assert!(
            fixed_edge(caller("cellbox", true, true), route, "/bin/kms-ssh-admin").is_none(),
            "{route:?}"
        );
    }
    for name in [
        "init",
        "kms",
        "cellbox-ssh",
        "kms-ssh-admin",
        "hypha-core",
        "hypha-tool-spawn",
    ] {
        for route in [
            LaunchRoute::Path,
            LaunchRoute::Elf,
            LaunchRoute::Mem,
            LaunchRoute::Pinned,
        ] {
            for (spawn, supervisor) in [(false, false), (true, false), (true, true)] {
                assert!(
                    fixed_edge(caller(name, spawn, supervisor), route, "/bin/kms-ssh-admin")
                        .is_none(),
                    "{name} must not launch /bin/kms-ssh-admin on {route:?}"
                );
                for who in role_holders(spawn, supervisor) {
                    assert!(
                        fixed_edge(who, route, "/bin/kms-ssh-admin").is_none(),
                        "{:?} must not launch /bin/kms-ssh-admin on {route:?}",
                        who.role
                    );
                }
            }
        }
    }
    // Near-miss and sandbox spellings of the path get no edge from the shell either.
    for path in [
        "/bin/kms-ssh-admin2",
        "/bin/kms-ssh-admi",
        "/bin/KMS-SSH-ADMIN",
        "bin/kms-ssh-admin",
        "/bin/kms-ssh-admin/",
        "/apps/kms-ssh-admin",
        "/data/bin/kms-ssh-admin",
        "/home/user/kms-ssh-admin",
    ] {
        for route in [LaunchRoute::Path, LaunchRoute::Elf] {
            if let Some(profile) = fixed_edge(caller("cellbox", false, false), route, path) {
                assert!(!profile.child_ceiling.kms_ssh_admin, "{path} {route:?}");
            }
        }
    }
}

#[test]
fn shell_reviewed_capability_free_edges_remain_empty() {
    let edges = [
        // Phase 02 ships this edge as part of the `cpp-freestanding` profile; a
        // silent drop here is what made its runner fail.
        (LaunchRoute::Path, "/bin/cpp-smoke"),
        (LaunchRoute::Elf, "/bin/cpp-smoke"),
        (LaunchRoute::Elf, "/bin/vfs-test"),
        (LaunchRoute::Path, "/bin/free"),
        (LaunchRoute::Elf, "/bin/free"),
        (LaunchRoute::Elf, "/bin/viui-demo"),
        (LaunchRoute::Path, "/bin/hotswap"),
        (LaunchRoute::Elf, "/bin/hotswap"),
    ];
    // A core kernel (`gui-apps` off) has no `/bin/viui-demo` row.
    for (route, target) in edges
        .into_iter()
        .filter(|(_, target)| crate::catalog::expect_row(target))
    {
        assert_eq!(
            shell_edge(route, target).child_ceiling,
            LEGACY,
            "{target} must remain capability-free on {route:?}"
        );
    }
    assert!(
        fixed_edge(
            caller("cellbox", false, false),
            LaunchRoute::Elf,
            "/bin/vfs"
        )
        .is_none(),
        "shell must not launch privileged services by path forgery"
    );
}

#[test]
fn pipe_test_has_only_its_capability_free_peer_edge() {
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        assert_eq!(
            fixed_edge(caller("pipe-test", false, false), route, "/bin/pipe-peer")
                .expect("pipe witness peer edge must exist")
                .child_ceiling,
            LEGACY
        );
    }
    assert!(
        fixed_edge(
            caller("pipe-test", false, false),
            LaunchRoute::Elf,
            "/bin/anything-else"
        )
        .is_none(),
        "the pipe witness must not gain an ambient launcher edge"
    );
}

#[test]
fn capacity_probe_path_grants_only_spawn_and_elf_is_denied() {
    assert_eq!(
        shell_edge(LaunchRoute::Path, "/bin/capacity-probe").child_ceiling,
        CapSet {
            spawn: true,
            ..LEGACY
        },
        "the denial probe needs only its declared SpawnPinned authority"
    );
    assert!(
        fixed_edge(
            caller("cellbox", false, false),
            LaunchRoute::Elf,
            "/bin/capacity-probe"
        )
        .is_none(),
        "caller-owned ELF bytes must not receive the denial probe's spawn authority"
    );
}

#[test]
fn bench_alone_may_pin_the_tier2_echo_peer() {
    let edge = fixed_edge(
        caller("bench", true, false),
        LaunchRoute::Pinned,
        "/bin/bench-peer-t2",
    )
    .expect("bench may pin its Tier-2 echo peer");
    assert_eq!(edge.child_ceiling, LEGACY);
    assert!(!edge.requires_lifecycle_authority);
    // Only the pinned route, and only with bench's declared spawn authority.
    for route in [LaunchRoute::Path, LaunchRoute::Elf, LaunchRoute::Mem] {
        assert!(
            fixed_edge(caller("bench", true, false), route, "/bin/bench-peer-t2").is_none(),
            "{route:?}"
        );
    }
    assert!(fixed_edge(
        caller("bench", false, false),
        LaunchRoute::Pinned,
        "/bin/bench-peer-t2"
    )
    .is_none());
    // No other caller reaches it on any route.
    for name in [
        "capacity-probe",
        "periph-demo",
        "cellbox",
        "init",
        "bench-probe",
        "bench-peer-t2",
    ] {
        for route in [
            LaunchRoute::Path,
            LaunchRoute::Elf,
            LaunchRoute::Mem,
            LaunchRoute::Pinned,
        ] {
            for (spawn, supervisor) in [(false, false), (true, false), (true, true)] {
                assert!(
                    fixed_edge(caller(name, spawn, supervisor), route, "/bin/bench-peer-t2")
                        .is_none(),
                    "{name} {route:?}"
                );
            }
        }
    }
}

#[test]
fn c_pthread_witness_has_no_process_lifecycle_authority() {
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        assert_eq!(
            shell_edge(route, "/bin/c-pthread").child_ceiling,
            LEGACY,
            "the pthread witness only creates in-cell tasks"
        );
    }
}

#[test]
fn c_spawn_adapter_has_only_its_capability_free_child_edge() {
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        assert_eq!(
            fixed_edge(caller("c-spawn", false, false), route, "/bin/c-spawn-child")
                .expect("the C spawn witness child edge must exist")
                .child_ceiling,
            LEGACY,
            "the launched child must hold no authority of its own on {route:?}"
        );
    }
    for target in [
        "/bin/pipe-peer",
        "/bin/init",
        "/bin/c-spawn",
        "/bin/c-spawn-child/../init",
    ] {
        assert!(
            fixed_edge(caller("c-spawn", false, false), LaunchRoute::Path, target).is_none(),
            "the C spawn adapter must not gain an ambient launcher edge to {target}"
        );
    }
}

#[test]
fn c_spawn_child_cannot_relaunch_anything() {
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        assert!(
            fixed_edge(
                caller("c-spawn-child", false, false),
                route,
                "/bin/c-spawn-child"
            )
            .is_none(),
            "the granted child must not hold a launch edge of its own on {route:?}"
        );
    }
}

#[test]
fn hardware_bus_demo_edges_are_class_scoped() {
    let sensor = shell_edge(LaunchRoute::Path, "/bin/sensor-demo");
    let spi = shell_edge(LaunchRoute::Path, "/bin/spi-demo");
    assert_eq!(
        sensor.child_ceiling.mmio_devices,
        crate::resource_registry::DEV_GPIO | crate::resource_registry::DEV_I2C
    );
    assert_eq!(
        spi.child_ceiling.mmio_devices,
        crate::resource_registry::DEV_GPIO | crate::resource_registry::DEV_SPI
    );
    assert_eq!(
        sensor.child_ceiling.mmio_devices & crate::resource_registry::DEV_SPI,
        0
    );
    assert_eq!(
        spi.child_ceiling.mmio_devices & crate::resource_registry::DEV_I2C,
        0
    );
}

#[test]
fn hotswap_cli_is_shell_only() {
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        assert!(
            fixed_edge(
                caller("hypha-tool-spawn", true, false),
                route,
                "/bin/hotswap"
            )
            .is_none(),
            "tool-spawn must not reach the shell-only hotswap CLI on {route:?}"
        );
        assert!(
            fixed_edge(caller("supervisor", true, true), route, "/bin/hotswap").is_none(),
            "supervisor must not relaunch the hotswap CLI on {route:?}"
        );
        assert!(
            fixed_edge(caller("init", true, false), route, "/bin/hotswap").is_none(),
            "non-shell launchers must not inherit the hotswap CLI edge on {route:?}"
        );
    }
}

/// S2c-min: the retained power-off worker is launchable from the shell by
/// path only, capability-free, and from no other caller.
#[test]
fn shutdown_worker_edge_is_shell_path_only_and_capability_free() {
    let edge = shell_edge(LaunchRoute::Path, "/bin/shutdown");
    assert_eq!(edge.child_ceiling, LEGACY);
    assert!(!edge.requires_lifecycle_authority);
    for route in [LaunchRoute::Elf, LaunchRoute::Mem, LaunchRoute::Pinned] {
        assert!(
            fixed_edge(caller("cellbox", false, false), route, "/bin/shutdown").is_none(),
            "shell must not reach /bin/shutdown on {route:?}"
        );
    }
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        for name in ["hypha-tool-spawn", "supervisor", "init", "shutdown"] {
            assert!(
                fixed_edge(
                    caller(name, true, name == "supervisor"),
                    route,
                    "/bin/shutdown"
                )
                .is_none(),
                "{name} must not inherit the /bin/shutdown edge on {route:?}"
            );
        }
        for who in role_holders(true, false) {
            assert!(
                fixed_edge(who, route, "/bin/shutdown").is_none(),
                "{:?} must not inherit the /bin/shutdown edge on {route:?}",
                who.role
            );
        }
    }
}

#[test]
fn capability_bearing_elf_route_requires_lifecycle_authority() {
    assert_eq!(
        fixed_edge(caller("init", true, false), LaunchRoute::Elf, "/bin/vfs")
            .expect("init lifecycle authority keeps the boot-service edge")
            .child_ceiling,
        boot_ceiling::boot_ceiling("/bin/vfs")
    );
    assert!(
        fixed_edge(
            caller("hypha-tool-spawn", true, false),
            LaunchRoute::Elf,
            "/bin/tool-spawn"
        )
        .is_none(),
        "caller-owned ELF bytes must not inherit spawn authority"
    );
}

#[test]
fn init_edge_reuses_boot_ceiling_for_boot_services() {
    let profile = fixed_edge(caller("init", true, false), LaunchRoute::Path, "/bin/vfs")
        .expect("init vfs edge exists");
    assert_eq!(
        profile.child_ceiling,
        boot_ceiling::boot_ceiling("/bin/vfs")
    );
    let kms = fixed_edge(caller("init", true, false), LaunchRoute::Path, "/bin/kms")
        .expect("init kms edge exists");
    assert_eq!(kms.child_ceiling, LEGACY);
}

#[test]
fn init_can_launch_bcm_display_with_its_boot_ceiling() {
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        let profile = fixed_edge(caller("init", true, false), route, "/bin/bcm-display")
            .expect("RPi3 init must be authorized to launch the BCM display driver");
        assert_eq!(
            profile.child_ceiling,
            boot_ceiling::boot_ceiling("/bin/bcm-display")
        );
        assert_eq!(
            profile.child_ceiling.mmio_devices,
            crate::resource_registry::DEV_DISPLAY
        );
        assert!(!profile.child_ceiling.pcie_driver);
    }
}

#[test]
fn hypha_fixed_edges_remain_exact() {
    let hypha = caller("hypha-core", true, false);
    let gateway = fixed_edge(hypha, LaunchRoute::Path, "/bin/llm-gateway")
        .expect("hypha llm-gateway edge exists");
    assert_eq!(
        net_rights(gateway.child_ceiling),
        (true, true, false, false)
    );
    assert!(
        fixed_edge(hypha, LaunchRoute::Elf, "/bin/llm-gateway").is_none(),
        "caller-owned ELF must not borrow the gateway's network right"
    );
    assert!(fixed_edge(hypha, LaunchRoute::Path, "/bin/tool-fs").is_some());
    assert!(fixed_edge(hypha, LaunchRoute::Path, "/bin/tool-sys").is_some());
    assert!(fixed_edge(hypha, LaunchRoute::Path, "/bin/tool-spawn").is_some());
    assert!(fixed_edge(hypha, LaunchRoute::Path, "/bin/vfs").is_none());
}

#[test]
fn supervisor_requires_supervisor_cap_for_hotswap_route() {
    assert!(
        fixed_edge(
            caller("supervisor", true, false),
            LaunchRoute::Path,
            "/bin/net"
        )
        .is_none(),
        "task name alone must not unlock supervisor hotswap"
    );
    assert!(fixed_edge(
        caller("supervisor", true, true),
        LaunchRoute::Path,
        "/bin/net"
    )
    .is_some());
}

#[test]
fn backend_supervisor_edge_is_exact_and_lifecycle_gated() {
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        let profile = fixed_edge(
            caller("backend-supervisor", true, false),
            route,
            "/bin/backend-worker",
        )
        .expect("the B0 supervisor must be able to launch its worker");
        assert_eq!(
            profile.child_ceiling, LEGACY,
            "the worker is capability-free on {route:?}"
        );
        assert!(
            profile.requires_lifecycle_authority,
            "the edge exists so a SpawnCap holder can watch and restart the child"
        );
    }

    assert!(
        fixed_edge(
            caller("backend-supervisor", false, false),
            LaunchRoute::Path,
            "/bin/backend-worker"
        )
        .is_none(),
        "a task named backend-supervisor without SpawnCap must not borrow the edge"
    );
    assert!(
        fixed_edge(
            caller("backend-supervisor", true, false),
            LaunchRoute::Path,
            "/bin/vfs"
        )
        .is_none(),
        "the edge is exact: the worker path only"
    );
    assert!(
        fixed_edge(
            caller("backend-supervisor", true, false),
            LaunchRoute::Mem,
            "/bin/backend-worker"
        )
        .is_none(),
        "no memory launch edge"
    );
}

#[test]
fn recovery_authority_edge_is_exact_and_lifecycle_gated() {
    use super::targets::reviewed_user_target_ceiling;
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        let profile = fixed_edge(
            caller("recovery-authority", true, false),
            route,
            "/bin/recovery-worker",
        )
        .expect("the state authority must be able to launch its worker");
        assert_eq!(
            profile.child_ceiling, LEGACY,
            "the worker is capability-free on {route:?}"
        );
        assert!(
            profile.requires_lifecycle_authority,
            "the edge exists so a SpawnCap holder can watch and restart the child"
        );
    }

    assert!(
        fixed_edge(
            caller("recovery-authority", false, false),
            LaunchRoute::Path,
            "/bin/recovery-worker"
        )
        .is_none(),
        "a task named recovery-authority without SpawnCap must not borrow the edge"
    );
    for target in [
        "/bin/recovery-client",
        "/bin/recovery-authority",
        "/bin/backend-worker",
        "/bin/vfs",
    ] {
        assert!(
            fixed_edge(
                caller("recovery-authority", true, false),
                LaunchRoute::Path,
                target
            )
            .is_none(),
            "the edge is exact: the worker path only, not {target}"
        );
    }
    assert!(
        fixed_edge(
            caller("recovery-authority", true, false),
            LaunchRoute::Mem,
            "/bin/recovery-worker"
        )
        .is_none(),
        "no memory launch edge"
    );
    assert!(
        reviewed_user_target_ceiling("/bin/recovery-authority").is_some_and(|caps| caps.spawn),
        "init must reach the authority with its SpawnCap intact"
    );
    for leaf in ["/bin/recovery-worker", "/bin/recovery-client"] {
        assert_eq!(reviewed_user_target_ceiling(leaf), Some(LEGACY), "{leaf}");
    }
}

#[test]
fn shell_reaches_the_backend_cells_with_the_intended_ceilings() {
    assert!(
        shell_edge(LaunchRoute::Path, "/bin/backend-supervisor")
            .child_ceiling
            .spawn,
        "the shell edge must not strip the supervisor's SpawnCap"
    );
    assert_eq!(
        shell_edge(LaunchRoute::Path, "/bin/backend-worker").child_ceiling,
        LEGACY,
        "the worker stays capability-free when launched by hand"
    );
}

#[test]
fn init_autoload_keeps_reviewed_application_ceiling_and_authority_gate() {
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        let echo = fixed_edge(caller("init", true, false), route, "/bin/echo")
            .expect("reviewed applications may be autoloaded");
        assert_eq!(echo.child_ceiling, LEGACY);
        assert!(echo.requires_lifecycle_authority);
        let bench = fixed_edge(caller("init", true, false), route, "/bin/bench")
            .expect("reviewed spawning application may be autoloaded");
        assert!(bench.child_ceiling.spawn);
        assert!(!bench.child_ceiling.block_io);
        assert!(!bench.child_ceiling.network);
        assert!(!bench.child_ceiling.hypervisor);
        assert!(fixed_edge(caller("init", false, false), route, "/bin/echo").is_none());
        assert!(fixed_edge(caller("init", true, false), route, "/bin/unreviewed-app").is_none());
    }
    for route in [LaunchRoute::Mem, LaunchRoute::Pinned] {
        assert!(fixed_edge(caller("init", true, false), route, "/bin/echo").is_none());
    }
}

#[test]
fn renderer_cannot_launch_privileged_or_unreviewed_children() {
    let renderer = caller("c2c-render", true, false);
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        for target in ["/bin/c2c-render-worker", "/bin/c2c-render-domain-worker"] {
            let worker = fixed_edge(renderer, route, target).unwrap();
            assert_eq!(worker.child_ceiling, LEGACY);
            assert!(worker.requires_lifecycle_authority);
            assert!(fixed_edge(caller("c2c-render", false, false), route, target).is_none());
        }
        for target in ["/bin/vfs", "/bin/net", "/bin/c2c-render", "/bin/unreviewed"] {
            assert!(fixed_edge(renderer, route, target).is_none());
        }
        for worker in ["c2c-render-worker", "c2c-render-domain-worker"] {
            for target in ["/bin/c2c-render-worker", "/bin/c2c-render-domain-worker"] {
                assert!(fixed_edge(caller(worker, true, false), route, target).is_none());
            }
        }
    }
    for route in [LaunchRoute::Mem, LaunchRoute::Pinned] {
        for target in ["/bin/c2c-render-worker", "/bin/c2c-render-domain-worker"] {
            assert!(fixed_edge(renderer, route, target).is_none());
        }
    }
    assert!(
        shell_edge(LaunchRoute::Path, "/bin/c2c-render")
            .child_ceiling
            .spawn
    );
    assert!(fixed_edge(
        caller("cellbox", false, false),
        LaunchRoute::Elf,
        "/bin/c2c-render"
    )
    .is_none());
}

#[cfg(feature = "gui-apps")]
#[test]
fn shell_host_owns_exactly_one_capability_free_cellbox_path_edge() {
    let terminal = holder(LaunchRole::ShellHost, false, false);
    let edge = fixed_edge(terminal, LaunchRoute::Path, "/bin/cellbox")
        .expect("shell host -> /bin/cellbox edge must exist");
    // X/M/W plus the Q Config-write right (Phase 01 CP1, D-Q5); nothing else.
    assert_eq!(edge.child_ceiling, SHELL_EDGE_Q);
    assert!(!edge.requires_lifecycle_authority);
    // The edge does not depend on caller lifecycle capabilities.
    assert_eq!(
        fixed_edge(
            holder(LaunchRole::ShellHost, true, true),
            LaunchRoute::Path,
            "/bin/cellbox"
        ),
        Some(edge)
    );
    for route in [LaunchRoute::Elf, LaunchRoute::Mem, LaunchRoute::Pinned] {
        assert!(
            fixed_edge(terminal, route, "/bin/cellbox").is_none(),
            "{route:?}"
        );
    }
    for target in [
        "/bin/ls",
        "/bin/cat",
        "/bin/echo",
        "/bin/ps",
        "/bin/vfs",
        "/bin/net",
        "/bin/shutdown",
        "/bin/kill",
        "/bin/terminal",
        "/bin/desktop",
        "/bin/unreviewed",
        "/bin/cellbox2",
        "/apps/cellbox",
    ] {
        for route in [
            LaunchRoute::Path,
            LaunchRoute::Elf,
            LaunchRoute::Mem,
            LaunchRoute::Pinned,
        ] {
            assert!(
                fixed_edge(terminal, route, target).is_none(),
                "shell host must not launch {target} on {route:?}"
            );
        }
    }
}

#[test]
fn phase04_driver_rows_are_feature_gated_and_exact() {
    let driver = caller("phase04-terminal-driver", false, false);
    let init = caller("init", true, false);
    #[cfg(feature = "phase04-driver-profile")]
    {
        let edge = fixed_edge(driver, LaunchRoute::Path, "/bin/cellbox")
            .expect("driver -> /bin/cellbox edge must exist under the fixture feature");
        assert_eq!(edge.child_ceiling, SHELL_EDGE_Q);
        assert!(!edge.requires_lifecycle_authority);
        let output_probe = fixed_edge(driver, LaunchRoute::Path, "/bin/echo")
            .expect("private driver may probe stock echo output grants");
        assert_eq!(output_probe.child_ceiling, LEGACY);
        assert!(!output_probe.requires_lifecycle_authority);
        for route in [LaunchRoute::Elf, LaunchRoute::Mem, LaunchRoute::Pinned] {
            assert!(
                fixed_edge(driver, route, "/bin/echo").is_none(),
                "{route:?}"
            );
        }
        for route in [LaunchRoute::Elf, LaunchRoute::Mem, LaunchRoute::Pinned] {
            assert!(
                fixed_edge(driver, route, "/bin/cellbox").is_none(),
                "{route:?}"
            );
        }
        for target in [
            "/bin/ls",
            "/bin/cat",
            "/bin/vfs",
            "/bin/terminal",
            "/bin/shutdown",
        ] {
            assert!(
                fixed_edge(driver, LaunchRoute::Path, target).is_none(),
                "{target}"
            );
        }
        // Init may start the driver on the path route and (as for every autoload entry)
        // the ELF route, never Mem/Pinned; the ceiling is empty either way and
        // lifecycle authority is required.
        for route in [LaunchRoute::Path, LaunchRoute::Elf] {
            let boot = fixed_edge(init, route, "/bin/phase04-terminal-driver")
                .expect("init -> driver edge must exist under the fixture feature");
            assert_eq!(boot.child_ceiling, LEGACY);
            assert!(boot.requires_lifecycle_authority);
            assert!(fixed_edge(
                caller("init", false, false),
                route,
                "/bin/phase04-terminal-driver"
            )
            .is_none());
        }
        for route in [LaunchRoute::Mem, LaunchRoute::Pinned] {
            assert!(
                fixed_edge(init, route, "/bin/phase04-terminal-driver").is_none(),
                "{route:?}"
            );
        }
        // The driver is no one else's launch target.
        for name in ["cellbox", "terminal", "desktop"] {
            assert!(
                fixed_edge(
                    caller(name, true, true),
                    LaunchRoute::Path,
                    "/bin/phase04-terminal-driver"
                )
                .is_none(),
                "{name}"
            );
        }
        for who in role_holders(true, true) {
            assert!(
                fixed_edge(who, LaunchRoute::Path, "/bin/phase04-terminal-driver").is_none(),
                "{:?}",
                who.role
            );
        }
    }
    #[cfg(not(feature = "phase04-driver-profile"))]
    {
        assert!(fixed_edge(driver, LaunchRoute::Path, "/bin/cellbox").is_none());
        assert!(fixed_edge(driver, LaunchRoute::Path, "/bin/echo").is_none());
        for route in [
            LaunchRoute::Path,
            LaunchRoute::Elf,
            LaunchRoute::Mem,
            LaunchRoute::Pinned,
        ] {
            assert!(
                fixed_edge(init, route, "/bin/phase04-terminal-driver").is_none(),
                "{route:?}"
            );
        }
    }
}

/// `dev-sshd-shell`: sshd reaches exactly `/bin/cellbox` on the path route with the
/// shell ceiling; without the feature it reaches nothing.
#[test]
fn sshd_shell_edge_is_feature_gated_and_exact() {
    let sshd = caller("sshd", false, false);
    let sshd_spawn = caller("sshd", true, true);
    #[cfg(feature = "dev-sshd-shell")]
    for who in [sshd, sshd_spawn] {
        let edge = fixed_edge(who, LaunchRoute::Path, "/bin/cellbox")
            .expect("sshd -> /bin/cellbox edge under dev-sshd-shell");
        assert_eq!(edge.child_ceiling, SHELL_EDGE_Q);
        assert!(!edge.requires_lifecycle_authority);
        assert!(!edge.child_ceiling.kms_ssh_sign && !edge.child_ceiling.kms_ssh_admin);
        for route in [LaunchRoute::Elf, LaunchRoute::Mem, LaunchRoute::Pinned] {
            assert!(
                fixed_edge(who, route, "/bin/cellbox").is_none(),
                "{route:?}"
            );
        }
    }
    #[cfg(not(feature = "dev-sshd-shell"))]
    for who in [sshd, sshd_spawn] {
        assert!(fixed_edge(who, LaunchRoute::Path, "/bin/cellbox").is_none());
    }
    for who in [sshd, sshd_spawn] {
        for target in [
            "/bin/cellbox-ssh",
            "/bin/kms-ssh-admin",
            "/bin/sshd",
            "/bin/echo",
            "/bin/lua",
            "/bin/terminal",
            "/data/bin/cellbox",
            "/apps/cellbox",
        ] {
            for route in [
                LaunchRoute::Path,
                LaunchRoute::Elf,
                LaunchRoute::Mem,
                LaunchRoute::Pinned,
            ] {
                assert!(
                    fixed_edge(who, route, target).is_none(),
                    "{route:?} {target}"
                );
            }
        }
    }
}

/// `pre` with the three S2-T/S2-W rights ORed in.
fn with_legacy(pre: CapSet) -> CapSet {
    CapSet {
        observe_tasks: true,
        observe_memory: true,
        vfs_mutate: true,
        ..pre
    }
}

/// Annex S2-T/S2-W §7 census check: every reviewed target row that existed
/// before the annex keeps its exact pre-change ceiling plus X/M/W, row by row,
/// and the sandbox default arm stays EMPTY. The `pre` values are the table as
/// it stood before the annex; a row missing the constant fails here by name.
#[test]
fn every_pre_annex_target_row_keeps_observe_mutate() {
    use super::targets::reviewed_user_target_ceiling;
    use crate::resource_registry::{DEV_GPIO, DEV_I2C, DEV_SPI, DEV_UART};

    let none = CapSet::EMPTY;
    let client = CapSet {
        net_resolve: true,
        net_connect: true,
        ..CapSet::EMPTY
    };
    let peer = CapSet {
        net_listen: true,
        ..client
    };
    let spawn = CapSet {
        spawn: true,
        ..CapSet::EMPTY
    };
    let mmio = |mmio_devices| CapSet {
        mmio_devices,
        ..CapSet::EMPTY
    };
    let mut rows: alloc::vec::Vec<(&str, CapSet)> = [
        "/bin/adc-demo",
        "/bin/ai-test",
        "/bin/bench-probe",
        "/bin/c2c-render-worker",
        "/bin/c2c-render-domain-worker",
        "/bin/can-demo",
        "/bin/cat",
        "/bin/cfi-test",
        "/bin/c-pthread",
        "/bin/cpp-smoke",
        "/bin/tls-test",
        "/bin/futex-test",
        "/bin/pipe-test",
        "/bin/pipe-peer",
        "/bin/c-spawn",
        "/bin/backend-worker",
        "/bin/recovery-worker",
        "/bin/recovery-client",
        "/bin/doom",
        "/bin/echo",
        "/bin/free",
        "/bin/gpio-test-rv",
        "/bin/input-test",
        "/bin/window-policy-probe",
        "/bin/ls",
        "/bin/ps",
        "/bin/robot-dashboard",
        "/bin/viui-demo",
        "/bin/tetris",
        "/bin/tetris-c",
        "/bin/tetris-lua",
        "/bin/vfs-test",
        "/bin/wx-test",
        "/bin/tier2-exploit",
        "/bin/tier2-smoke",
        "/bin/tier2-rpc-provider",
        "/bin/tier2-rpc-driver",
        "/bin/std-smoke",
        "/bin/desktop",
        "/bin/ocel-js",
        "/bin/ocel-quickjs",
        "/bin/ocel-pdf",
        "/bin/chrome",
        "/bin/vm-runner",
        "/bin/files",
        "/bin/terminal",
        "/bin/lua",
        "/bin/tool-fs",
        "/bin/tool-sys",
    ]
    .into_iter()
    .map(|path| (path, none))
    .collect();
    for path in [
        "/bin/curl",
        "/bin/wget",
        "/bin/mqtt",
        "/bin/ocel",
        "/bin/llm-gateway",
        "/bin/https-demo",
        "/bin/posix-shim-test",
        "/bin/lua-net",
    ] {
        rows.push((path, client));
    }
    for path in [
        "/bin/bench",
        "/bin/c2c-render",
        "/bin/capacity-probe",
        "/bin/hypha",
        "/bin/tool-spawn",
        "/bin/backend-supervisor",
        "/bin/hotswap-demo-v1",
        "/bin/hotswap-demo-v2",
        "/bin/recovery-authority",
    ] {
        rows.push((path, spawn));
    }
    rows.extend([
        ("/bin/nc", peer),
        (
            "/bin/httpd",
            CapSet {
                net_listen: true,
                ..CapSet::EMPTY
            },
        ),
        (
            "/bin/net-broker",
            CapSet {
                network: true,
                ..peer
            },
        ),
        (
            "/bin/dwc2-usb",
            CapSet {
                usb_driver: true,
                ..CapSet::EMPTY
            },
        ),
        ("/bin/periph-demo", mmio(DEV_GPIO | DEV_UART)),
        ("/bin/periph-test", mmio(DEV_GPIO | DEV_UART)),
        ("/bin/pwm-demo", mmio(DEV_GPIO)),
        ("/bin/sensor-demo", mmio(DEV_GPIO | DEV_I2C)),
        ("/bin/spi-demo", mmio(DEV_GPIO | DEV_SPI)),
        (
            "/bin/robot-demo",
            CapSet {
                network: true,
                mmio_devices: DEV_GPIO,
                ..client
            },
        ),
    ]);
    // A core kernel (`gui-apps` off) has no row for the graphical stack.
    rows.retain(|(path, _)| crate::catalog::expect_row(path));
    for (path, pre) in rows {
        assert_eq!(
            reviewed_user_target_ceiling(path),
            Some(with_legacy(pre)),
            "{path}: the pre-annex row must keep its ceiling plus X/M/W"
        );
    }
    // The one narrowed row: the Python runtime runs untrusted code and keeps
    // only VFS mutation (no X/M).
    assert_eq!(
        reviewed_user_target_ceiling("/bin/python"),
        Some(CapSet {
            vfs_mutate: true,
            ..CapSet::EMPTY
        })
    );
    for path in [
        "/apps/demo",
        "/data/bin/tool",
        "/data/bin/s2tw-probe",
        "/home/user/app",
    ] {
        assert_eq!(
            reviewed_user_target_ceiling(path),
            Some(CapSet::EMPTY),
            "{path}"
        );
    }
    assert_eq!(reviewed_user_target_ceiling("/bin/unreviewed"), None);
}

/// The same census for the boot-ceiling table: each pre-annex row keeps its
/// exact authority plus X/M/W; the sandbox arm stays EMPTY and unknown paths
/// stay unlisted. The boot self-test runs on the host too.
#[test]
fn every_pre_annex_boot_row_keeps_observe_mutate() {
    use crate::resource_registry::{DEV_DISPLAY, DEV_GPIO, DEV_I2C, DEV_SPI, DEV_UART};

    let pcie = CapSet {
        pcie_driver: true,
        mmio_devices: DEV_DISPLAY,
        ..CapSet::EMPTY
    };
    let mut rows: alloc::vec::Vec<(&str, CapSet)> = alloc::vec![
        (
            "/bin/init",
            CapSet {
                block_io: true,
                network: true,
                spawn: true,
                hypervisor: true,
                mmio_devices: DEV_GPIO | DEV_UART | DEV_I2C | DEV_SPI | DEV_DISPLAY,
                block_regions: 0b1111,
                pcie_driver: true,
                supervisor: true,
                usb_driver: true,
                serial_port: true,
                ..CapSet::EMPTY
            },
        ),
        (
            "/bin/platform",
            CapSet {
                platform: true,
                ..CapSet::EMPTY
            },
        ),
        (
            "/bin/vfs",
            CapSet {
                block_io: true,
                block_regions: 0b1111,
                ..CapSet::EMPTY
            },
        ),
        (
            "/bin/net",
            CapSet {
                network: true,
                ..CapSet::EMPTY
            },
        ),
        (
            "/bin/net-broker",
            CapSet {
                network: true,
                net_resolve: true,
                net_connect: true,
                net_listen: true,
                ..CapSet::EMPTY
            },
        ),
        (
            "/bin/supervisor",
            CapSet {
                spawn: true,
                supervisor: true,
                ..CapSet::EMPTY
            },
        ),
        (
            "/bin/silo",
            CapSet {
                hypervisor: true,
                ..CapSet::EMPTY
            },
        ),
        (
            "/bin/hypervisor",
            CapSet {
                hypervisor: true,
                net_l2: true,
                ..CapSet::EMPTY
            },
        ),
        (
            "/bin/xhci",
            CapSet {
                usb_driver: true,
                ..pcie
            },
        ),
        (
            "/bin/serial",
            CapSet {
                serial_port: true,
                ..CapSet::EMPTY
            },
        ),
        (
            "/bin/bcm-display",
            CapSet {
                mmio_devices: DEV_DISPLAY,
                ..CapSet::EMPTY
            },
        ),
        (
            "/bin/dwc2-usb",
            CapSet {
                spawn: true,
                usb_driver: true,
                ..CapSet::EMPTY
            },
        ),
        (
            "/bin/sshd",
            CapSet {
                net_listen: true,
                ..CapSet::EMPTY
            },
        ),
        // Phase 01 CP1 (D-Q5): the boot shell row additionally carries Q, and
        // SpawnCap since 2026-12-12.
        (
            "/bin/cellbox",
            CapSet {
                spawn: true,
                config_write: true,
                ..CapSet::EMPTY
            },
        ),
    ];
    for path in [
        "/bin/block",
        "/bin/nvme",
        "/bin/e1000",
        "/bin/e1000e",
        "/bin/igb",
        "/bin/virtio-net",
        "/bin/virtio-gpu",
        "/bin/input",
        "/bin/ahci",
        "/bin/virtio-scsi",
        "/bin/virtio-snd",
        "/bin/vmxnet3",
        "/bin/pvscsi",
    ] {
        rows.push((path, pcie));
    }
    for path in [
        "/bin/lan9514",
        "/bin/ocel",
        "/bin/ocel-js",
        "/bin/ocel-quickjs",
        "/bin/ocel-pdf",
        "/bin/chrome",
        "/bin/vm-runner",
        "/bin/files",
        "/bin/terminal",
        "/bin/config",
        "/bin/compositor",
        "/bin/fb-console",
        "/bin/kms",
        "/bin/silo-test",
        "/bin/vfs-test",
        "/bin/srv-test",
        "/bin/std-smoke",
        "/bin/desktop",
        "/bin/tier2-exploit",
        "/bin/tier2-smoke",
        "/bin/cpp-smoke",
        "/bin/tier2-rpc-provider",
        "/bin/tier2-rpc-driver",
    ] {
        rows.push((path, CapSet::EMPTY));
    }
    // A core kernel (`gui-apps` off) has no row for the graphical stack.
    rows.retain(|(path, _)| crate::catalog::expect_row(path));
    for (path, pre) in rows {
        assert_eq!(
            boot_ceiling::lookup(path),
            Some(with_legacy(pre)),
            "{path}: the pre-annex boot row must keep its ceiling plus X/M/W"
        );
    }
    for path in ["/apps/demo", "/data/bin/tool", "/home/user/app"] {
        assert_eq!(boot_ceiling::lookup(path), Some(CapSet::EMPTY), "{path}");
    }
    assert_eq!(boot_ceiling::lookup("/bin/no-such-cell"), None);
    assert!(
        boot_ceiling::self_test(),
        "boot-ceiling self-test must hold on the host"
    );
}

/// Annex S2-T/S2-W §6/E1: the private `/bin/s2tw-probe` positive-control row
/// holds exactly X/M/W under the fixture feature and does not exist otherwise,
/// while the same binary at the sandbox path gets nothing on either route.
#[test]
fn s2tw_probe_fixture_row_is_feature_gated() {
    for route in [LaunchRoute::Path, LaunchRoute::Elf] {
        assert_eq!(
            shell_edge(route, "/data/bin/s2tw-probe").child_ceiling,
            CapSet::EMPTY,
            "{route:?}"
        );
        let control = fixed_edge(caller("cellbox", false, false), route, "/bin/s2tw-probe");
        #[cfg(feature = "phase04-driver-profile")]
        assert_eq!(control.map(|p| p.child_ceiling), Some(LEGACY), "{route:?}");
        #[cfg(not(feature = "phase04-driver-profile"))]
        assert!(control.is_none(), "{route:?}");
    }
}

/// The caller-owned-ELF gate counts the S2-T/S2-W rights as no authority (they
/// were ambient before the annex), but still refuses every other right.
#[test]
fn elf_route_ignores_only_the_legacy_rights() {
    for target in [
        "/bin/echo",
        "/bin/free",
        "/bin/ps",
        "/bin/vfs-test",
        "/bin/hotswap",
    ] {
        assert_eq!(
            fixed_edge(caller("cellbox", false, false), LaunchRoute::Elf, target)
                .map(|p| p.child_ceiling),
            Some(LEGACY),
            "{target}"
        );
    }
    for target in [
        "/bin/curl",
        "/bin/httpd",
        "/bin/capacity-probe",
        "/bin/periph-demo",
    ] {
        assert!(
            fixed_edge(caller("cellbox", false, false), LaunchRoute::Elf, target).is_none(),
            "{target}"
        );
    }
}

/// The shell-hosting ceiling of Phase 01 CP1 (D-Q5): X/M/W plus Q, plus the
/// shell's SpawnCap (2026-12-12).
const SHELL_EDGE_Q: CapSet = CapSet {
    spawn: true,
    config_write: true,
    ..LEGACY
};

/// Phase 01 CP1 (Q) grant table: only the three shell-hosting edges carry
/// `config_write` — the init boot row, the GUI terminal edge and the private
/// driver edge — and only `/bin/cellbox` requests it, so request ∩ ceiling
/// yields Q there and nowhere else.
#[test]
fn config_write_is_held_only_by_the_shell_edges() {
    use super::targets::reviewed_user_target_ceiling;

    let request = CapSet::EMPTY.with_path_caps("/bin/cellbox");
    assert!(request.config_write, "/bin/cellbox requests Q");
    // Boot row and shell-host edge are the same ceiling; a core kernel has no
    // shell-host edge at all.
    assert_eq!(boot_ceiling::lookup("/bin/cellbox"), Some(SHELL_EDGE_Q));
    let terminal = fixed_edge(
        holder(LaunchRole::ShellHost, false, false),
        LaunchRoute::Path,
        "/bin/cellbox",
    );
    if cfg!(feature = "gui-apps") {
        let terminal = terminal.expect("shell host -> /bin/cellbox edge");
        assert_eq!(terminal.child_ceiling, SHELL_EDGE_Q);
        assert!(request.intersect(terminal.child_ceiling).config_write);
    } else {
        assert!(terminal.is_none(), "a core kernel has no shell-host edge");
    }
    let init = fixed_edge(
        caller("init", true, false),
        LaunchRoute::Path,
        "/bin/cellbox",
    )
    .expect("init -> /bin/cellbox edge");
    assert_eq!(init.child_ceiling, SHELL_EDGE_Q);

    // No other path requests Q, the ssh install of the same ELF included.
    for path in [
        "/bin/cellbox-ssh",
        "/bin/config",
        "/bin/init",
        "/bin/lua",
        "/bin/python",
        "/bin/p03-filter",
        "/bin/terminal",
        "/bin/cellbox2",
        "/apps/cellbox",
        "/data/bin/cellbox",
        "/home/user/cellbox",
    ] {
        assert!(!CapSet::EMPTY.with_path_caps(path).config_write, "{path}");
    }
    // The shell's own child edges never carry Q.
    let ssh = shell_edge(LaunchRoute::Path, "/bin/cellbox-ssh");
    assert!(!ssh.child_ceiling.config_write);
    for target in [
        "/bin/echo",
        "/bin/curl",
        "/bin/hotswap",
        "/bin/shutdown",
        "/bin/lua",
    ] {
        if let Some(profile) =
            fixed_edge(caller("cellbox", false, false), LaunchRoute::Path, target)
        {
            assert!(!profile.child_ceiling.config_write, "{target}");
        }
    }
    for target in [
        "/bin/curl",
        "/bin/echo",
        "/bin/terminal",
        "/bin/python",
        "/apps/demo",
    ] {
        if let Some(ceiling) = reviewed_user_target_ceiling(target) {
            assert!(!ceiling.config_write, "{target}");
        }
    }
    // Q is not P-TRUST and is not one of the ELF-gate-exempt legacy rights.
    assert!(!CapSet::path_mints_ptrust("/bin/cellbox"));
    assert_eq!(SHELL_EDGE_Q.without_ptrust(), SHELL_EDGE_Q);
    assert_eq!(
        SHELL_EDGE_Q.without_observe_mutate(),
        CapSet {
            spawn: true,
            config_write: true,
            ..CapSet::EMPTY
        }
    );
}

/// KSSH K3 grant table (`k3-cp1.md` §4.5, §8) extended by KSSH K7: `kms_ssh_sign` can
/// be non-false only when the path is exactly `/bin/cellbox-ssh` (request) AND the
/// spawn edge is the shell's reviewed `SSH_CLIENT_EDGE` (ceiling); `kms_ssh_admin`
/// only when the path is exactly `/bin/kms-ssh-admin` AND the edge is the shell's
/// reviewed `KMS_SSH_ADMIN_EDGE`. The shared `NET_CLIENT` ceiling of curl, wget, mqtt,
/// ocel, llm-gateway, https-demo and robot-demo does not carry either, no boot row
/// carries either, and no edge, boot row or request carries both rights.
#[test]
fn kms_ssh_sign_is_held_only_by_the_ssh_edge() {
    use super::profiles::SSH_CLIENT_EDGE;
    use super::targets::{reviewed_user_target_ceiling, NET_CLIENT};
    use abi::caller_identity::CALLER_FLAG_KMS_SSH_SIGN;

    // The constant is the shared client ceiling plus the one right, and the shared
    // ceiling itself is unchanged.
    assert_eq!(
        SSH_CLIENT_EDGE,
        CapSet {
            net_resolve: true,
            net_connect: true,
            kms_ssh_sign: true,
            ..LEGACY
        }
    );
    assert_eq!(
        NET_CLIENT,
        CapSet {
            net_resolve: true,
            net_connect: true,
            ..LEGACY
        }
    );
    assert!(!NET_CLIENT.kms_ssh_sign && !NET_CLIENT.kms_ssh_admin);
    assert_eq!(SSH_CLIENT_EDGE.without_ptrust(), SSH_CLIENT_EDGE);
    assert_eq!(
        SSH_CLIENT_EDGE.without_observe_mutate(),
        CapSet {
            net_resolve: true,
            net_connect: true,
            kms_ssh_sign: true,
            ..CapSet::EMPTY
        }
    );
    assert!(!CapSet::path_mints_ptrust("/bin/cellbox-ssh"));

    // The one grant: request ∩ edge ceiling holds the sign right, the client pair
    // and X/M/W, and nothing else (no Q, no admin).
    let ssh_request = CapSet::EMPTY.with_path_caps("/bin/cellbox-ssh");
    let granted =
        ssh_request.intersect(shell_edge(LaunchRoute::Path, "/bin/cellbox-ssh").child_ceiling);
    assert_eq!(
        granted,
        CapSet {
            net_resolve: true,
            net_connect: true,
            kms_ssh_sign: true,
            ..LEGACY
        }
    );
    assert_eq!(granted.kms_caller_flags(), CALLER_FLAG_KMS_SSH_SIGN);

    // The `NET_CLIENT` targets keep their client pair and gain no KMS right.
    for target in [
        "/bin/curl",
        "/bin/wget",
        "/bin/mqtt",
        "/bin/ocel",
        "/bin/llm-gateway",
        "/bin/https-demo",
        "/bin/robot-demo",
    ]
    .into_iter()
    .filter(|path| crate::catalog::expect_row(path))
    {
        let ceiling = shell_edge(LaunchRoute::Path, target).child_ceiling;
        assert_eq!(net_rights(ceiling), (true, true, false, false), "{target}");
        assert_eq!(ceiling.kms_caller_flags(), 0, "{target}");
        let kept = CapSet::EMPTY.with_path_caps(target).intersect(ceiling);
        assert_eq!(kept.kms_caller_flags(), 0, "{target}");
    }

    // Sweep every catalog row and every path literal of the launch edges (plus the
    // near-miss and sandbox spellings of the two KMS paths) against every caller
    // name, caller capability combination and route.
    fn quoted_paths(src: &str) -> Vec<&str> {
        let mut found = Vec::new();
        let mut rest = src;
        while let Some(start) = rest.find("\"/") {
            let tail = &rest[start + 1..];
            let Some(end) = tail.find('"') else { break };
            let literal = &tail[..end];
            if literal.len() > 1 && !literal.contains(char::is_whitespace) {
                found.push(literal);
            }
            rest = &tail[end + 1..];
        }
        found
    }
    let mut paths: Vec<&str> = crate::catalog::rows().map(|row| row.path).collect();
    paths.extend(quoted_paths(include_str!("profiles.rs")));
    paths.extend(quoted_paths(include_str!("gui.rs")));
    paths.extend([
        "/bin/cellbox-ssh",
        "/bin/cellbox-ssh2",
        "/bin/cellbox-sshd",
        "/bin/kms-ssh-admin",
        "/bin/kms-ssh-admin2",
        "/bin/kms",
        "/mem/cellbox-ssh",
        "/apps/cellbox-ssh",
        "/data/bin/cellbox-ssh",
        "/home/user/cellbox-ssh",
        "/apps/kms-ssh-admin",
        "/data/bin/kms-ssh-admin",
        "/home/user/kms-ssh-admin",
    ]);
    assert!(
        paths.len() > 100,
        "the sweep must cover the reviewed tables"
    );
    assert!(paths.contains(&"/bin/cellbox-ssh") && paths.contains(&"/bin/curl"));

    let callers = [
        "init",
        "cellbox",
        "terminal",
        "desktop",
        "chrome",
        "activator",
        "pipe-test",
        "c-spawn",
        "hypha-core",
        "hypha-tool-spawn",
        "dwc2-usb",
        "backend-supervisor",
        "recovery-authority",
        "c2c-render",
        "supervisor",
        "bench",
        "capacity-probe",
        "periph-demo",
        "phase02-session-parent",
        "phase02-session-child",
        "phase04-terminal-driver",
        "cellbox-ssh",
        "kms",
        "no-such-caller",
    ];
    let mut ssh_edges = 0;
    let mut admin_edges = 0;
    for path in paths {
        // Request side: exactly the two spellings, nothing nearby.
        let request = CapSet::EMPTY.with_path_caps(path);
        assert_eq!(request.kms_ssh_sign, path == "/bin/cellbox-ssh", "{path}");
        assert_eq!(
            request.kms_ssh_admin,
            path == "/bin/kms-ssh-admin",
            "{path}"
        );
        // No boot row and no reviewed generic target carries either right.
        let boot = boot_ceiling::boot_ceiling(path);
        assert_eq!(boot.kms_caller_flags(), 0, "boot row {path}");
        assert!(!request.intersect(boot).kms_ssh_sign && !request.intersect(boot).kms_ssh_admin);
        if let Some(ceiling) = reviewed_user_target_ceiling(path) {
            assert_eq!(ceiling.kms_caller_flags(), 0, "reviewed target {path}");
        }
        // Edge side: only (shell, kernel-resolved path, /bin/cellbox-ssh).
        for has_spawn in [false, true] {
            for has_supervisor in [false, true] {
                let mut whos: Vec<CallerLaunchState<'_>> = callers
                    .iter()
                    .map(|&name| caller(name, has_spawn, has_supervisor))
                    .collect();
                whos.extend(role_holders(has_spawn, has_supervisor));
                for who in whos {
                    for route in [
                        LaunchRoute::Path,
                        LaunchRoute::Elf,
                        LaunchRoute::Mem,
                        LaunchRoute::Pinned,
                    ] {
                        let Some(profile) = fixed_edge(who, route, path) else {
                            continue;
                        };
                        let ceiling = profile.child_ceiling;
                        let shell = who.name == "cellbox" && who.role.is_none();
                        let ssh_edge =
                            shell && route == LaunchRoute::Path && path == "/bin/cellbox-ssh";
                        assert_eq!(
                            ceiling.kms_ssh_sign, ssh_edge,
                            "{who:?} {route:?} {path}: sign right on the wrong edge"
                        );
                        let admin_edge =
                            shell && route == LaunchRoute::Path && path == "/bin/kms-ssh-admin";
                        assert_eq!(
                            ceiling.kms_ssh_admin, admin_edge,
                            "{who:?} {route:?} {path}: admin right on the wrong edge"
                        );
                        assert!(
                            !(ceiling.kms_ssh_sign && ceiling.kms_ssh_admin),
                            "{who:?} {route:?} {path}: both KMS rights on one ceiling"
                        );
                        ssh_edges += ssh_edge as usize;
                        admin_edges += admin_edge as usize;
                        // The sign right is only ever granted to the ssh install path.
                        assert_eq!(
                            request.intersect(ceiling).kms_ssh_sign,
                            ssh_edge && request.kms_ssh_sign,
                            "{who:?} {route:?} {path}"
                        );
                        assert_eq!(
                            request.intersect(ceiling).kms_ssh_admin,
                            admin_edge && request.kms_ssh_admin,
                            "{who:?} {route:?} {path}"
                        );
                        assert!(
                            !(request.intersect(ceiling).kms_ssh_sign
                                && request.intersect(ceiling).kms_ssh_admin)
                        );
                    }
                }
            }
        }
    }
    // The shell reaches the edge in each of its four (has_spawn, has_supervisor)
    // states for every occurrence of the path in the sweep, so this is a floor.
    assert!(ssh_edges >= 4, "the sweep never saw the ssh edge");
    assert!(admin_edges >= 4, "the sweep never saw the admin edge");
}

/// Every string literal of `src` that looks like a caller name or an absolute
/// path (no whitespace); the sweep below reads the dispatch tables this way so
/// a new arm or path literal is covered without editing the test.
#[cfg(not(feature = "gui-apps"))]
fn string_literals(src: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = src;
    while let Some(start) = rest.find('"') {
        let tail = &rest[start + 1..];
        let Some(end) = tail.find('"') else { break };
        let literal = &tail[..end];
        if !literal.is_empty() && !literal.contains(char::is_whitespace) {
            found.push(literal);
        }
        rest = &tail[end + 1..];
    }
    found
}

/// A core kernel (`gui-apps` off) holds no GUI row and no GUI launch edge:
/// no caller name of the dispatch table, in any capability state and on any
/// route, reaches a GUI path, and the GUI caller names reach nothing at all.
/// Guards against a GUI path or caller arm slipping back in without the cfg.
#[cfg(not(feature = "gui-apps"))]
#[test]
fn core_kernel_has_no_gui_row_or_edge() {
    const GUI_CALLERS: [&str; 4] = ["desktop", "terminal", "chrome", "activator"];
    const ROUTES: [LaunchRoute; 4] = [
        LaunchRoute::Path,
        LaunchRoute::Elf,
        LaunchRoute::Mem,
        LaunchRoute::Pinned,
    ];
    // `gui.rs` also names core targets (`/bin/cellbox`, `/bin/hypervisor`), so
    // the GUI set is the row list; init's GUI boot cells and the demand engines
    // are rows of it.
    let gui_paths: Vec<&str> = crate::catalog::GUI_ROW_PATHS.to_vec();
    let mut callers: Vec<&str> = string_literals(include_str!("mod.rs"))
        .into_iter()
        .filter(|s| !s.starts_with('/'))
        .collect();
    callers.extend(GUI_CALLERS);
    callers.push("no-such-caller");
    assert!(callers.contains(&"init") && callers.contains(&"cellbox"));

    let mut every_path: Vec<&str> = crate::catalog::rows().map(|row| row.path).collect();
    every_path.extend(
        string_literals(include_str!("profiles.rs"))
            .into_iter()
            .filter(|s| s.starts_with('/')),
    );
    every_path.extend(
        string_literals(include_str!("gui.rs"))
            .into_iter()
            .filter(|s| s.starts_with('/')),
    );
    every_path.extend(gui_paths.iter().copied());
    every_path.extend(["/apps/x", "/data/bin/x", "/home/user/x", "/srv/x"]);

    for path in &gui_paths {
        assert!(crate::catalog::find(path).is_none(), "catalog row {path}");
        assert!(boot_ceiling::lookup(path).is_none(), "boot row {path}");
    }
    for has_spawn in [false, true] {
        for has_supervisor in [false, true] {
            for route in ROUTES {
                for name in &callers {
                    for path in &gui_paths {
                        assert!(
                            fixed_edge(caller(name, has_spawn, has_supervisor), route, path)
                                .is_none(),
                            "{name} {has_spawn} {has_supervisor} {route:?} {path}"
                        );
                    }
                }
                for name in GUI_CALLERS {
                    for path in &every_path {
                        assert!(
                            fixed_edge(caller(name, has_spawn, has_supervisor), route, path)
                                .is_none(),
                            "{name} {has_spawn} {has_supervisor} {route:?} {path}"
                        );
                    }
                }
                // A core kernel honours no launch role.
                for who in role_holders(has_spawn, has_supervisor) {
                    for path in &every_path {
                        assert!(
                            fixed_edge(who, route, path).is_none(),
                            "{who:?} {route:?} {path}"
                        );
                    }
                }
            }
        }
    }
}

/// ADR-0038 + ADR-0039: each launch role reaches exactly its reviewed edges,
/// with exactly their ceilings, in every capability state, on every route, on
/// every catalogued, class-row, reviewed or sandbox path and for every believed
/// row class; nothing else.
#[cfg(feature = "gui-apps")]
#[test]
fn each_role_reaches_exactly_its_reviewed_edges() {
    use super::targets::reviewed_user_target_ceiling;
    let mut paths: Vec<&str> = crate::catalog::rows().map(|row| row.path).collect();
    paths.extend(crate::catalog::GUI_ROW_PATHS);
    paths.extend([
        "/bin/hypervisor",
        "/bin/cellbox",
        "/bin/lua-net",
        "/bin/unreviewed",
        "/apps/x",
        "/data/bin/x",
        "/home/user/x",
    ]);
    let mut edges = [0usize; 4];
    for (index, role) in LaunchRole::ALL.into_iter().enumerate() {
        for has_spawn in [false, true] {
            for has_supervisor in [false, true] {
                for route in [
                    LaunchRoute::Path,
                    LaunchRoute::Elf,
                    LaunchRoute::Mem,
                    LaunchRoute::Pinned,
                ] {
                    let file_route = matches!(route, LaunchRoute::Path | LaunchRoute::Elf);
                    // The caller-owned ELF route keeps only ceilings without
                    // authority beyond X/M/W unless the edge needs lifecycle authority.
                    let elf_ok = |ceiling: &CapSet| {
                        route == LaunchRoute::Path
                            || ceiling.without_observe_mutate() == CapSet::EMPTY
                    };
                    for &path in &paths {
                        let class_path = crate::catalog::is_class_path(path);
                        for class in classes() {
                            let row = class.and_then(crate::catalog::class_row);
                            let ceiling = match role {
                                LaunchRole::AppLauncher if !file_route => None,
                                LaunchRole::AppLauncher if class_path => {
                                    row.and_then(|row| row.user_target).filter(elf_ok)
                                }
                                LaunchRole::AppLauncher => {
                                    reviewed_user_target_ceiling(path).filter(elf_ok)
                                }
                                LaunchRole::ShellHost => (route == LaunchRoute::Path
                                    && path == "/bin/cellbox")
                                    .then_some(SHELL_EDGE_Q),
                                LaunchRole::GuestLauncher => (route == LaunchRoute::Path
                                    && path == "/bin/hypervisor")
                                    .then(|| boot_ceiling::boot_ceiling("/bin/hypervisor")),
                                LaunchRole::EngineActivator => (has_spawn
                                    && file_route
                                    && class_path
                                    && matches!(
                                        class,
                                        Some(RowClass::DemandEngine | RowClass::BrowserEngine)
                                    ))
                                .then_some(LEGACY),
                            };
                            // Only the engine activator's edges need lifecycle authority.
                            let expected = ceiling
                                .map(|ceiling| (ceiling, role == LaunchRole::EngineActivator));
                            let who = holder(role, has_spawn, has_supervisor);
                            let got = resolved(who, route, path, class);
                            assert_eq!(
                                got, expected,
                                "{role:?} spawn={has_spawn} supervisor={has_supervisor} \
                                 {route:?} {path} {class:?}"
                            );
                            edges[index] += got.is_some() as usize;
                        }
                    }
                }
            }
        }
    }
    assert!(
        edges.iter().all(|&count| count > 0),
        "a role never reached an edge: {edges:?}"
    );
}

/// ADR-0039: init starts a fixed-boot class on its boot row and an application
/// class on its reviewed row, never an engine, and only with lifecycle
/// authority on a file route; a supervisor hot-swap takes the boot row, else
/// the reviewed row.
#[cfg(feature = "gui-apps")]
#[test]
fn init_and_hotswap_resolve_a_class_target_to_its_row() {
    let init = caller("init", true, false);
    let supervisor = caller("supervisor", true, true);
    for class in classes() {
        let row = class.and_then(crate::catalog::class_row);
        let init_row = match class {
            Some(RowClass::DemandEngine | RowClass::BrowserEngine) | None => None,
            Some(RowClass::App | RowClass::NetClientApp) => row.and_then(|r| r.user_target),
            Some(_) => row.and_then(|r| r.boot),
        };
        let hotswap_row = row.and_then(|r| r.boot.or(r.user_target));
        for route in [LaunchRoute::Path, LaunchRoute::Elf] {
            assert_eq!(
                resolved(init, route, "/bin/doom", class),
                init_row.map(|c| (c, true)),
                "init {route:?} {class:?}"
            );
            assert_eq!(
                resolved(supervisor, route, "/bin/doom", class),
                hotswap_row.map(|c| (c, true)),
                "supervisor {route:?} {class:?}"
            );
        }
        for route in [LaunchRoute::Mem, LaunchRoute::Pinned] {
            assert_eq!(resolved(init, route, "/bin/doom", class), None);
        }
        // Off `/bin/` or at an alias there is no class row to resolve.
        for path in ["/home/user/doom", "/bin/cellbox-ssh"] {
            assert_eq!(
                authorize(init, LaunchRoute::Path, path).and_then(|profile| profile.class_ceiling),
                None,
                "{path}"
            );
        }
    }
}

/// A role holder is judged by its role alone: the program name it is signed
/// with adds no edge, so a role-table row can never stack on a named edge.
#[test]
fn a_role_holder_gets_no_edge_from_its_program_name() {
    for role in LaunchRole::ALL {
        let who = CallerLaunchState {
            name: "cellbox",
            ..holder(role, true, true)
        };
        for path in ["/bin/cellbox-ssh", "/bin/kms-ssh-admin", "/bin/shutdown"] {
            assert!(shell_edge(LaunchRoute::Path, path).child_ceiling != CapSet::EMPTY);
            assert!(
                authorize(who, LaunchRoute::Path, path).is_none(),
                "{role:?} {path}"
            );
        }
    }
}

/// ADR-0039: a deferred edge admits exactly what its resolved class row bounds,
/// nothing without a resolving class, only a capability-free row on the
/// caller-owned ELF route, and hot-swap bounds compose by intersection.
#[cfg(feature = "gui-apps")]
#[test]
fn deferred_edges_admit_only_their_class_row_and_bounds_compose() {
    use crate::task::cap::Spawner;
    let launcher = holder(LaunchRole::AppLauncher, false, false);
    let profile = authorize(launcher, LaunchRoute::Path, "/bin/doom").expect("deferred edge");
    assert!(profile.class_ceiling.is_some());
    assert_eq!(profile.child_ceiling, CapSet::EMPTY);
    let client = CapSet {
        net_resolve: true,
        net_connect: true,
        ..LEGACY
    };
    assert!(profile.admits(LEGACY, Some(RowClass::App)));
    assert!(!profile.admits(LEGACY, None));
    assert!(!profile.admits(LEGACY, Some(RowClass::BootService)));
    assert!(!profile.admits(client, Some(RowClass::App)));
    assert!(profile.admits(client, Some(RowClass::NetClientApp)));

    // The caller-owned ELF route keeps only a capability-free class row.
    let elf = authorize(launcher, LaunchRoute::Elf, "/bin/doom").expect("deferred edge");
    assert!(elf.admits(LEGACY, Some(RowClass::App)));
    assert!(!elf.admits(LEGACY, Some(RowClass::NetClientApp)));

    // A hot-swap bound narrows a deferred edge and composes by intersection.
    let observe = CapSet {
        observe_tasks: true,
        observe_memory: true,
        ..CapSet::EMPTY
    };
    let tasks_only = CapSet {
        observe_tasks: true,
        ..CapSet::EMPTY
    };
    match profile.spawner().bounded_by(observe).bounded_by(tasks_only) {
        Spawner::Class {
            ceiling,
            bound: Some(bound),
        } => {
            assert_eq!(Some(ceiling), profile.class_ceiling);
            assert_eq!(bound, tasks_only);
        }
        other => panic!("{other:?}"),
    }
    let fixed = shell_edge(LaunchRoute::Path, "/bin/lua");
    assert!(matches!(
        fixed.spawner().bounded_by(tasks_only),
        Spawner::Ceiling(c) if c == fixed.child_ceiling.intersect(tasks_only)
    ));
    assert!(matches!(
        Spawner::Root.bounded_by(tasks_only),
        Spawner::Ceiling(CapSet::EMPTY)
    ));
}
