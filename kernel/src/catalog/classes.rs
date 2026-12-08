// SPDX-License-Identifier: MPL-2.0
//! Catalog rows selected by a signed row class (ADR-0039, `gui-apps` feature).
//!
//! The graphical stack's install paths left the kernel: the image installed at
//! a path declares a class (`__ViCell_class`, written by the signing tool from
//! `config/launch-classes.toml`), and the kernel holds only the closed set of
//! rows below. [`super::row_for`] consults a class row only for a path the core
//! catalog does not name, so a class never shadows or widens a core row.

use abi::row_class::RowClass;

use super::{legacy_with, Cell, LEGACY, NET_CLIENT, ROW};
use crate::task::cap::CapSet;

/// The row `class` selects. Rows carry no path, no `trusted_core` and no guest
/// memory: none of those may come from signed data.
pub(super) const fn class_row(class: RowClass) -> Cell {
    match class {
        RowClass::BootApp | RowClass::DemandEngine | RowClass::BrowserEngine => Cell {
            boot: Some(LEGACY),
            user_target: Some(LEGACY),
            ..ROW
        },
        RowClass::BootService => Cell {
            boot: Some(LEGACY),
            ..ROW
        },
        RowClass::App => Cell {
            user_target: Some(LEGACY),
            ..ROW
        },
        RowClass::NetClientApp => Cell {
            request: NET_CLIENT,
            boot: Some(LEGACY),
            user_target: Some(legacy_with(NET_CLIENT)),
            ..ROW
        },
        RowClass::EngineActivatorService => Cell {
            boot: Some(legacy_with(CapSet {
                spawn: true,
                ..CapSet::EMPTY
            })),
            ..ROW
        },
    }
}
