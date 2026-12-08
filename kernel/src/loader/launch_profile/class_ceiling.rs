//! Edges whose child ceiling comes from the child's signed row class (ADR-0039).
//!
//! A graphical-stack install path has no kernel row, so an edge to it cannot
//! state a ceiling before the child's image is read. Such an edge carries a
//! [`ClassCeiling`] instead; admission resolves it from the class the measured
//! image declares (believed only for a verified, kernel-resolved `/bin/`
//! install) and refuses the spawn when it does not resolve.

use abi::row_class::RowClass;

use crate::task::cap::CapSet;

/// Which field of the child's class row an edge grants.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ClassEdge {
    /// Init: a fixed-boot class's boot row, else an autoload class's reviewed
    /// target row; never an engine.
    Init,
    /// A reviewed launch target: the class's reviewed target row.
    UserTarget,
    /// The engine activator: an engine class's boot row.
    Engine,
    /// Supervisor hot-swap: the class's boot row, else its reviewed target row.
    Hotswap,
}

/// A deferred child ceiling. `capability_free_only` is set on the caller-owned
/// ELF route without lifecycle authority, where a ceiling beyond X/M/W is
/// refused exactly as for a fixed edge.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ClassCeiling {
    pub(super) edge: ClassEdge,
    pub(super) capability_free_only: bool,
}

impl ClassCeiling {
    pub(super) const fn new(edge: ClassEdge) -> Self {
        Self {
            edge,
            capability_free_only: false,
        }
    }

    /// The child ceiling for an image whose believed row class is `class`.
    /// `None` refuses the spawn: no class, a class this kernel does not honour,
    /// or a class without the row this edge grants.
    pub fn resolve(self, class: Option<RowClass>) -> Option<CapSet> {
        let class = class?;
        let row = crate::catalog::class_row(class)?;
        let engine = matches!(class, RowClass::DemandEngine | RowClass::BrowserEngine);
        let ceiling = match self.edge {
            ClassEdge::Init if engine => None,
            ClassEdge::Init => match class {
                RowClass::App | RowClass::NetClientApp => row.user_target,
                _ => row.boot,
            },
            ClassEdge::UserTarget => row.user_target,
            ClassEdge::Engine => engine.then_some(row.boot).flatten(),
            ClassEdge::Hotswap => row.boot.or(row.user_target),
        }?;
        (!self.capability_free_only || ceiling.without_observe_mutate() == CapSet::EMPTY)
            .then_some(ceiling)
    }
}
