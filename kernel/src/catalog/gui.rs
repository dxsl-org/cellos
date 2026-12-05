// SPDX-License-Identifier: MPL-2.0
//! Catalog rows of the graphical stack (`gui-apps` feature).
//!
//! Every install path here draws through the compositor or belongs to a GUI
//! application: the compositor itself, the desktop and its applications, the
//! Ocel browser with its activator and demand engines, the Tier 3 Chrome
//! launcher, and the graphical demos. A core kernel (`gui-apps` off) has none
//! of these rows, so each path fails closed like any unknown path.
//!
//! The rows are the ones `crate::catalog::CELLS` held before the split, value
//! for value; [`super::production_rows`] appends them after the core rows.

use super::{boot_only, legacy_with, plain, target, Cell, LEGACY, NET_CLIENT, ROW};
use crate::task::cap::CapSet;

/// Every production catalog row of the graphical stack.
pub const GUI_CELLS: &[Cell] = &[
    // The Ocel activator is the lifecycle parent of the demand engines
    // (`activator` launch profile) and publishes their ids (16, 18) for its
    // own children only.
    Cell {
        path: "/bin/activator",
        boot: Some(legacy_with(CapSet {
            spawn: true,
            ..CapSet::EMPTY
        })),
        ..ROW
    },
    // ── capability-free boot cells and reviewed targets ─────────────────────
    plain("/bin/ocel-js"),
    plain("/bin/ocel-quickjs"),
    plain("/bin/ocel-pdf"),
    plain("/bin/chrome"),
    plain("/bin/files"),
    plain("/bin/terminal"),
    plain("/bin/desktop"),
    boot_only("/bin/compositor"),
    boot_only("/bin/fb-console"),
    target("/bin/doom"),
    target("/bin/window-policy-probe"),
    target("/bin/robot-dashboard"),
    target("/bin/viui-demo"),
    target("/bin/tetris"),
    target("/bin/tetris-c"),
    target("/bin/tetris-lua"),
    // Ocel is a network client and a capability-free boot cell.
    Cell {
        path: "/bin/ocel",
        request: NET_CLIENT,
        boot: Some(LEGACY),
        user_target: Some(legacy_with(NET_CLIENT)),
        ..ROW
    },
];
