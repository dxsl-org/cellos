//! Catalog row class of a signed Cell image (ADR-0039).
//!
//! A class selects one of a closed set of catalog rows (request, boot ceiling,
//! reviewed-target ceiling) that the kernel holds as constants; the class names
//! no install path and grants nothing outside its row. Only the signing tool
//! writes [`ROW_CLASS_SECTION`], from a reviewed table
//! (`config/launch-classes.toml`), stripping any copy the crate emitted. The
//! kernel believes a class only for a verified signature and an install the
//! kernel resolved itself (`Task::launch_named`), never for a path its own
//! catalog names, and only in a kernel with the graphical stack. The class is
//! kernel-internal and appears in no syscall record.
//!
//! Adding a variant adds a kernel-held row: that is a Law 1 change.

/// ELF section holding the row class, inside the signed bytes.
pub const ROW_CLASS_SECTION: &str = "__ViCell_class";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowClass {
    /// Started by init on a fixed edge, and a reviewed launch target.
    BootApp,
    /// Started by init on a fixed edge only.
    BootService,
    /// A reviewed launch target only.
    App,
    /// A reviewed launch target that requests and may hold network-client rights.
    NetClientApp,
    /// Started only by the engine activator.
    DemandEngine,
    /// A demand engine the x86 browser-engine profile may admit as a domain.
    BrowserEngine,
    /// Started by init on a fixed edge with lifecycle authority over the engines.
    EngineActivatorService,
}

impl RowClass {
    /// Every class, in declaration order.
    pub const ALL: [Self; 7] = [
        Self::BootApp,
        Self::BootService,
        Self::App,
        Self::NetClientApp,
        Self::DemandEngine,
        Self::BrowserEngine,
        Self::EngineActivatorService,
    ];

    /// The class whose wire value is exactly `raw`. Anything else (other case,
    /// padding, a trailing NUL, an unknown value) is `None`: no class.
    pub const fn from_bytes(raw: &[u8]) -> Option<Self> {
        match raw {
            b"boot-app" => Some(Self::BootApp),
            b"boot-service" => Some(Self::BootService),
            b"app" => Some(Self::App),
            b"net-client-app" => Some(Self::NetClientApp),
            b"demand-engine" => Some(Self::DemandEngine),
            b"browser-engine" => Some(Self::BrowserEngine),
            b"engine-activator-service" => Some(Self::EngineActivatorService),
            _ => None,
        }
    }

    /// The wire value written into [`ROW_CLASS_SECTION`].
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BootApp => "boot-app",
            Self::BootService => "boot-service",
            Self::App => "app",
            Self::NetClientApp => "net-client-app",
            Self::DemandEngine => "demand-engine",
            Self::BrowserEngine => "browser-engine",
            Self::EngineActivatorService => "engine-activator-service",
        }
    }
}

#[cfg(test)]
#[path = "row-class-tests.rs"]
mod tests;
